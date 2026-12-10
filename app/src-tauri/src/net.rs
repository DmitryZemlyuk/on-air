//! WebSocket link to the server: authentication, audio frames, control messages,
//! status (listener key, who is listening). Reconnects by itself.

use crate::core::{now_ms, Ctrl, Listener, Shared};
use crate::settings;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::time::Duration;
use tokio::time::{interval, sleep, timeout, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;

pub fn auth_mac(token: &str, nonce: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(token.as_bytes()).expect("hmac accepts any key length");
    m.update(nonce.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

fn set_status(core: &Shared, status: &str, message: &str) {
    let mut st = core.st.lock().unwrap();
    if st.server.status != status || st.server.message != message {
        st.server.status = status.into();
        st.server.message = message.into();
        if status != "ok" {
            st.server.listeners.clear();
            st.server.rtt = None;
        }
        drop(st);
        core.mark_changed();
    }
}

enum End {
    /// Settings changed: reconnect right away.
    Restart,
    /// Wrong token: wait for new settings.
    Auth,
    /// Network trouble: retry after a pause.
    Error(String),
}

pub async fn run(core: Shared) {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut ctrl_rx = core.ctrl_rx.lock().unwrap().take().expect("net task started twice");
    let mut audio_rx = core.audio_rx.lock().unwrap().take().expect("net task started twice");
    let mut backoff = 1u64;
    loop {
        let server = core.settings().server;
        let token = core.token();
        let Some(url) = settings::ingest_url(&server).filter(|_| !token.is_empty()) else {
            set_status(&core, "unset", "");
            drain_until_restart(&core, &mut ctrl_rx, &mut audio_rx).await;
            continue;
        };
        set_status(&core, "connecting", "");
        let end = session(&core, &url, &token, &mut ctrl_rx, &mut audio_rx).await;
        // Who is listening is unknown until the next status (a baseline, not news).
        let _ = core.notify_tx.send(crate::notify::Input::Reset);
        match end {
            End::Restart => {
                backoff = 1;
            }
            End::Auth => {
                set_status(&core, "auth", "");
                drain_until_restart(&core, &mut ctrl_rx, &mut audio_rx).await;
                backoff = 1;
            }
            End::Error(msg) => {
                log::warn!("server link: {msg}");
                set_status(&core, "error", &msg);
                let wait = Duration::from_secs(backoff.min(30));
                backoff = (backoff * 2).min(30);
                tokio::select! {
                    _ = sleep(wait) => {}
                    _ = core.net_restart.notified() => { backoff = 1; }
                    _ = drain(&mut ctrl_rx, &mut audio_rx) => {}
                }
            }
        }
    }
}

/// Throws away what is queued while there is no connection (sent fresh on reconnect).
async fn drain(ctrl_rx: &mut tokio::sync::mpsc::UnboundedReceiver<Ctrl>, audio_rx: &mut tokio::sync::mpsc::Receiver<Vec<u8>>) {
    loop {
        tokio::select! {
            c = ctrl_rx.recv() => if c.is_none() { std::future::pending::<()>().await },
            a = audio_rx.recv() => if a.is_none() { std::future::pending::<()>().await },
        }
    }
}

async fn drain_until_restart(core: &Shared, ctrl_rx: &mut tokio::sync::mpsc::UnboundedReceiver<Ctrl>, audio_rx: &mut tokio::sync::mpsc::Receiver<Vec<u8>>) {
    tokio::select! {
        _ = core.net_restart.notified() => {}
        _ = drain(ctrl_rx, audio_rx) => {}
    }
}

async fn session(
    core: &Shared,
    url: &str,
    token: &str,
    ctrl_rx: &mut tokio::sync::mpsc::UnboundedReceiver<Ctrl>,
    audio_rx: &mut tokio::sync::mpsc::Receiver<Vec<u8>>,
) -> End {
    let connect = tokio_tungstenite::connect_async(url);
    let ws = tokio::select! {
        r = timeout(Duration::from_secs(12), connect) => match r {
            Ok(Ok((ws, _))) => ws,
            Ok(Err(e)) => return End::Error(short_err(&e.to_string())),
            Err(_) => return End::Error("timeout".into()),
        },
        _ = core.net_restart.notified() => return End::Restart,
    };
    let (mut tx, mut rx) = ws.split();

    // Challenge -> HMAC answer -> ready.
    let handshake = async {
        let mut nonce = None;
        while let Some(msg) = rx.next().await {
            match msg {
                Ok(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                    match v["type"].as_str() {
                        Some("challenge") => {
                            let n = v["nonce"].as_str().unwrap_or("").to_string();
                            let mac = auth_mac(token, &n);
                            if tx.send(Message::text(json!({"type":"auth","mac":mac}).to_string())).await.is_err() {
                                return Err(End::Error("send".into()));
                            }
                            nonce = Some(n);
                        }
                        Some("ready") if nonce.is_some() => return Ok(()),
                        _ => {}
                    }
                }
                Ok(Message::Close(Some(f))) if u16::from(f.code) == 4003 => return Err(End::Auth),
                Ok(Message::Close(_)) => return Err(End::Error("closed".into())),
                Ok(_) => {}
                Err(e) => return Err(End::Error(short_err(&e.to_string()))),
            }
        }
        Err(End::Error("closed".into()))
    };
    match timeout(Duration::from_secs(10), handshake).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return e,
        Err(_) => return End::Error("timeout".into()),
    }
    set_status(core, "ok", "");

    // Bring the server up to date (it forgets everything when we disconnect).
    let mut hello = Vec::new();
    let live = core.st.lock().unwrap().live;
    if live {
        hello.push(json!({"type":"live","on":true}));
    }
    if let Some(m) = core.last_meta.lock().unwrap().clone() {
        hello.push(m);
    }
    if let Some(c) = core.last_cover.lock().unwrap().clone() {
        hello.push(c);
    }
    for m in hello {
        if tx.send(Message::text(m.to_string())).await.is_err() {
            return End::Error("send".into());
        }
    }
    // Audio queued before the link was up is stale.
    while audio_rx.try_recv().is_ok() {}

    let mut ping = interval(Duration::from_secs(10));
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_pong = now_ms();
    let mut first_status = true;
    loop {
        tokio::select! {
            _ = core.net_restart.notified() => {
                let _ = tx.send(Message::Close(None)).await;
                return End::Restart;
            }
            c = ctrl_rx.recv() => {
                let Some(Ctrl::Json(v)) = c else { return End::Error("closed".into()) };
                if tx.send(Message::text(v.to_string())).await.is_err() {
                    return End::Error("send".into());
                }
            }
            a = audio_rx.recv() => {
                let Some(pkt) = a else { return End::Error("closed".into()) };
                if core.st.lock().unwrap().live && tx.send(Message::binary(pkt)).await.is_err() {
                    return End::Error("send".into());
                }
            }
            _ = ping.tick() => {
                if now_ms().saturating_sub(last_pong) > 35_000 {
                    return End::Error("timeout".into());
                }
                let msg = json!({"type":"ping","t":now_ms()}).to_string();
                if tx.send(Message::text(msg)).await.is_err() {
                    return End::Error("send".into());
                }
            }
            m = rx.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                    match v["type"].as_str() {
                        Some("status") => {
                            apply_status(core, &v, first_status);
                            first_status = false;
                        }
                        Some("pong") => {
                            last_pong = now_ms();
                            if let Some(t) = v["t"].as_u64() {
                                let rtt = now_ms().saturating_sub(t) as u32;
                                let mut st = core.st.lock().unwrap();
                                if st.server.rtt != Some(rtt) {
                                    st.server.rtt = Some(rtt);
                                    drop(st);
                                    core.mark_changed();
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => { last_pong = now_ms(); }
                Some(Ok(Message::Close(f))) => {
                    if f.as_ref().is_some_and(|f| u16::from(f.code) == 4003) {
                        return End::Auth;
                    }
                    return End::Error("closed".into());
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return End::Error(short_err(&e.to_string())),
                None => return End::Error("closed".into()),
            }
        }
    }
}

pub fn apply_status(core: &Shared, v: &Value, baseline: bool) {
    let listeners: Vec<Listener> = v["listeners"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|l| Listener {
                    id: l["id"].as_str().unwrap_or("").to_string(),
                    name: l["name"].as_str().unwrap_or("?").to_string(),
                    since: l["since"].as_u64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut st = core.st.lock().unwrap();
    st.server.key = v["key"].as_str().unwrap_or("").to_string();
    st.server.max = v["max"].as_u64().unwrap_or(20) as usize;
    let names = listeners.iter().map(|l| l.name.clone()).collect();
    st.server.listeners = listeners;
    drop(st);
    let _ = core.notify_tx.send(crate::notify::Input::Listeners { names, baseline });
    core.mark_changed();
}

fn short_err(e: &str) -> String {
    let e = e.trim();
    let mut s: String = e.chars().take(120).collect();
    if e.chars().count() > 120 {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_matches_node() {
        // node -e "console.log(require('crypto').createHmac('sha256','test-token-0123456789abcdef').update('abc').digest('hex'))"
        assert_eq!(auth_mac("test-token-0123456789abcdef", "abc"), "047dfba9b59ade37f29a757cd69a4bd2e8c0163165eefc9ce2c10b81d003d991");
    }
}
