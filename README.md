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

Requires Docker on a host with a public IP. Copy the server package (`server/`, without `node_modules` and `test`) to the host and run the installer:

```sh
sudo bash install.sh
```

It creates `.env` on the first run (random `ADMIN_TOKEN`, detected public IP) and keeps it on updates. It also opens TCP `PORT` (8880) and UDP `ICE_PORT_MIN`–`ICE_PORT_MAX` (40000–40100) in iptables, builds and starts the container, checks that it answers, and prints the token. Cloud firewalls (security lists) still need the same ports.

## App

Download the latest `OnAir-*-windows-x64.exe` from Releases. It is a portable app and needs no admin rights. To update later without the SmartScreen prompt, keep it as `OnAir.exe` next to `update.mjs` (also in Releases) and run `node update.mjs`. In Settings, enter the server address and the same `ADMIN_TOKEN`.

## Development

```sh
cd app/src-tauri && cargo test
cd server && npm ci && node test/e2e.mjs && node test/page.mjs   # needs Google Chrome
```

On Linux the app runs with a test-tone source: `ONAIR_FAKE=1 ONAIR_TOKEN=... cargo run`.

Icons: [Fluent UI System Icons](https://github.com/microsoft/fluentui-system-icons) (MIT).
