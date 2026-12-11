// On Air relay server: one broadcaster (the Windows app) -> up to N WebRTC listeners.
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { WebSocketServer } from 'ws';
import { RTCPeerConnection, MediaStreamTrack, RTCRtpCodecParameters, RtpHeader, RtpPacket } from 'werift';

const env = process.env;
const PORT = Number(env.PORT || 8880);
const ADMIN_TOKEN = env.ADMIN_TOKEN || '';
const PUBLIC_IP = env.PUBLIC_IP || '';
const ICE_MIN = Number(env.ICE_PORT_MIN || 40000);
const ICE_MAX = Number(env.ICE_PORT_MAX || 40100);
const MAX_LISTENERS = Number(env.MAX_LISTENERS || 20);
const DATA_DIR = env.DATA_DIR || './data';
const PENDING_TIMEOUT_MS = 20000;

if (ADMIN_TOKEN.length < 16) {
  console.error('ADMIN_TOKEN must be set (16+ chars)');
  process.exit(1);
}

const log = (...a) => console.log(new Date().toISOString(), ...a);

// ---------- persistent listener key ----------
fs.mkdirSync(DATA_DIR, { recursive: true });
const keyFile = path.join(DATA_DIR, 'state.json');
const newKey = () => crypto.randomBytes(9).toString('base64url'); // 12 chars
let store = { key: newKey() };
try { store = { ...store, ...JSON.parse(fs.readFileSync(keyFile, 'utf8')) }; } catch { /* first run */ }
const saveStore = () => fs.writeFileSync(keyFile, JSON.stringify(store));
saveStore();

const keyOk = (k) => {
  if (typeof k !== 'string' || k.length !== store.key.length) return false;
  return crypto.timingSafeEqual(Buffer.from(k), Buffer.from(store.key));
};

// ---------- broadcast state ----------
let broadcaster = null; // authenticated ws
let live = false;
let meta = { host: '', app: '', title: '', artist: '', position: null, duration: null, posAt: 0, playing: false, coverV: 0 };
let cover = null; // { mime, data: Buffer }
// Never reused: browsers cache /api/cover?v=N, so a new cover must get a new N.
let coverSeq = 0;
const audioTrack = new MediaStreamTrack({ kind: 'audio' });
let seq = crypto.randomInt(0, 65535);
let ts = crypto.randomInt(0, 2 ** 31);
let lastFrameAt = 0;

// Late audio from the PC (network stalls on the way to the server), summarised in
// the log once a minute: tells listener stutters caused upstream from local ones.
let stalls = { count: 0, max: 0, total: 0 };
function noteStall(ms) { stalls.count++; stalls.total += ms; stalls.max = Math.max(stalls.max, ms); }
setInterval(() => {
  if (!stalls.count) return;
  log(`ingest: ${stalls.count} late burst(s) in the last minute, longest ${stalls.max} ms, ${stalls.total} ms in all`);
  stalls = { count: 0, max: 0, total: 0 };
}, 60000).unref();

/** @type {Map<string, {pc: RTCPeerConnection, dc: any, name: string, since: number, connected: boolean, timer: any}>} */
const listeners = new Map();

const cleanName = (n) => String(n || '').replace(/[\u0000-\u001f<>]/g, '').trim().slice(0, 24);

function listenerList() {
  return [...listeners.entries()].filter(([, l]) => l.connected).map(([id, l]) => ({ id, name: l.name, since: l.since }));
}
function connectedCount() { return listenerList().length; }

function publicMeta() {
  return { ...meta, show: !!meta.show };
}

function sendToListener(l, obj) {
  try { if (l.dc && l.dc.readyState === 'open') l.dc.send(JSON.stringify(obj)); } catch { /* ignore */ }
}
function broadcastToListeners(obj) { for (const l of listeners.values()) sendToListener(l, obj); }

function sendStatus() {
  if (!broadcaster) return;
  safeSend(broadcaster, { type: 'status', key: store.key, max: MAX_LISTENERS, listeners: listenerList(), live });
}
function safeSend(ws, obj) { try { ws.send(JSON.stringify(obj)); } catch { /* ignore */ } }

function listenersChanged() {
  sendStatus();
  broadcastToListeners({ type: 'listeners', n: connectedCount() });
}

function setLive(on) {
  if (live === on) return;
  live = on;
  log('live =', on);
  broadcastToListeners({ type: 'live', on });
  sendStatus();
}

function dropListener(id, reason) {
  const l = listeners.get(id);
  if (!l) return;
  listeners.delete(id);
  clearTimeout(l.timer);
  sendToListener(l, { type: 'bye', reason });
  setTimeout(() => { try { l.pc.close(); } catch { /* ignore */ } }, 300);
  log('listener left', id, l.name, reason);
  listenersChanged();
}

function dropAllListeners(reason) { for (const id of [...listeners.keys()]) dropListener(id, reason); }

// ---------- audio ----------
function onOpusFrame(buf) {
  if (!live || buf.length === 0 || buf.length > 1500) return;
  const now = Date.now();
  const gap = lastFrameAt ? now - lastFrameAt : 0;
  // A real break (the stream was stopped and started again): jump the timestamp so
  // receivers resync. A short stall on the way from the PC is NOT a break: those
  // frames are late, not missing, and keep their place in the timeline – receivers
  // absorb them in their buffer instead of hearing a hole and then rushed audio.
  if (gap > 2000) ts = (ts + Math.round(gap * 48)) >>> 0;
  else if (gap > 250) noteStall(gap);
  lastFrameAt = now;
  const header = new RtpHeader({ payloadType: 111, sequenceNumber: seq, timestamp: ts, ssrc: 1, marker: false });
  seq = (seq + 1) & 0xffff;
  ts = (ts + 960) >>> 0; // 20 ms @ 48 kHz
  audioTrack.writeRtp(new RtpPacket(header, buf));
}

// ---------- WebRTC listener ----------
async function createListener(name) {
  const pc = new RTCPeerConnection({
    codecs: { audio: [new RTCRtpCodecParameters({ mimeType: 'audio/opus', clockRate: 48000, channels: 2, payloadType: 111, parameters: 'minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1' })] },
    icePortRange: [ICE_MIN, ICE_MAX],
    iceAdditionalHostAddresses: PUBLIC_IP ? [PUBLIC_IP] : undefined,
    iceUseIpv6: false,
  });
  const id = crypto.randomUUID();
  pc.addTransceiver(audioTrack, { direction: 'sendonly' });
  const dc = pc.createDataChannel('meta');
  const l = { pc, dc, name: cleanName(name) || '?', since: Date.now(), connected: false, timer: null };
  listeners.set(id, l);
  l.timer = setTimeout(() => { if (!l.connected) dropListener(id, 'timeout'); }, PENDING_TIMEOUT_MS);

  dc.onopen = () => {
    sendToListener(l, { type: 'hello', live, meta: publicMeta(), n: connectedCount(), serverTime: Date.now() });
  };
  pc.connectionStateChange.subscribe((state) => {
    if (state === 'connected' && !l.connected) {
      l.connected = true;
      clearTimeout(l.timer);
      log('listener joined', id, l.name);
      listenersChanged();
    } else if (state === 'failed' || state === 'closed') {
      dropListener(id, state);
    } else if (state === 'disconnected') {
      clearTimeout(l.timer);
      l.timer = setTimeout(() => { if (pc.connectionState !== 'connected') dropListener(id, 'disconnected'); }, 8000);
    }
  });

  await pc.setLocalDescription(await pc.createOffer());
  return { id, sdp: pc.localDescription.sdp };
}

// ---------- HTTP ----------
const MAX_BODY = 64 * 1024;
function readBody(req) {
  return new Promise((resolve, reject) => {
    let size = 0; const chunks = [];
    req.on('data', (c) => { size += c.length; if (size > MAX_BODY) { reject(new Error('too big')); req.destroy(); } else chunks.push(c); });
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

function send(res, code, body, headers = {}) {
  const isBuf = Buffer.isBuffer(body);
  res.writeHead(code, {
    'Access-Control-Allow-Origin': '*',
    'Access-Control-Allow-Headers': 'Content-Type',
    'Access-Control-Allow-Methods': 'GET, POST, OPTIONS',
    'Cache-Control': 'no-store',
    'X-Robots-Tag': 'noindex, nofollow',
    ...(body !== undefined && !isBuf ? { 'Content-Type': 'application/json' } : {}),
    ...headers,
  });
  res.end(body === undefined ? undefined : isBuf ? body : JSON.stringify(body));
}

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, 'http://x');
    const p = url.pathname;
    if (req.method === 'OPTIONS') return send(res, 204);
    if (p === '/robots.txt') return send(res, 200, Buffer.from('User-agent: *\nDisallow: /\n'), { 'Content-Type': 'text/plain' });
    if (p === '/health') return send(res, 200, { ok: true });

    if (!p.startsWith('/api/')) return send(res, 404, { error: 'not_found' });
    const k = url.searchParams.get('k');
    if (!keyOk(k)) return send(res, 403, { error: 'bad_key' });

    if (p === '/api/state' && req.method === 'GET') {
      return send(res, 200, { live, meta: publicMeta(), n: connectedCount(), max: MAX_LISTENERS, serverTime: Date.now() });
    }
    if (p === '/api/cover' && req.method === 'GET') {
      if (!cover || !meta.show) return send(res, 404, { error: 'no_cover' });
      return send(res, 200, cover.data, { 'Content-Type': cover.mime, 'Cache-Control': 'private, max-age=86400' });
    }
    if (p === '/api/listen' && req.method === 'POST') {
      if (listeners.size >= MAX_LISTENERS) return send(res, 429, { error: 'full' });
      let body = {};
      try { body = JSON.parse(await readBody(req) || '{}'); } catch { /* empty */ }
      const out = await createListener(body.name);
      return send(res, 200, out);
    }
    if (p === '/api/answer' && req.method === 'POST') {
      const id = url.searchParams.get('id');
      const l = listeners.get(id || '');
      if (!l) return send(res, 404, { error: 'unknown' });
      const body = JSON.parse(await readBody(req));
      if (typeof body.sdp !== 'string') return send(res, 400, { error: 'sdp' });
      await l.pc.setRemoteDescription({ type: 'answer', sdp: body.sdp });
      return send(res, 204);
    }
    if (p === '/api/leave' && req.method === 'POST') {
      const id = url.searchParams.get('id');
      if (id && listeners.has(id)) dropListener(id, 'leave');
      return send(res, 204);
    }
    return send(res, 404, { error: 'not_found' });
  } catch (e) {
    log('http error', e?.message);
    if (!res.headersSent) send(res, 500, { error: 'server' });
  }
});

// ---------- broadcaster websocket ----------
const wss = new WebSocketServer({ noServer: true, maxPayload: 2 * 1024 * 1024 });
server.on('upgrade', (req, socket, head) => {
  const url = new URL(req.url, 'http://x');
  if (url.pathname !== '/ingest') { socket.destroy(); return; }
  wss.handleUpgrade(req, socket, head, (ws) => onBroadcaster(ws));
});

function onBroadcaster(ws) {
  const nonce = crypto.randomBytes(16).toString('hex');
  let authed = false;
  safeSend(ws, { type: 'challenge', nonce });
  const authTimer = setTimeout(() => { if (!authed) ws.close(4001, 'auth timeout'); }, 5000);
  ws.isAlive = true;
  ws.on('pong', () => { ws.isAlive = true; });

  ws.on('message', (data, isBinary) => {
    if (!authed) {
      if (isBinary) return ws.close(4001, 'auth');
      let m; try { m = JSON.parse(data.toString()); } catch { return ws.close(4001, 'auth'); }
      const expect = crypto.createHmac('sha256', ADMIN_TOKEN).update(nonce).digest('hex');
      if (m.type !== 'auth' || typeof m.mac !== 'string' || m.mac.length !== expect.length ||
          !crypto.timingSafeEqual(Buffer.from(m.mac), Buffer.from(expect))) {
        log('broadcaster auth failed');
        return ws.close(4003, 'bad token');
      }
      authed = true;
      clearTimeout(authTimer);
      if (broadcaster && broadcaster !== ws) { try { broadcaster.close(4000, 'replaced'); } catch { /* ignore */ } }
      broadcaster = ws;
      log('broadcaster connected');
      safeSend(ws, { type: 'ready' });
      sendStatus();
      return;
    }
    if (isBinary) { if (ws === broadcaster) onOpusFrame(Buffer.from(data)); return; }
    let m; try { m = JSON.parse(data.toString()); } catch { return; }
    if (ws !== broadcaster) return;
    handleControl(m);
  });

  ws.on('close', () => {
    clearTimeout(authTimer);
    if (ws === broadcaster) {
      broadcaster = null;
      log('broadcaster disconnected');
      setLive(false);
    }
  });
  ws.on('error', () => { /* close follows */ });
}

function handleControl(m) {
  switch (m.type) {
    case 'live':
      setLive(!!m.on);
      break;
    case 'meta': {
      const show = !!m.show;
      meta = {
        host: String(m.host || '').slice(0, 40),
        app: String(m.app || '').slice(0, 60),
        title: show ? String(m.title || '').slice(0, 200) : '',
        artist: show ? String(m.artist || '').slice(0, 200) : '',
        position: show && Number.isFinite(m.position) ? m.position : null,
        duration: show && Number.isFinite(m.duration) && m.duration > 0 ? m.duration : null,
        playing: !!m.playing,
        posAt: Date.now(),
        coverV: show && cover ? meta.coverV : 0,
        show,
      };
      if (!show) cover = null;
      broadcastToListeners({ type: 'meta', meta: publicMeta(), serverTime: Date.now() });
      break;
    }
    case 'cover': {
      if (typeof m.data === 'string' && m.data.length < 1_500_000 && /^image\/(png|jpeg|webp|bmp)$/.test(m.mime || '')) {
        cover = { mime: m.mime, data: Buffer.from(m.data, 'base64') };
      } else {
        cover = null;
      }
      meta = { ...meta, coverV: cover ? ++coverSeq : 0 };
      broadcastToListeners({ type: 'meta', meta: publicMeta(), serverTime: Date.now() });
      break;
    }
    case 'rotateKey':
      store.key = newKey();
      saveStore();
      dropAllListeners('key rotated');
      log('key rotated');
      sendStatus();
      break;
    case 'kick':
      if (typeof m.id === 'string') dropListener(m.id, 'kicked');
      break;
    case 'ping':
      safeSend(broadcaster, { type: 'pong', t: m.t });
      break;
    default:
      break;
  }
}

// keepalive for the broadcaster socket (Cloudflare drops idle sockets)
setInterval(() => {
  for (const ws of wss.clients) {
    if (!ws.isAlive) { ws.terminate(); continue; }
    ws.isAlive = false;
    try { ws.ping(); } catch { /* ignore */ }
  }
}, 20000);

server.listen(PORT, () => log(`On Air server on :${PORT}, ICE ${ICE_MIN}-${ICE_MAX}, public ip ${PUBLIC_IP || '(none)'}`));

const shutdown = () => { dropAllListeners('shutdown'); server.close(); process.exit(0); };
process.on('SIGTERM', shutdown);
process.on('SIGINT', shutdown);
