//! Which apps are playing sound: audio sessions of every output device, grouped by
//! executable, with the current peak level.

use crate::core::AppEntry;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

/// One audio session: (process id, peak 0..1, active).
pub type Session = (u32, f32, bool);

pub struct Lister {
    sys: System,
    last_refresh: Instant,
    own_pid: u32,
}

impl Lister {
    pub fn new() -> Self {
        let sys = System::new_with_specifics(RefreshKind::nothing().with_processes(proc_kind()));
        Lister { sys, last_refresh: Instant::now(), own_pid: std::process::id() }
    }

    fn refresh(&mut self, force: bool) {
        if force || self.last_refresh.elapsed() > Duration::from_secs(5) {
            self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, proc_kind());
            self.last_refresh = Instant::now();
        }
    }

    fn exe_of(&self, pid: u32) -> Option<String> {
        self.sys.process(Pid::from_u32(pid)).map(|p| p.name().to_string_lossy().to_lowercase())
    }

    fn parent_of(&self, pid: u32) -> Option<u32> {
        self.sys.process(Pid::from_u32(pid)).and_then(|p| p.parent()).map(|p| p.as_u32())
    }

    /// The topmost ancestor with the same executable name (Chrome's audio runs in a
    /// child process; capturing the root's tree catches all of it).
    fn root_of(&self, pid: u32, exe: &str) -> u32 {
        let mut cur = pid;
        for _ in 0..16 {
            match self.parent_of(cur) {
                Some(p) if p != cur && self.exe_of(p).as_deref() == Some(exe) => cur = p,
                _ => break,
            }
        }
        cur
    }

    /// Turns raw sessions into the app list.
    pub fn build(&mut self, sessions: &[Session]) -> Vec<AppEntry> {
        if sessions.iter().any(|(pid, ..)| *pid != 0 && self.exe_of(*pid).is_none()) {
            self.refresh(true);
        } else {
            self.refresh(false);
        }
        let mut by_key: HashMap<String, AppEntry> = HashMap::new();
        for &(pid, peak, active) in sessions {
            if pid == 0 || pid == self.own_pid {
                continue; // system sounds, ourselves
            }
            let Some(exe) = self.exe_of(pid) else { continue };
            let root = self.root_of(pid, &exe);
            // Our own webview's processes.
            if self.parent_of(root) == Some(self.own_pid) {
                continue;
            }
            let e = by_key.entry(exe.clone()).or_insert_with(|| AppEntry {
                name: friendly_name(&exe),
                key: exe.clone(),
                pid: root,
                level: 0.0,
                active: false,
            });
            if peak > e.level {
                e.level = peak;
            }
            e.active |= active;
        }
        let mut list: Vec<AppEntry> = by_key.into_values().collect();
        sort_apps(&mut list);
        list
    }

    /// Current root process of an app, if it is running.
    pub fn find_pid(&mut self, key: &str) -> Option<u32> {
        self.refresh(true);
        let pid = self
            .sys
            .processes()
            .iter()
            .find(|(_, p)| p.name().to_string_lossy().to_lowercase() == key)
            .map(|(pid, _)| pid.as_u32())?;
        Some(self.root_of(pid, key))
    }
}

fn proc_kind() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
}

/// Sounding apps first, then those with an open session, by name.
pub fn sort_apps(list: &mut [AppEntry]) {
    list.sort_by(|a, b| {
        let ra = (a.level > 0.001) as u8 * 2 + a.active as u8;
        let rb = (b.level > 0.001) as u8 * 2 + b.active as u8;
        rb.cmp(&ra).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn friendly_name(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let known = match stem {
        "spotify" => "Spotify",
        "chrome" => "Google Chrome",
        "msedge" => "Microsoft Edge",
        "firefox" => "Firefox",
        "opera" => "Opera",
        "brave" => "Brave",
        "vivaldi" => "Vivaldi",
        "browser" => "Yandex Browser",
        "yandexmusic" | "yandex music" => "Яндекс Музыка",
        "discord" => "Discord",
        "telegram" => "Telegram",
        "vlc" => "VLC",
        "foobar2000" => "foobar2000",
        "aimp" => "AIMP",
        "winamp" => "Winamp",
        "musicbee" => "MusicBee",
        "itunes" => "iTunes",
        "applemusic" => "Apple Music",
        "music.ui" => "Media Player",
        "microsoft.media.player" => "Media Player",
        "wmplayer" => "Windows Media Player",
        "mpc-hc64" | "mpc-hc" => "MPC-HC",
        "mpc-be64" | "mpc-be" => "MPC-BE",
        "potplayermini64" | "potplayermini" => "PotPlayer",
        "mpv" => "mpv",
        "steam" | "steamwebhelper" => "Steam",
        "obs64" => "OBS Studio",
        "zoom" => "Zoom",
        "ms-teams" | "teams" => "Microsoft Teams",
        "deezer" => "Deezer",
        "tidal" => "TIDAL",
        "soundcloud" => "SoundCloud",
        "youtube music desktop app" => "YouTube Music",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => exe.to_string(),
    }
}

/// Audio sessions on every output device.
#[cfg(windows)]
pub fn sessions() -> Vec<Session> {
    use wasapi::{DeviceEnumerator, Direction, SessionState};
    let mut out = Vec::new();
    let Ok(en) = DeviceEnumerator::new() else { return out };
    let Ok(devices) = en.get_device_collection(Direction::Render) else { return out };
    for dev in &devices {
        let Ok(dev) = dev else { continue };
        let Ok(mgr) = dev.get_iaudiosessionmanager() else { continue };
        let Ok(list) = mgr.get_audiosessionenumerator() else { continue };
        for c in &list {
            let Ok(c) = c else { continue };
            let state = c.get_state().unwrap_or(SessionState::Expired);
            if state == SessionState::Expired {
                continue;
            }
            let Ok(pid) = c.get_process_id() else { continue };
            let peak = c.get_audiometerinformation().and_then(|m| m.get_peak_value()).unwrap_or(0.0);
            out.push((pid, peak, state == SessionState::Active));
        }
    }
    out
}

/// Development on other systems: with ONAIR_FAKE=1 a test tone "app" is listed.
#[cfg(not(windows))]
pub fn sessions() -> Vec<Session> {
    Vec::new()
}

pub fn fake_enabled() -> bool {
    std::env::var("ONAIR_FAKE").is_ok_and(|v| v == "1")
}

pub fn fake_entry(t: f64) -> AppEntry {
    AppEntry {
        key: "test-tone".into(),
        name: "Test tone".into(),
        pid: u32::MAX,
        level: (0.3 + 0.2 * (t * 3.0).sin()) as f32,
        active: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(friendly_name("spotify.exe"), "Spotify");
        assert_eq!(friendly_name("chrome.exe"), "Google Chrome");
        assert_eq!(friendly_name("someplayer.exe"), "Someplayer");
    }

    #[test]
    fn sorting() {
        let e = |n: &str, level: f32, active: bool| AppEntry { key: n.into(), name: n.into(), pid: 1, level, active };
        let mut v = vec![e("b", 0.0, false), e("a", 0.0, true), e("c", 0.5, true), e("d", 0.0, true)];
        sort_apps(&mut v);
        let names: Vec<_> = v.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "d", "b"]);
    }

    #[test]
    fn lister_skips_system_and_self() {
        let mut l = Lister::new();
        let me = std::process::id();
        let list = l.build(&[(0, 0.5, true), (me, 0.5, true)]);
        assert!(list.is_empty());
    }
}
