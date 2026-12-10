//! Settings (JSON in the app config dir) and the server token (system credential store).

use serde::{Deserialize, Serialize};
use std::path::Path;

pub const PAGE_URL: &str = "https://dmitryzemlyuk.github.io/on-air/";
const KEYRING_SERVICE: &str = "io.github.dmitryzemlyuk.onair";
const KEYRING_USER: &str = "server-token";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Server address as given to the user, e.g. https://on-air.name.workers.dev
    pub server: String,
    /// Shown to listeners ("Dmitry is streaming from Spotify").
    pub host_name: String,
    /// Send track title, artist and cover.
    pub show_track: bool,
    /// "auto" | "uk" | "ru" | "en"
    pub lang: String,
    pub autostart: bool,
    /// Windows notification when someone starts or stops listening.
    pub notify_listeners: bool,
    /// Executable name (lowercase) of the last app streamed, preselected next time.
    pub last_app: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            server: String::new(),
            host_name: "Tommy Sparrow".into(),
            show_track: true,
            lang: "auto".into(),
            autostart: false,
            notify_listeners: true,
            last_app: String::new(),
        }
    }
}

impl Settings {
    pub fn sanitize(&mut self) {
        let mut s = self.server.trim().trim_end_matches('/').to_string();
        if !s.is_empty() && !s.contains("://") {
            s = format!("https://{s}");
        }
        self.server = s;
        self.host_name = self.host_name.trim().chars().take(40).collect();
        if !matches!(self.lang.as_str(), "auto" | "uk" | "ru" | "en") {
            self.lang = "auto".into();
        }
        self.last_app = self.last_app.trim().to_lowercase();
    }

    pub fn resolved_lang(&self) -> &'static str {
        match self.lang.as_str() {
            "uk" => "uk",
            "ru" => "ru",
            "en" => "en",
            _ => system_lang(),
        }
    }
}

pub fn system_lang() -> &'static str {
    let loc = sys_locale::get_locale().unwrap_or_default().to_lowercase();
    if loc.starts_with("uk") {
        "uk"
    } else if loc.starts_with("ru") || loc.starts_with("be") {
        "ru"
    } else {
        "en"
    }
}

pub fn load(path: &Path) -> Settings {
    let mut s: Settings = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    s.sanitize();
    s
}

pub fn save(path: &Path, s: &Settings) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// The server token. `ONAIR_TOKEN` overrides it (development and tests).
pub fn get_token() -> String {
    if let Ok(t) = std::env::var("ONAIR_TOKEN") {
        return t;
    }
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .and_then(|e| e.get_password())
        .unwrap_or_default()
}

pub fn set_token(token: &str) -> Result<(), String> {
    let e = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())?;
    if token.is_empty() {
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    } else {
        e.set_password(token).map_err(|e| e.to_string())
    }
}

/// wss://host/ingest for an https server address (ws:// for http).
pub fn ingest_url(server: &str) -> Option<String> {
    let mut u = url::Url::parse(server).ok()?;
    let scheme = match u.scheme() {
        "https" => "wss",
        "http" => "ws",
        _ => return None,
    };
    u.set_scheme(scheme).ok()?;
    u.set_path("/ingest");
    u.set_query(None);
    u.set_fragment(None);
    Some(u.to_string())
}

/// Listener link: the page, with the server host and the key in the fragment (never
/// sent to GitHub Pages).
pub fn listener_link(server: &str, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let u = url::Url::parse(server).ok()?;
    let mut host = u.host_str()?.to_string();
    if let Some(p) = u.port() {
        host = format!("{host}:{p}");
    }
    Some(format!("{PAGE_URL}#s={host}&k={key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_server() {
        let mut s = Settings { server: " on-air.me.workers.dev/ ".into(), lang: "xx".into(), ..Default::default() };
        s.sanitize();
        assert_eq!(s.server, "https://on-air.me.workers.dev");
        assert_eq!(s.lang, "auto");
    }

    #[test]
    fn builds_urls() {
        assert_eq!(ingest_url("https://a.workers.dev").as_deref(), Some("wss://a.workers.dev/ingest"));
        assert_eq!(ingest_url("http://127.0.0.1:8080").as_deref(), Some("ws://127.0.0.1:8080/ingest"));
        assert_eq!(ingest_url("ftp://x"), None);
        assert_eq!(
            listener_link("https://a.workers.dev", "Abc_-123").as_deref(),
            Some("https://dmitryzemlyuk.github.io/on-air/#s=a.workers.dev&k=Abc_-123")
        );
        assert_eq!(
            listener_link("http://127.0.0.1:8080", "k").as_deref(),
            Some("https://dmitryzemlyuk.github.io/on-air/#s=127.0.0.1:8080&k=k")
        );
        assert_eq!(listener_link("https://a.workers.dev", ""), None);
    }
}
