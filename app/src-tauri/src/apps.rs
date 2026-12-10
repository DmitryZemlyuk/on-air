//! Which apps are playing sound: audio sessions of every output device, grouped by
//! executable, with the current peak level.

use crate::core::AppEntry;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind, System};

/// One audio session.
#[derive(Clone, Copy, Debug)]
pub struct Session {
    pub pid: u32,
    /// Peak 0..1 (after the session volume).
    pub peak: f32,
    pub active: bool,
    /// Volume mixer level 0..1.
    pub volume: f32,
    pub muted: bool,
}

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
        if sessions.iter().any(|s| s.pid != 0 && self.exe_of(s.pid).is_none()) {
            self.refresh(true);
        } else {
            self.refresh(false);
        }
        let mut by_key: HashMap<String, AppEntry> = HashMap::new();
        let mut seen: HashMap<String, (f32, bool)> = HashMap::new(); // key -> (max volume, all muted)
        for s in sessions {
            let (pid, peak, active) = (s.pid, s.peak, s.active);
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
                volume: 1.0,
                muted: false,
            });
            let v = seen.entry(exe.clone()).or_insert((0.0, true));
            v.0 = v.0.max(s.volume);
            v.1 &= s.muted;
            if peak > e.level {
                e.level = peak;
            }
            e.active |= active;
        }
        for (k, (vol, muted)) in seen {
            if let Some(e) = by_key.get_mut(&k) {
                e.volume = vol;
                e.muted = muted;
            }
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

/// Audio sessions on every output device (COM must be initialised on this thread).
#[cfg(windows)]
pub fn sessions() -> Vec<Session> {
    sessions_inner().unwrap_or_default()
}

#[cfg(windows)]
fn sessions_inner() -> windows::core::Result<Vec<Session>> {
    use windows::core::Interface;
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{
        eRender, AudioSessionStateActive, AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
        ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    let mut out = Vec::new();
    // SAFETY: plain COM calls on interfaces we own.
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None::<&windows::core::IUnknown>, CLSCTX_ALL)?;
        let devices = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(dev) = devices.Item(i) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for j in 0..list.GetCount().unwrap_or(0) {
                let Ok(ctl) = list.GetSession(j) else { continue };
                let state = ctl.GetState().unwrap_or(AudioSessionStateExpired);
                if state == AudioSessionStateExpired {
                    continue;
                }
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let Ok(pid) = ctl2.GetProcessId() else { continue };
                let peak = ctl.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).unwrap_or(0.0);
                let (volume, muted) = match ctl.cast::<ISimpleAudioVolume>() {
                    Ok(v) => (v.GetMasterVolume().unwrap_or(1.0), v.GetMute().map(|b| b.as_bool()).unwrap_or(false)),
                    Err(_) => (1.0, false),
                };
                out.push(Session { pid, peak, active: state == AudioSessionStateActive, volume, muted });
            }
        }
    }
    Ok(out)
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
        volume: 1.0,
        muted: false,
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
        let e = |n: &str, level: f32, active: bool| AppEntry { key: n.into(), name: n.into(), pid: 1, level, active, volume: 1.0, muted: false };
        let mut v = vec![e("b", 0.0, false), e("a", 0.0, true), e("c", 0.5, true), e("d", 0.0, true)];
        sort_apps(&mut v);
        let names: Vec<_> = v.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "d", "b"]);
    }

    #[test]
    fn lister_skips_system_and_self() {
        let mut l = Lister::new();
        let me = std::process::id();
        let s = |pid| Session { pid, peak: 0.5, active: true, volume: 1.0, muted: false };
        let list = l.build(&[s(0), s(me)]);
        assert!(list.is_empty());
    }
}
