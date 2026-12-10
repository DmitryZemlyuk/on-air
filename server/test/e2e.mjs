// End-to-end: real server + fake broadcaster (Opus sine) + real Chrome listener.
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import WebSocket from 'ws';
import OpusScript from 'opusscript';
import { chromium } from 'playwright-core';

const PORT = 18080, TOKEN = 'test-token-0123456789abcdef';
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'onair-'));
const srv = spawn(process.execPath, ['src/index.mjs'], { env: { ...process.env, PORT: String(PORT), ADMIN_TOKEN: TOKEN, DATA_DIR: dataDir, MAX_LISTENERS: '2', ICE_PORT_MIN: '41000', ICE_PORT_MAX: '41050' }, stdio: ['ignore', 'pipe', 'pipe'] });
let srvLog = ''; srv.stdout.on('data', d => srvLog += d); srv.stderr.on('data', d => srvLog += d);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const fails = []; const ok = (c, m) => { console.log((c ? 'PASS ' : 'FAIL ') + m); if (!c) fails.push(m); };
await sleep(800);
const base = `http://127.0.0.1:${PORT}`;

// broadcaster
function connectBroadcaster(token = TOKEN) {
  return new Promise((resolve) => {
    const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ingest`);
    const st = { ws, status: null, ready: false, closed: null };
    ws.on('message', (d, bin) => {
      const m = JSON.parse(d.toString());
      if (m.type === 'challenge') ws.send(JSON.stringify({ type: 'auth', mac: crypto.createHmac('sha256', token).update(m.nonce).digest('hex') }));
      if (m.type === 'ready') { st.ready = true; }
      if (m.type === 'status') { st.status = m; resolve(st); }
    });
    ws.on('close', (c) => { st.closed = c; resolve(st); });
  });
}
const bad = await connectBroadcaster('wrong-token-xxxxxxxxxxxx');
ok(bad.closed === 4003, 'wrong token rejected');
const b = await connectBroadcaster();
ok(b.ready && b.status && b.status.key.length === 12, 'broadcaster auth + key in status');
let key = b.status.key;
b.ws.on('message', d => { const m = JSON.parse(d.toString()); if (m.type === 'status') b.status = m; });

ok((await fetch(`${base}/api/state?k=nope`)).status === 403, 'bad key -> 403');
const st0 = await (await fetch(`${base}/api/state?k=${key}`)).json();
ok(st0.live === false, 'state offline before live');

b.ws.send(JSON.stringify({ type: 'live', on: true }));
b.ws.send(JSON.stringify({ type: 'meta', show: true, app: 'Spotify', title: 'Северное сияние', artist: 'Lumen Drift', position: 10, duration: 200, playing: true }));
const enc = new OpusScript(48000, 2, OpusScript.Application.AUDIO);
let phase = 0;
const pump = setInterval(() => {
  const pcm = new Int16Array(960 * 2);
  for (let i = 0; i < 960; i++) { const v = Math.round(Math.sin(phase) * 8000); phase += 2 * Math.PI * 440 / 48000; pcm[2 * i] = v; pcm[2 * i + 1] = v; }
  b.ws.send(enc.encode(Buffer.from(pcm.buffer), 960));
}, 20);

const browser = await chromium.launch({ executablePath: '/usr/bin/google-chrome', args: ['--autoplay-policy=no-user-gesture-required', '--no-sandbox'] });
async function listen(name, k = key) {
  const page = await browser.newPage();
  await page.goto(base + '/health');
  const res = await page.evaluate(async ({ base, k, name }) => {
    const r = await fetch(`${base}/api/listen?k=${k}`, { method: 'POST', body: JSON.stringify({ name }) });
    if (r.status !== 200) return { status: r.status };
    const { id, sdp } = await r.json();
    const pc = new RTCPeerConnection();
    window.msgs = [];
    pc.ondatachannel = (e) => { e.channel.onmessage = (ev) => window.msgs.push(JSON.parse(ev.data)); };
    pc.ontrack = (e) => { const a = new Audio(); a.srcObject = e.streams[0] || new MediaStream([e.track]); a.play().catch(() => {}); };
    await pc.setRemoteDescription({ type: 'offer', sdp });
    await pc.setLocalDescription(await pc.createAnswer());
    await new Promise(res => { if (pc.iceGatheringState === 'complete') res(); pc.onicegatheringstatechange = () => pc.iceGatheringState === 'complete' && res(); setTimeout(res, 2000); });
    await fetch(`${base}/api/answer?k=${k}&id=${id}`, { method: 'POST', body: JSON.stringify({ sdp: pc.localDescription.sdp }) });
    window.pc = pc; window.lid = id;
    return { status: 200, id };
  }, { base, k, name });
  return { page, res };
}
async function stats(page) {
  return page.evaluate(async () => { let o = {}; (await window.pc.getStats()).forEach(s => { if (s.type === 'inbound-rtp' && s.kind === 'audio') o = { bytes: s.bytesReceived, energy: s.totalAudioEnergy, packets: s.packetsReceived }; }); o.state = window.pc.connectionState; o.msgs = window.msgs; return o; });
}
const L1 = await listen('Андрей');
ok(L1.res.status === 200, 'listen offer ok');
await sleep(3000);
const s1 = await stats(L1.page);
ok(s1.state === 'connected', 'listener connected: ' + s1.state);
ok(s1.packets > 50, 'audio packets received: ' + s1.packets);
ok(s1.energy > 0, 'decoded audio has energy: ' + s1.energy);
const hello = s1.msgs.find(m => m.type === 'hello');
ok(hello && hello.live === true && hello.meta.title === 'Северное сияние', 'datachannel hello with meta');
ok(b.status.listeners.length === 1 && b.status.listeners[0].name === 'Андрей', 'broadcaster sees listener name');

b.ws.send(JSON.stringify({ type: 'meta', show: true, app: 'Spotify', title: 'Second', artist: 'X', playing: true }));
await sleep(300);
ok((await stats(L1.page)).msgs.some(m => m.type === 'meta' && m.meta.title === 'Second'), 'meta update pushed');

b.ws.send(JSON.stringify({ type: 'meta', show: false, app: 'Spotify', title: 'Hidden', artist: 'Y' }));
await sleep(300);
const hid = (await stats(L1.page)).msgs.filter(m => m.type === 'meta').pop();
ok(hid.meta.title === '' && hid.meta.app === 'Spotify', 'hidden title not leaked');

const L2 = await listen('Оля');
await sleep(2000);
const L3 = await listen('Макс');
ok(L3.res.status === 429, 'max listeners enforced');

b.ws.send(JSON.stringify({ type: 'live', on: false }));
await sleep(500);
const off = (await stats(L1.page));
ok(off.msgs.some(m => m.type === 'live' && m.on === false), 'live off pushed, still ' + off.state);
const p1 = off.packets;
await sleep(1000);
ok((await stats(L1.page)).packets - p1 < 5, 'no audio while off air');
b.ws.send(JSON.stringify({ type: 'live', on: true }));
await sleep(1500);
ok((await stats(L1.page)).packets - p1 > 30, 'audio resumes when back on air');

b.ws.send(JSON.stringify({ type: 'rotateKey' }));
await sleep(1500);
ok(b.status.key !== key, 'key rotated');
ok((await fetch(`${base}/api/state?k=${key}`)).status === 403, 'old key rejected');
const st2 = await stats(L1.page);
ok(st2.msgs.some(m => m.type === 'bye' && m.reason === 'key rotated'), 'listeners told they are kicked on rotate');
key = b.status.key;

b.ws.close();
await sleep(500);
ok((await (await fetch(`${base}/api/state?k=${key}`)).json()).live === false, 'broadcaster gone -> offline');

clearInterval(pump);
await browser.close();
srv.kill();
if (fails.length) { console.log('\n--- server log ---\n' + srvLog); process.exit(1); }
console.log('\nALL PASSED');
