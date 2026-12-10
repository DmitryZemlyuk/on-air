//! Shared state between the audio, media, network threads and the UI.

use crate::settings::{self, Settings};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::{mpsc, Notify};

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// An app that is (or was recently) playing sound.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    /// Executable name, lowercase ("spotify.exe").
    pub key: String,
    /// Friendly name ("Spotify").
    pub name: String,
    /// Root process of the app (capture includes its child processes).
    pub pid: u32,
    /// Current output peak, 0..1.
    pub level: f32,
    /// Has an active audio session right now.
    pub active: bool,
    /// The app's volume in the Windows volume mixer, 0..1. Application loopback
    /// captures the sound after it, so the stream is boosted back by 1/volume.
    pub volume: f32,
    /// Muted in the volume mixer: listeners hear silence.
    pub muted: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub title: String,
    pub artist: String,
    /// Seconds.
    pub position: Option<f64>,
    pub duration: Option<f64>,
    pub playing: bool,
    /// Changes whenever the cover changes (0 = none).
    pub cover_id: u64,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Listener {
    pub id: String,
    pub name: String,
    pub since: u64,
}

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServerState {
    /// "unset" | "connecting" | "ok" | "auth" | "error"
    pub status: String,
    pub message: String,
    pub key: String,
    pub max: usize,
    pub listeners: Vec<Listener>,
    /// Round trip to the server, ms.
    pub rtt: Option<u32>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub apps: Vec<AppEntry>,
    /// Key of the app picked in the list.
    pub selected: String,
    pub live: bool,
    pub live_since: u64,
    /// Why the last broadcast stopped on its own: "closed" | "capture".
    pub stop_reason: String,
    /// Level of the audio being sent, 0..1.
    pub level: f32,
    pub server: ServerState,
    /// Now playing per app key (only apps that publish media info).
    pub tracks: Vec<(String, Track)>,
    /// Upload rate while live, kbit/s.
    pub kbps: u32,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    #[serde(flatten)]
    pub state: State,
    pub settings: Settings,
    pub has_token: bool,
    pub link: Option<String>,
    pub lang: String,
    pub version: String,
}

/// Messages for the network task.
#[derive(Debug)]
pub enum Ctrl {
    Json(serde_json::Value),
}

pub struct Core {
    pub settings: RwLock<Settings>,
    pub settings_path: PathBuf,
    pub token: RwLock<String>,
    pub st: Mutex<State>,
    /// Something in the snapshot changed.
    pub changed: Notify,
    /// Server address or token changed: reconnect.
    pub net_restart: Notify,
    pub ctrl_tx: mpsc::UnboundedSender<Ctrl>,
    pub ctrl_rx: Mutex<Option<mpsc::UnboundedReceiver<Ctrl>>>,
    /// Opus frames on their way to the server (bounded: dropped if the link stalls).
    pub audio_tx: mpsc::Sender<Vec<u8>>,
    pub audio_rx: Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
    /// The popup is on screen: poll levels often.
    pub popup_visible: AtomicBool,
    /// Last meta/cover messages, re-sent after a reconnect.
    pub last_meta: Mutex<Option<serde_json::Value>>,
    pub last_cover: Mutex<Option<serde_json::Value>>,
    pub version: String,
    /// Listener changes for the notification thread.
    pub notify_tx: std::sync::mpsc::Sender<crate::notify::Input>,
    pub notify_rx: Mutex<Option<std::sync::mpsc::Receiver<crate::notify::Input>>>,
}

pub type Shared = Arc<Core>;

impl Core {
    pub fn new(settings: Settings, settings_path: PathBuf, version: String) -> Shared {
        let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
        let (audio_tx, audio_rx) = mpsc::channel(64);
        let selected = settings.last_app.clone();
        let (notify_tx, notify_rx) = std::sync::mpsc::channel();
        Arc::new(Core {
            settings: RwLock::new(settings),
            settings_path,
            token: RwLock::new(settings::get_token()),
            st: Mutex::new(State { selected, server: ServerState { status: "unset".into(), max: 20, ..Default::default() }, ..Default::default() }),
            changed: Notify::new(),
            net_restart: Notify::new(),
            ctrl_tx,
            ctrl_rx: Mutex::new(Some(ctrl_rx)),
            audio_tx,
            audio_rx: Mutex::new(Some(audio_rx)),
            popup_visible: AtomicBool::new(false),
            last_meta: Mutex::new(None),
            last_cover: Mutex::new(None),
            version,
            notify_tx,
            notify_rx: Mutex::new(Some(notify_rx)),
        })
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn token(&self) -> String {
        self.token.read().unwrap().clone()
    }

    pub fn mark_changed(&self) {
        self.changed.notify_one();
    }

    pub fn send(&self, v: serde_json::Value) {
        let _ = self.ctrl_tx.send(Ctrl::Json(v));
    }

    pub fn popup_visible(&self) -> bool {
        self.popup_visible.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.settings();
        let state = self.st.lock().unwrap().clone();
        let link = settings::listener_link(&s.server, &state.server.key);
        Snapshot {
            has_token: !self.token().is_empty(),
            link,
            lang: s.resolved_lang().to_string(),
            version: self.version.clone(),
            settings: s,
            state,
        }
    }
}
