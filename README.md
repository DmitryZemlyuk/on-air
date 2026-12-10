# On Air

Stream the sound of one Windows app to friends. They open a link and listen in the browser, with no install and about 0.3 s of delay. Audio only: think of it as a private radio, or a Discord stream without the call.

- **Windows app** (`app/`): a tray flyout. You pick an app that is playing sound, then go on air. It captures only that app (WASAPI application loopback, child processes included), encodes Opus at 128 kbit/s and shows "now playing" (title, artist, cover) from the Windows media controls. The UI is in Ukrainian, Russian and English.
- **Server** (`server/`): a small Node relay (WebRTC via [werift](https://github.com/shinyoshiaki/werift-webrtc)). It takes one stream from the app and serves it to up to 20 listeners. Each listener adds about 130 kbit/s of upload on the server, nothing on the PC.
- **Listener page** (`web/`): a single static page on GitHub Pages. The server address and the listener key travel in the link's `#fragment`.
- **Worker** (`worker/`): an optional Cloudflare Worker that gives the server HTTPS/WSS.

## How it fits together

```
Windows app ──WSS (Opus frames, HMAC auth)──▶ server ──WebRTC (UDP)──▶ browsers
                                               ▲
listener page (GitHub Pages) ──HTTPS: SDP offer/answer, cover──┘
```

The listener key can be rotated from the app at any time. Old links stop working and connected listeners are dropped.

## Server

Requires Docker on a host with a public IP.

```sh
cd server
cp .env.example .env    # set ADMIN_TOKEN (long random string) and PUBLIC_IP
mkdir -p data && sudo chown 1000:1000 data
docker compose up -d --build
```

Open TCP `PORT` (8880 by default) and the UDP range `ICE_PORT_MIN`–`ICE_PORT_MAX` (40000–40100 by default) in the firewall.

## App

Download the latest `OnAir-*-windows-x64.exe` from Releases. It is a portable app and needs no admin rights. In Settings, enter the server address and the same `ADMIN_TOKEN`.

## Development

```sh
cd app/src-tauri && cargo test
cd server && npm ci && node test/e2e.mjs && node test/page.mjs   # needs Google Chrome
```

On Linux the app runs with a test-tone source: `ONAIR_FAKE=1 ONAIR_TOKEN=... cargo run`.

Icons: [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) (MIT).
