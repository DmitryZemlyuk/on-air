// Listener page test: static page + real server + fake broadcaster, in Chrome.
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import WebSocket from 'ws';
import OpusScript from 'opusscript';
import { chromium } from 'playwright-core';

const PORT = 18090, WEB = 18091, TOKEN = 'test-token-0123456789abcdef';
const shots = process.env.SHOTS || '/tmp/onair-shots';
fs.mkdirSync(shots, { recursive: true });
const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'onair-'));
const srv = spawn(process.execPath, ['src/index.mjs'], { env: { ...process.env, PORT: String(PORT), ADMIN_TOKEN: TOKEN, DATA_DIR: dataDir, ICE_PORT_MIN: '41100', ICE_PORT_MAX: '41150' }, stdio: 'ignore' });
const html = fs.readFileSync(new URL('../../web/index.html', import.meta.url));
const web = http.createServer((q, r) => { r.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }); r.end(html); }).listen(WEB);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const fails = []; const ok = (c, m) => { console.log((c ? 'PASS ' : 'FAIL ') + m); if (!c) fails.push(m); };
await sleep(800);

const ws = new WebSocket(`ws://127.0.0.1:${PORT}/ingest`);
let status = null;
ws.on('message', (d) => { const m = JSON.parse(d.toString()); if (m.type === 'challenge') ws.send(JSON.stringify({ type: 'auth', mac: crypto.createHmac('sha256', TOKEN).update(m.nonce).digest('hex') })); if (m.type === 'status') status = m; });
while (!status) await sleep(50);
const key = status.key;
const enc = new OpusScript(48000, 2, OpusScript.Application.AUDIO); let ph = 0;
setInterval(() => { const pcm = new Int16Array(1920); for (let i = 0; i < 960; i++) { const v = Math.round(Math.sin(ph) * 6000); ph += 2 * Math.PI * 330 / 48000; pcm[2 * i] = pcm[2 * i + 1] = v; } if (ws.readyState === 1) ws.send(enc.encode(Buffer.from(pcm.buffer), 960)); }, 20);
// a cover (tiny PNG made in-browser later is overkill; use a 2x2 PNG)
const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP4z8DwnwEIGBgYGBgYAAAzBwH/0p3sVQAAAABJRU5ErkJggg==', 'base64');

const browser = await chromium.launch({ executablePath: '/usr/bin/google-chrome', args: ['--autoplay-policy=no-user-gesture-required', '--no-sandbox'] });
const url = `http://127.0.0.1:${WEB}/#s=127.0.0.1:${PORT}&k=${key}`;

const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, locale: 'ru-RU' });
const errors = []; page.on('pageerror', (e) => errors.push(e.message)); page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
let answerSdp = '';
page.on('request', (r) => { if (r.url().includes('/api/answer')) answerSdp = JSON.parse(r.postData() || '{}').sdp || ''; });
await page.goto(url);
ok(await page.isVisible('#v-join'), 'join form shown first');
await page.screenshot({ path: `${shots}/1-join.png` });
await page.fill('#name', 'Андрей');
await page.click('#joinForm button[type=submit]');
await sleep(2500);
ok(await page.isVisible('#msgTitle') && (await page.textContent('#msgTitle')).includes('не в эфире'), 'offline screen while not live');
await page.screenshot({ path: `${shots}/2-offline.png` });

ws.send(JSON.stringify({ type: 'live', on: true }));
ws.send(JSON.stringify({ type: 'meta', show: true, host: 'Дмитрий', app: 'Spotify', title: 'Северное сияние', artist: 'Lumen Drift', position: 102, duration: 238, playing: true }));
ws.send(JSON.stringify({ type: 'cover', mime: 'image/png', data: png.toString('base64') }));
await sleep(2500);
ok(await page.isVisible('#v-player'), 'player shown when live');
ok(/a=fmtp:\d+ [^\r\n]*stereo=1/.test(answerSdp), 'answer asks for stereo Opus');
ok((await page.textContent('#title')) === 'Северное сияние', 'title rendered');
ok((await page.textContent('#src')).includes('Дмитрий транслирует из Spotify'), 'source line rendered');
ok(await page.isVisible('#prog'), 'progress visible');
ok((await page.textContent('#nListen')).includes('1 слушатель'), 'listener count: ' + await page.textContent('#nListen'));
ok(await page.$eval('#cover img', (i) => i.naturalWidth === 2).catch(() => false), 'cover loaded');
await sleep(3500);
const st = await page.evaluate(async () => 1);
ok(await page.isVisible('#latWrap'), 'latency shown: ' + await page.textContent('#lat'));
ok(status.listeners.some((l) => l.name === 'Андрей'), 'host sees name');
await page.screenshot({ path: `${shots}/3-player-desktop.png` });

await page.click('.langs button[data-lang=uk]');
ok((await page.textContent('#src')).includes('транслює з'), 'language switch UA');
await page.click('.langs button[data-lang=en]');
ok((await page.textContent('#nListen')) === '1 listening', 'language switch EN');
await page.click('.langs button[data-lang=ru]');

await page.click('#playBtn');
ok(await page.evaluate(() => document.querySelector('#icPlay').hidden === false), 'pause toggles icon');
await page.click('#playBtn');

ws.send(JSON.stringify({ type: 'meta', show: false, host: 'Дмитрий', app: 'Spotify' }));
await sleep(500);
ok((await page.textContent('#title')) === 'Звук эфира' && !(await page.isVisible('#prog')), 'hidden title mode');

const m = await browser.newPage({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, locale: 'ru-RU' });
await m.goto(url);
await m.fill('#name', 'Оля'); await m.click('#joinForm button[type=submit]');
ws.send(JSON.stringify({ type: 'meta', show: true, host: 'Дмитрий', app: 'Spotify', title: 'Северное сияние', artist: 'Lumen Drift', position: 102, duration: 238, playing: true }));
await sleep(3000);
ok(await m.isVisible('#v-player'), 'mobile player');
await m.screenshot({ path: `${shots}/4-player-mobile.png` });
ok((await page.textContent('#nListen')).includes('2 слушателя'), 'count updates to 2');

ws.send(JSON.stringify({ type: 'live', on: false }));
await sleep(600);
ok((await page.textContent('#msgTitle')).includes('не в эфире'), 'back to offline on stop');
ws.send(JSON.stringify({ type: 'live', on: true }));
await sleep(600);
ok(await page.isVisible('#v-player'), 'player again on start');

const mobileId = status.listeners.find((l) => l.name === 'Оля')?.id;
ws.send(JSON.stringify({ type: 'kick', id: mobileId }));
await sleep(3500);
ok((await m.textContent('#msgTitle')).includes('Вас отключили'), 'kicked listener sees the kicked screen');
ok(!status.listeners.some((l) => l.name === 'Оля'), 'kicked listener does not reconnect by itself');
await m.click('#msgBtn');
await sleep(3000);
ok(await m.isVisible('#v-player') && status.listeners.some((l) => l.name === 'Оля'), 'kicked listener can reconnect on purpose');

ws.send(JSON.stringify({ type: 'rotateKey' }));
await sleep(1200);
ok((await page.textContent('#msgTitle')).includes('больше не работает'), 'key rotated screen');
await page.screenshot({ path: `${shots}/5-key.png` });

const bad = await browser.newPage({ locale: 'ru-RU' });
await bad.goto(`http://127.0.0.1:${WEB}/`);
ok((await bad.textContent('#msgTitle')).includes('неполная'), 'incomplete link screen');

ok(errors.length === 0, 'no page errors: ' + errors.join(' | '));
await browser.close(); srv.kill(); web.close(); ws.close();
if (fails.length) process.exit(1);
console.log('\nALL PASSED');
process.exit(0);
