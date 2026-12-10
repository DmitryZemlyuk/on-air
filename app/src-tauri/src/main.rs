#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod capture;
mod core;
mod encoder;
mod i18n;
mod media;
mod net;
mod notify;
mod platform;
mod popup;
mod settings;
mod trayicon;

use crate::capture::{Capture, Ended};
use crate::core::{now_ms, AppEntry, Shared, Snapshot, Track};
use crate::settings::Settings;
use base64::Engine;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Rect, Runtime, WebviewWindow, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_clipboard_manager::ClipboardExt;

const TRAY_ID: &str = "main";
const DEFAULT_POPUP_HEIGHT: f64 = 480.0;

struct AppState {
    core: Shared,
    capture: Mutex<Option<Capture>>,
    /// Bumped for every capture started, so a stale "capture ended" can't stop a newer one.
    capture_gen: AtomicU64,
    /// Media info must be (re)sent to the server on the next media poll.
    force_meta: Arc<AtomicBool>,
    last_blur_hide: AtomicU64,
    /// When the popup was last resized by us: some window systems report a focus loss
    /// right after a resize, which must not close the popup.
    last_resize: AtomicU64,
    /// What the tray shows: (look, light taskbar, px), to skip redundant redraws.
    last_look: Mutex<Option<(trayicon::Look, bool, u32)>>,
    /// (lang, live) the tray menu was built for.
    menu_key: Mutex<(String, bool)>,
    anchor: Mutex<Option<popup::Anchor>>,
    popup_height: Mutex<f64>,
    pending_show: Mutex<Option<(u64, Option<Rect>)>>,
    show_seq: AtomicU64,
}

// ---------------------------------------------------------------- commands

#[tauri::command]
fn get_platform() -> platform::PlatformInfo {
    platform::info()
}

#[tauri::command]
fn get_snapshot(state: tauri::State<AppState>) -> Snapshot {
    state.core.snapshot()
}

#[tauri::command]
fn select_app(app: AppHandle, state: tauri::State<AppState>, key: String) -> Result<(), String> {
    let core = &state.core;
    let (live, previous) = {
        let mut st = core.st.lock().unwrap();
        if st.selected == key {
            return Ok(());
        }
        let prev = std::mem::replace(&mut st.selected, key.clone());
        (st.live, prev)
    };
    if live {
        // Switch the source without leaving the air; on failure keep the old one.
        if let Err(e) = start_live(&app) {
            core.st.lock().unwrap().selected = previous;
            core.mark_changed();
            return Err(e);
        }
    }
    {
        let mut s = core.settings.write().unwrap();
        s.last_app = key;
        let _ = settings::save(&core.settings_path, &s);
    }
    core.mark_changed();
    Ok(())
}

#[tauri::command]
fn set_live(app: AppHandle, on: bool) -> Result<(), String> {
    if on {
        start_live(&app)
    } else {
        stop_live(&app, "");
        Ok(())
    }
}

#[tauri::command]
fn set_show_track(state: tauri::State<AppState>, on: bool) {
    let core = &state.core;
    {
        let mut s = core.settings.write().unwrap();
        s.show_track = on;
        let _ = settings::save(&core.settings_path, &s);
    }
    state.force_meta.store(true, Ordering::Relaxed);
    core.mark_changed();
}

#[tauri::command]
fn copy_link(app: AppHandle, state: tauri::State<AppState>) -> bool {
    match state.core.snapshot().link {
        Some(link) => app.clipboard().write_text(link).is_ok(),
        None => false,
    }
}

#[tauri::command]
fn rotate_key(state: tauri::State<AppState>) {
    // Everyone gets disconnected on purpose: no "stopped listening" for each of them.
    let _ = state.core.notify_tx.send(notify::Input::Reset);
    state.core.send(json!({"type":"rotateKey"}));
}

#[tauri::command]
fn kick(state: tauri::State<AppState>, id: String) {
    let name = state.core.st.lock().unwrap().server.listeners.iter().find(|l| l.id == id).map(|l| l.name.clone());
    if let Some(n) = name {
        let _ = state.core.notify_tx.send(notify::Input::Kicked(n));
    }
    state.core.send(json!({"type":"kick","id":id}));
}

#[tauri::command]
fn save_settings(app: AppHandle, state: tauri::State<AppState>, mut settings: Settings, token: Option<String>) -> Result<Snapshot, String> {
    let core = &state.core;
    settings.sanitize();
    let old = core.settings();
    // Managed elsewhere; the page may hold older copies.
    settings.last_app = old.last_app.clone();
    settings.show_track = old.show_track;

    let mut token_changed = false;
    if let Some(t) = token {
        let t = t.trim().to_string();
        if t != core.token() {
            settings::set_token(&t)?;
            *core.token.write().unwrap() = t;
            token_changed = true;
        }
    }
    settings::save(&core.settings_path, &settings)?;
    *core.settings.write().unwrap() = settings.clone();

    if settings.autostart != old.autostart {
        let al = app.autolaunch();
        let r = if settings.autostart { al.enable() } else { al.disable() };
        if let Err(e) = r {
            log::warn!("autostart: {e}");
        }
    }
    if token_changed || settings.server != old.server {
        core.net_restart.notify_one();
    }
    if settings.host_name != old.host_name {
        state.force_meta.store(true, Ordering::Relaxed);
    }
    core.mark_changed();
    Ok(core.snapshot())
}

#[tauri::command]
fn set_popup_height(window: WebviewWindow, state: tauri::State<AppState>, height: f64) {
    let h = height.clamp(160.0, 900.0);
    *state.popup_height.lock().unwrap() = h;
    state.last_resize.store(now_ms(), Ordering::Relaxed);
    let scale = window.scale_factor().unwrap_or(1.0);
    let new_w = (popup::popup_width() * scale).round() as u32;
    let new_h = (h * scale).round() as u32;
    let _ = window.set_size(tauri::PhysicalSize::new(new_w, new_h));
    if let Some(anchor) = *state.anchor.lock().unwrap() {
        let (x, y) = anchor.window_pos(new_h as i32);
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

#[tauri::command]
fn hide_popup(window: WebviewWindow, state: tauri::State<AppState>) {
    let _ = window.hide();
    state.core.popup_visible.store(false, Ordering::Relaxed);
}

#[tauri::command]
fn reveal_popup(app: AppHandle, id: u64, height: f64) -> bool {
    reveal(&app, id, Some(height))
}

#[tauri::command]
fn quit_app(app: AppHandle) {
    stop_live(&app, "");
    app.exit(0);
}

// ---------------------------------------------------------------- broadcasting

fn start_live<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let core = state.core.clone();
    let (key, known_pid) = {
        let st = core.st.lock().unwrap();
        let pid = st.apps.iter().find(|a| a.key == st.selected).map(|a| a.pid);
        (st.selected.clone(), pid)
    };
    if key.is_empty() {
        return Err("no_app".into());
    }
    let pid = if key == "test-tone" && apps::fake_enabled() {
        u32::MAX
    } else {
        match known_pid.filter(|p| *p != 0).or_else(|| apps::Lister::new().find_pid(&key)) {
            Some(p) => p,
            None => return Err("not_running".into()),
        }
    };

    // Replace a running capture (source switch).
    if let Some(old) = state.capture.lock().unwrap().take() {
        old.stop();
    }
    let handle = app.clone();
    let gen = state.capture_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let cap = capture::start(core.clone(), pid, move |ended| {
        let reason = match ended {
            Ended::Closed => "closed",
            _ => "capture",
        };
        // Joins the capture thread, so it can't run on it.
        std::thread::spawn(move || {
            if handle.state::<AppState>().capture_gen.load(Ordering::SeqCst) == gen {
                stop_live(&handle, reason);
            }
        });
    });
    *state.capture.lock().unwrap() = Some(cap);

    let was_live = {
        let mut st = core.st.lock().unwrap();
        let was = st.live;
        st.live = true;
        if !was {
            st.live_since = now_ms();
        }
        st.stop_reason.clear();
        was
    };
    if !was_live {
        core.send(json!({"type":"live","on":true}));
    }
    // Forget the previous app's track: the media loop sends the new one right away.
    *core.last_meta.lock().unwrap() = None;
    *core.last_cover.lock().unwrap() = None;
    state.force_meta.store(true, Ordering::Relaxed);
    core.mark_changed();
    Ok(())
}

fn stop_live<R: Runtime>(app: &AppHandle<R>, reason: &str) {
    let state = app.state::<AppState>();
    let core = &state.core;
    let cap = state.capture.lock().unwrap().take();
    if let Some(c) = cap {
        c.stop();
    }
    let was = {
        let mut st = core.st.lock().unwrap();
        let was = st.live;
        st.live = false;
        st.level = 0.0;
        st.kbps = 0;
        if was || !reason.is_empty() {
            st.stop_reason = reason.to_string();
        }
        was
    };
    if was {
        core.send(json!({"type":"live","on":false}));
    }
    core.mark_changed();
}

// ---------------------------------------------------------------- background loops

/// Lists the apps that play sound. Fast while the popup is open (live level meters).
fn apps_loop(core: Shared) {
    #[cfg(windows)]
    let _ = wasapi::initialize_mta();
    let mut lister = apps::Lister::new();
    let t0 = Instant::now();
    loop {
        let sessions = apps::sessions();
        let mut list = lister.build(&sessions);
        if apps::fake_enabled() {
            list.insert(0, apps::fake_entry(t0.elapsed().as_secs_f64()));
        }
        {
            let mut st = core.st.lock().unwrap();
            // Keep the chosen app in the list even when it is quiet or closed.
            if !st.selected.is_empty() && !list.iter().any(|a| a.key == st.selected) {
                let key = st.selected.clone();
                list.push(AppEntry { name: apps::friendly_name(&key), key, pid: 0, level: 0.0, active: false, volume: 1.0, muted: false });
            }
            if st.selected.is_empty() {
                if let Some(first) = list.iter().find(|a| a.active) {
                    st.selected = first.key.clone();
                }
            }
            if st.apps != list {
                st.apps = list;
                drop(st);
                if core.popup_visible() {
                    core.mark_changed();
                }
            }
        }
        std::thread::sleep(if core.popup_visible() { Duration::from_millis(150) } else { Duration::from_millis(1500) });
    }
}

/// Reads "now playing" for the listed apps; while live, keeps the server's copy of the
/// chosen app's track (and cover) current.
fn media_loop(core: Shared, force: Arc<AtomicBool>) {
    let mut cover_key = String::new(); // title|artist of the cover last sent (or given up on)
    let mut miss_key = String::new(); // track whose cover hasn't shown up yet
    let mut misses = 0u32;
    let mut last_cover_hash = 0u64;
    let mut cover_id = 0u64;
    let mut last_sent: Option<(serde_json::Value, Instant)> = None;
    let readers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut covers_paused_until = Instant::now();
    loop {
        let (live, selected, keys) = {
            let st = core.st.lock().unwrap();
            (st.live, st.selected.clone(), st.apps.iter().map(|a| a.key.clone()).collect::<Vec<_>>())
        };
        let s = core.settings();
        let forced = force.swap(false, Ordering::Relaxed);
        if forced {
            cover_key.clear();
            miss_key.clear();
            last_cover_hash = 0;
            last_sent = None;
        }
        let infos: Option<Vec<media::Info>> = if live || core.popup_visible() {
            let want = {
                let (selected, cover_key) = (selected.clone(), cover_key.clone());
                let covers = live && s.show_track && Instant::now() >= covers_paused_until;
                move |aumid: &str, t: &Track| -> bool {
                    covers && media::aumid_matches(aumid, &selected) && format!("{}|{}", t.title, t.artist) != cover_key
                }
            };
            // Windows media calls block until the player answers, and a misbehaving
            // player may never answer: read on a helper thread and give up after 4 s,
            // so metadata keeps flowing for the rest. At most a few stuck helpers.
            if readers.load(Ordering::SeqCst) >= 3 {
                None
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                let n = readers.clone();
                n.fetch_add(1, Ordering::SeqCst);
                let spawned = std::thread::Builder::new().name("media-read".into()).spawn(move || {
                    media::init_thread();
                    let r = media::read(&want);
                    n.fetch_sub(1, Ordering::SeqCst);
                    let _ = tx.send(r);
                });
                if spawned.is_err() {
                    readers.fetch_sub(1, Ordering::SeqCst);
                }
                match rx.recv_timeout(Duration::from_secs(4)) {
                    Ok(r) => Some(r),
                    Err(_) => {
                        log::warn!("media info: no answer in 4 s; covers paused for 30 s");
                        covers_paused_until = Instant::now() + Duration::from_secs(30);
                        None
                    }
                }
            }
        } else {
            Some(Vec::new())
        };
        // No answer this time: keep what listeners and the popup already show.
        let Some(infos) = infos else {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };

        // Per-app tracks for the popup.
        let mut tracks: Vec<(String, Track)> = Vec::new();
        for k in &keys {
            if let Some(i) = infos.iter().find(|i| media::aumid_matches(&i.aumid, k)) {
                let mut t = i.track.clone();
                if *k == selected {
                    t.cover_id = cover_id;
                }
                tracks.push((k.clone(), t));
            }
        }
        {
            let mut st = core.st.lock().unwrap();
            if st.tracks != tracks {
                st.tracks = tracks;
                drop(st);
                core.mark_changed();
            }
        }

        if live {
            let app_name = core
                .st
                .lock()
                .unwrap()
                .apps
                .iter()
                .find(|a| a.key == selected)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| apps::friendly_name(&selected));
            let info = infos.iter().find(|i| media::aumid_matches(&i.aumid, &selected));
            let msg = match (s.show_track, info) {
                (true, Some(i)) => json!({
                    "type": "meta", "show": true, "host": s.host_name, "app": app_name,
                    "title": i.track.title, "artist": i.track.artist,
                    "position": i.track.position, "duration": i.track.duration, "playing": i.track.playing,
                }),
                _ => json!({"type":"meta","show": s.show_track, "host": s.host_name, "app": app_name}),
            };
            // Cover: once per track. Players often publish it a moment after the title,
            // so a missing cover is retried for a few seconds before the old one is cleared.
            match info.filter(|_| s.show_track) {
                Some(i) => {
                    let key = format!("{}|{}", i.track.title, i.track.artist);
                    if key != cover_key {
                        // Right after a track change some players still hand out the
                        // previous cover: the same picture as last time counts as "not yet".
                        let cover = i.cover.as_ref().filter(|(data, _)| hash_bytes(data) != last_cover_hash || misses >= 5);
                        match cover {
                            Some((data, mime)) => {
                                last_cover_hash = hash_bytes(data);
                                misses = 0;
                                miss_key.clear();
                                cover_id += 1;
                                cover_key = key;
                                let c = json!({"type":"cover","mime":mime,"data":base64::engine::general_purpose::STANDARD.encode(data)});
                                *core.last_cover.lock().unwrap() = Some(c.clone());
                                core.send(c);
                            }
                            None => {
                                if miss_key != key {
                                    miss_key = key.clone();
                                    misses = 0;
                                }
                                misses += 1;
                                if misses >= 6 {
                                    // Nothing new after a few seconds: this track has no cover.
                                    cover_key = key;
                                    last_cover_hash = 0;
                                    *core.last_cover.lock().unwrap() = None;
                                    core.send(json!({"type":"cover"}));
                                }
                            }
                        }
                    }
                }
                None => {
                    if !cover_key.is_empty() || !miss_key.is_empty() {
                        cover_key.clear();
                        miss_key.clear();
                        *core.last_cover.lock().unwrap() = None;
                        core.send(json!({"type":"cover"}));
                    }
                }
            }
            if meta_needs_send(last_sent.as_ref(), &msg) {
                *core.last_meta.lock().unwrap() = Some(msg.clone());
                core.send(msg.clone());
                last_sent = Some((msg, Instant::now()));
            }
        } else {
            last_sent = None;
            cover_key.clear();
            miss_key.clear();
        }
        let pause = if live || core.popup_visible() { 1000 } else { 3000 };
        for _ in 0..(pause / 100) {
            std::thread::sleep(Duration::from_millis(100));
            if force.load(Ordering::Relaxed) {
                break;
            }
        }
    }
}

fn hash_bytes(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish() | 1 // never 0, which means "none sent"
}

/// Send when anything but the position changed, when the position jumped (seek), or
/// every 15 s to keep listeners' progress bars honest.
fn meta_needs_send(last: Option<&(serde_json::Value, Instant)>, msg: &serde_json::Value) -> bool {
    let Some((prev, at)) = last else { return true };
    let strip = |v: &serde_json::Value| {
        let mut v = v.clone();
        if let Some(o) = v.as_object_mut() {
            o.remove("position");
        }
        v
    };
    if strip(prev) != strip(msg) {
        return true;
    }
    let elapsed = at.elapsed().as_secs_f64();
    if elapsed >= 15.0 {
        return true;
    }
    if let (Some(p0), Some(p1)) = (prev["position"].as_f64(), msg["position"].as_f64()) {
        let expected = if msg["playing"].as_bool().unwrap_or(false) { p0 + elapsed } else { p0 };
        return (p1 - expected).abs() > 3.0;
    }
    false
}

/// Shows a notification when someone starts or stops listening (if enabled).
fn notify_loop(app: AppHandle, app_id: String) {
    media::init_thread();
    let core = app.state::<AppState>().core.clone();
    let Some(rx) = core.notify_rx.lock().unwrap().take() else { return };
    let mut tracker = notify::Tracker::default();
    loop {
        let mut notes = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(input) => tracker.input(input, Instant::now()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Vec::new(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
        };
        notes.extend(tracker.tick(Instant::now()));
        let s = core.settings();
        if notes.is_empty() || !s.notify_listeners {
            continue;
        }
        let t = i18n::get(s.resolved_lang());
        for n in notes {
            let (title, total, sound) = match &n {
                notify::Note::Joined { name, total } => ((t.joined)(name), *total, true),
                notify::Note::Left { name, total } => ((t.left)(name), *total, false),
            };
            let h = app.clone();
            notify::show(&app_id, &title, &(t.listeners)(total), sound, move || show_popup(&h, None));
        }
    }
}

fn build_menu<R: Runtime>(app: &AppHandle<R>, lang: &str, live: bool) -> tauri::Result<Menu<R>> {
    let t = i18n::get(lang);
    let open = MenuItem::with_id(app, "open", t.open, true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", if live { t.stop } else { t.start }, true, None::<&str>)?;
    let copy = MenuItem::with_id(app, "copy", t.copy_link, true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", t.quit, true, None::<&str>)?;
    Menu::with_items(app, &[&open, &toggle, &copy, &sep, &quit])
}

fn tooltip(snap: &Snapshot) -> String {
    let t = i18n::get(&snap.lang);
    if snap.state.live {
        let app = snap.state.apps.iter().find(|a| a.key == snap.state.selected).map(|a| a.name.as_str()).unwrap_or("");
        format!("On Air – {} · {} · {}", t.on_air, app, (t.listeners)(snap.state.server.listeners.len()))
    } else {
        format!("On Air – {}", t.off_air)
    }
}

fn apply_tray<R: Runtime>(app: &AppHandle<R>, tray_icon: &TrayIcon<R>, snap: &Snapshot) {
    let state = app.state::<AppState>();
    let look = if snap.state.live { trayicon::Look::Live } else { trayicon::Look::Idle };
    let scale = app.primary_monitor().ok().flatten().map(|m| m.scale_factor()).unwrap_or(1.0);
    let key = (look, trayicon::system_uses_light_theme(), trayicon::tray_px(scale));
    {
        let mut last = state.last_look.lock().unwrap();
        if last.as_ref() != Some(&key) {
            let _ = tray_icon.set_icon(Some(trayicon::render(look, key.2)));
            *last = Some(key);
        }
    }
    let _ = tray_icon.set_tooltip(Some(tooltip(snap)));
    let mk = (snap.lang.clone(), snap.state.live);
    let mut menu_key = state.menu_key.lock().unwrap();
    if *menu_key != mk {
        if let Ok(menu) = build_menu(app, &mk.0, mk.1) {
            let _ = tray_icon.set_menu(Some(menu));
            *menu_key = mk;
        }
    }
}

async fn change_loop(app: AppHandle) {
    let core = app.state::<AppState>().core.clone();
    let mut last: Option<Snapshot> = None;
    let mut periodic = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = core.changed.notified() => {}
            _ = periodic.tick() => {}
        }
        // Coalesce bursts; ~10 updates a second at most (level meters).
        tokio::time::sleep(Duration::from_millis(90)).await;
        let snap = core.snapshot();
        if let Some(tray_icon) = app.tray_by_id(TRAY_ID) {
            apply_tray(&app, &tray_icon, &snap);
        }
        if last.as_ref() != Some(&snap) {
            if core.popup_visible() {
                let _ = app.emit("snapshot", &snap);
            }
            last = Some(snap);
        }
    }
}

// ---------------------------------------------------------------- popup

fn popup_win<R: Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    popup::popup(app)
}

/// Asks the page to render fresh data and report its height first, so the window
/// appears once, at its final size and place.
fn show_popup<R: Runtime>(app: &AppHandle<R>, rect: Option<Rect>) {
    let state = app.state::<AppState>();
    let id = state.show_seq.fetch_add(1, Ordering::Relaxed) + 1;
    *state.pending_show.lock().unwrap() = Some((id, rect));
    state.core.popup_visible.store(true, Ordering::Relaxed);
    let _ = app.emit("popup-prepare", json!({"id": id, "snapshot": state.core.snapshot()}));
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = reveal(&app, id, None);
    });
}

fn reveal<R: Runtime>(app: &AppHandle<R>, id: u64, height: Option<f64>) -> bool {
    let state = app.state::<AppState>();
    let rect = {
        let mut pending = state.pending_show.lock().unwrap();
        match *pending {
            Some((pid, rect)) if pid == id => {
                *pending = None;
                rect
            }
            _ => return false,
        }
    };
    let Some(win) = popup_win(app) else { return false };
    let h = {
        let mut ph = state.popup_height.lock().unwrap();
        if let Some(h) = height {
            *ph = h.clamp(160.0, 900.0);
        }
        *ph
    };
    let anchor = popup::place_popup(&win, rect, h);
    *state.anchor.lock().unwrap() = anchor;
    let _ = win.set_size(tauri::LogicalSize::new(popup::popup_width(), h));
    let _ = win.show();
    let _ = win.set_focus();
    state.core.popup_visible.store(true, Ordering::Relaxed);
    state.core.mark_changed();
    true
}

fn toggle_popup<R: Runtime>(app: &AppHandle<R>, rect: Rect) {
    let Some(win) = popup_win(app) else { return };
    let state = app.state::<AppState>();
    if win.is_visible().unwrap_or(false) {
        let _ = win.hide();
        state.core.popup_visible.store(false, Ordering::Relaxed);
        return;
    }
    if state.pending_show.lock().unwrap().is_some() {
        return;
    }
    if now_ms().saturating_sub(state.last_blur_hide.load(Ordering::Relaxed)) < 350 {
        return;
    }
    show_popup(app, Some(rect));
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_popup(app, None)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![
            get_platform,
            get_snapshot,
            select_app,
            set_live,
            set_show_track,
            copy_link,
            rotate_key,
            kick,
            save_settings,
            set_popup_height,
            hide_popup,
            reveal_popup,
            quit_app
        ])
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            let path = dir.join("settings.json");
            let s = settings::load(&path);
            if s.autostart {
                let _ = app.autolaunch().enable();
            }
            let lang = s.resolved_lang().to_string();
            let core = core::Core::new(s, path, app.package_info().version.to_string());
            let force_meta = Arc::new(AtomicBool::new(false));
            app.manage(AppState {
                core: core.clone(),
                capture: Mutex::new(None),
                capture_gen: AtomicU64::new(0),
                force_meta: force_meta.clone(),
                last_blur_hide: AtomicU64::new(0),
                last_resize: AtomicU64::new(0),
                last_look: Mutex::new(None),
                menu_key: Mutex::new((lang.clone(), false)),
                anchor: Mutex::new(None),
                popup_height: Mutex::new(DEFAULT_POPUP_HEIGHT),
                pending_show: Mutex::new(None),
                show_seq: AtomicU64::new(0),
            });

            let snap = core.snapshot();
            let scale = app.primary_monitor().ok().flatten().map(|m| m.scale_factor()).unwrap_or(1.0);
            TrayIconBuilder::with_id(TRAY_ID)
                .icon(trayicon::render(trayicon::Look::Idle, trayicon::tray_px(scale)))
                .tooltip(tooltip(&snap))
                .menu(&build_menu(app.handle(), &lang, false)?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_popup(app, None),
                    "toggle" => {
                        let live = app.state::<AppState>().core.st.lock().unwrap().live;
                        if live {
                            stop_live(app, "");
                        } else if start_live(app).is_err() {
                            show_popup(app, None);
                        }
                    }
                    "copy" => {
                        let link = app.state::<AppState>().core.snapshot().link;
                        match link {
                            Some(l) => {
                                let _ = app.clipboard().write_text(l);
                            }
                            None => show_popup(app, None),
                        }
                    }
                    "quit" => {
                        stop_live(app, "");
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray_icon, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } = event {
                        toggle_popup(tray_icon.app_handle(), rect);
                    }
                })
                .build(app)?;

            if let Some(win) = popup_win(app.handle()) {
                platform::apply_popup_effects(&win, &platform::info());
                let handle = app.handle().clone();
                win.on_window_event(move |e| {
                    if std::env::var("ONAIR_DEBUG").is_ok() {
                        eprintln!("window event: {e:?}");
                    }
                    if let WindowEvent::Focused(false) = e {
                        if now_ms().saturating_sub(handle.state::<AppState>().last_resize.load(Ordering::Relaxed)) < 400 {
                            return;
                        }
                        if let Some(w) = popup_win(&handle) {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                                let st = handle.state::<AppState>();
                                st.last_blur_hide.store(now_ms(), Ordering::Relaxed);
                                st.core.popup_visible.store(false, Ordering::Relaxed);
                            }
                        }
                    }
                });
            }

            let c1 = core.clone();
            std::thread::Builder::new().name("apps".into()).spawn(move || apps_loop(c1))?;
            let c2 = core.clone();
            std::thread::Builder::new().name("media".into()).spawn(move || media_loop(c2, force_meta))?;
            tauri::async_runtime::spawn(net::run(core.clone()));
            tauri::async_runtime::spawn(change_loop(app.handle().clone()));

            let app_id = app.config().identifier.clone();
            #[cfg(windows)]
            {
                // Toasts of an app without an installer need a registered name and icon.
                let icon = dir.join("notify-icon.png");
                let _ = std::fs::create_dir_all(&dir);
                if std::fs::write(&icon, include_bytes!("../icons/128x128.png")).is_ok() {
                    if let Err(e) = notify::register(&app_id, &icon) {
                        log::warn!("notification registration: {e}");
                    }
                }
            }
            let h = app.handle().clone();
            std::thread::Builder::new().name("notify".into()).spawn(move || notify_loop(h, app_id))?;

            // First run (nothing configured yet): open the popup so the settings are found.
            if core.settings().server.is_empty() || std::env::var("ONAIR_SHOW").is_ok() {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(800));
                    show_popup(&h, None);
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building app")
        .run(|_app, event| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_resend_rules() {
        let m = |title: &str, pos: f64, playing: bool| json!({"type":"meta","title":title,"position":pos,"playing":playing});
        assert!(meta_needs_send(None, &m("a", 1.0, true)));
        let prev = (m("a", 10.0, true), Instant::now());
        assert!(!meta_needs_send(Some(&prev), &m("a", 10.5, true)));
        assert!(meta_needs_send(Some(&prev), &m("b", 10.5, true)));
        assert!(meta_needs_send(Some(&prev), &m("a", 60.0, true)), "seek");
        assert!(meta_needs_send(Some(&prev), &m("a", 10.0, false)), "pause");
    }
}
