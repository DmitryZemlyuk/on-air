//! Windows notifications when someone starts or stops listening.
//!
//! Listener ids change on every reconnect, so changes are tracked by name. A leave is
//! held back for a few seconds: if the same name comes back meanwhile (a page reload,
//! a network blip) nothing is shown at all.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long a leave waits for the same name to come back.
pub const LEAVE_GRACE: Duration = Duration::from_secs(8);
/// How long a kick silences that name's next leave.
const KICK_MEMORY: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum Input {
    /// Current listener names. `baseline`: first list after (re)connecting to the
    /// server – these people were already there, nothing to announce.
    Listeners { names: Vec<String>, baseline: bool },
    /// The host disconnected this listener: no "stopped listening" for them.
    Kicked(String),
    /// The server link is down: forget everything (the next list is a baseline).
    Reset,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Note {
    Joined { name: String, total: usize },
    Left { name: String, total: usize },
}

#[derive(Default)]
pub struct Tracker {
    /// name -> how many listeners have it
    present: HashMap<String, usize>,
    /// Leaves waiting out the grace period.
    pending: Vec<(String, Instant)>,
    /// Names the host kicked (their next leave is silent). Expire, in case the
    /// listener was already gone and no leave follows.
    kicked: Vec<(String, Instant)>,
}

fn counts(names: &[String]) -> HashMap<String, usize> {
    let mut m = HashMap::new();
    for n in names {
        *m.entry(n.clone()).or_insert(0) += 1;
    }
    m
}

impl Tracker {
    pub fn total(&self) -> usize {
        self.present.values().sum()
    }

    pub fn input(&mut self, input: Input, now: Instant) -> Vec<Note> {
        match input {
            Input::Reset => {
                *self = Tracker::default();
                Vec::new()
            }
            Input::Kicked(name) => {
                self.kicked.push((name, now));
                Vec::new()
            }
            Input::Listeners { names, baseline } => {
                let new = counts(&names);
                let mut notes = Vec::new();
                if baseline {
                    self.present = new;
                    self.pending.clear();
                    return notes;
                }
                let total = names.len();
                // Joins: names that gained listeners.
                let mut joined: Vec<(&String, usize)> = new
                    .iter()
                    .filter_map(|(n, &c)| {
                        let before = self.present.get(n).copied().unwrap_or(0);
                        (c > before).then(|| (n, c - before))
                    })
                    .collect();
                joined.sort();
                for (name, k) in joined {
                    for _ in 0..k {
                        // Back within the grace period: a reconnect, not news.
                        if let Some(i) = self.pending.iter().position(|(p, _)| p == name) {
                            self.pending.remove(i);
                        } else {
                            notes.push(Note::Joined { name: name.clone(), total });
                        }
                    }
                }
                // Leaves: names that lost listeners.
                let mut left: Vec<(String, usize)> = self
                    .present
                    .iter()
                    .filter_map(|(n, &before)| {
                        let c = new.get(n).copied().unwrap_or(0);
                        (before > c).then(|| (n.clone(), before - c))
                    })
                    .collect();
                left.sort();
                for (name, k) in left {
                    for _ in 0..k {
                        if let Some(i) = self.kicked.iter().position(|(p, _)| *p == name) {
                            self.kicked.remove(i);
                        } else {
                            self.pending.push((name.clone(), now));
                        }
                    }
                }
                self.present = new;
                notes
            }
        }
    }

    /// Leaves whose grace period is over.
    pub fn tick(&mut self, now: Instant) -> Vec<Note> {
        self.kicked.retain(|(_, at)| now.duration_since(*at) < KICK_MEMORY);
        let total = self.total();
        let mut notes = Vec::new();
        self.pending.retain(|(name, at)| {
            if now.duration_since(*at) >= LEAVE_GRACE {
                notes.push(Note::Left { name: name.clone(), total });
                false
            } else {
                true
            }
        });
        notes
    }
}

/// Registers the app for toasts (needed by apps without an installer): a display name
/// and icon under HKCU\Software\Classes\AppUserModelId\<id>.
#[cfg(windows)]
pub fn register(app_id: &str, icon_png: &std::path::Path) -> Result<(), String> {
    use winreg::enums::HKEY_CURRENT_USER;
    let (key, _) = winreg::RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(format!("Software\\Classes\\AppUserModelId\\{app_id}"))
        .map_err(|e| e.to_string())?;
    key.set_value("DisplayName", &"On Air").map_err(|e| e.to_string())?;
    key.set_value("IconBackgroundColor", &"0").map_err(|e| e.to_string())?;
    key.set_value("IconUri", &icon_png.to_string_lossy().to_string()).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(windows)]
pub fn show(app_id: &str, title: &str, text: &str, sound: bool, on_click: impl Fn() + Send + 'static) {
    use tauri_winrt_notification::{Duration as D, Sound, Toast};
    let r = Toast::new(app_id)
        .title(title)
        .text1(text)
        .duration(D::Short)
        .sound(if sound { Some(Sound::Default) } else { None })
        .on_activated(move |_| {
            on_click();
            Ok(())
        })
        .show();
    if let Err(e) = r {
        log::warn!("notification: {e}");
    }
}

#[cfg(not(windows))]
pub fn show(_app_id: &str, title: &str, text: &str, _sound: bool, _on_click: impl Fn() + Send + 'static) {
    log::info!("notification: {title} – {text}");
    if std::env::var("ONAIR_DEBUG").is_ok() {
        eprintln!("notification: {title} – {text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    fn list(v: &[&str]) -> Input {
        Input::Listeners { names: names(v), baseline: false }
    }

    #[test]
    fn baseline_is_silent_then_joins_are_announced() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        assert!(t.input(Input::Listeners { names: names(&["A", "B"]), baseline: true }, t0).is_empty());
        let n = t.input(list(&["A", "B", "C"]), t0);
        assert_eq!(n, vec![Note::Joined { name: "C".into(), total: 3 }]);
    }

    #[test]
    fn leave_waits_and_reconnect_is_silent() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.input(list(&["A"]), t0);
        assert!(t.input(list(&[]), t0).is_empty());
        assert!(t.tick(t0 + Duration::from_secs(3)).is_empty());
        // Back within the grace period: no join, no leave.
        assert!(t.input(list(&["A"]), t0 + Duration::from_secs(4)).is_empty());
        assert!(t.tick(t0 + Duration::from_secs(20)).is_empty());
        // Gone for good.
        t.input(list(&[]), t0 + Duration::from_secs(30));
        assert!(t.tick(t0 + Duration::from_secs(35)).is_empty());
        assert_eq!(t.tick(t0 + Duration::from_secs(38)), vec![Note::Left { name: "A".into(), total: 0 }]);
    }

    #[test]
    fn same_names_are_counted() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.input(list(&["A"]), t0);
        assert_eq!(t.input(list(&["A", "A"]), t0), vec![Note::Joined { name: "A".into(), total: 2 }]);
        t.input(list(&["A"]), t0);
        assert_eq!(t.tick(t0 + LEAVE_GRACE).len(), 1);
    }

    #[test]
    fn kicked_listener_leaves_silently() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.input(list(&["A", "B"]), t0);
        t.input(Input::Kicked("A".into()), t0);
        t.input(list(&["B"]), t0);
        assert!(t.tick(t0 + LEAVE_GRACE * 2).is_empty());
    }

    #[test]
    fn stale_kick_expires() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.input(list(&["A"]), t0);
        // Kicked someone who had already left: nothing to silence.
        t.input(Input::Kicked("B".into()), t0);
        t.tick(t0 + KICK_MEMORY);
        let t1 = t0 + KICK_MEMORY + Duration::from_secs(1);
        t.input(list(&["A", "B"]), t1);
        t.input(list(&["A"]), t1);
        assert_eq!(t.tick(t1 + LEAVE_GRACE), vec![Note::Left { name: "B".into(), total: 1 }]);
    }

    #[test]
    fn reset_forgets() {
        let t0 = Instant::now();
        let mut t = Tracker::default();
        t.input(list(&["A"]), t0);
        t.input(list(&[]), t0);
        t.input(Input::Reset, t0);
        assert!(t.tick(t0 + LEAVE_GRACE * 2).is_empty());
        assert!(t.input(Input::Listeners { names: names(&["A"]), baseline: true }, t0).is_empty());
    }
}
