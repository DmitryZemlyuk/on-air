//! "Now playing" from the Windows media controls (the same source as the volume flyout):
//! title, artist, cover and position for apps that publish them (Spotify, browsers...).

use crate::core::Track;

pub struct Info {
    /// Lowercase AppUserModelID ("spotify.exe", "chrome", "308046b0af4a39cb"...).
    pub aumid: String,
    pub track: Track,
    /// Cover bytes and MIME type, only fetched when asked for.
    pub cover: Option<(Vec<u8>, String)>,
}

/// Does a media session (by AppUserModelID) belong to this executable?
pub fn aumid_matches(aumid: &str, exe: &str) -> bool {
    let a = aumid.to_lowercase();
    let stem = exe.strip_suffix(".exe").unwrap_or(exe).to_lowercase();
    if stem.is_empty() {
        return false;
    }
    if a == exe || a == stem || a.contains(&format!("{stem}.exe")) {
        return true;
    }
    // Store apps: "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"
    if let Some(app) = a.rsplit('!').next() {
        if app == stem {
            return true;
        }
    }
    match stem.as_str() {
        "firefox" => a == "308046b0af4a39cb" || a.contains("firefox"),
        "msedge" => a.contains("msedge"),
        "chrome" => a == "chrome" || a.starts_with("chrome"),
        "vlc" => a.contains("videolan.vlc"),
        "music.ui" | "microsoft.media.player" => a.contains("zunemusic"),
        "yandexmusic" => a.contains("yandex") && a.contains("music"),
        _ => a.contains(&stem) && stem.len() >= 4,
    }
}

/// Call once on the thread that reads media info.
#[cfg(windows)]
pub fn init_thread() {
    // SAFETY: plain apartment initialisation; an "already initialised" error is fine.
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
}

#[cfg(not(windows))]
pub fn init_thread() {}

/// Reads every media session. `want_cover` lists AUMIDs whose cover should be loaded.
#[cfg(windows)]
pub fn read(want_cover: &dyn Fn(&str, &Track) -> bool) -> Vec<Info> {
    match read_inner(want_cover) {
        Ok(v) => v,
        Err(e) => {
            log::debug!("media sessions: {e}");
            Vec::new()
        }
    }
}

#[cfg(windows)]
fn read_inner(want_cover: &dyn Fn(&str, &Track) -> bool) -> windows::core::Result<Vec<Info>> {
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    let mgr = Manager::RequestAsync()?.join()?;
    let sessions = mgr.GetSessions()?;
    let mut out = Vec::new();
    for i in 0..sessions.Size()? {
        let s = sessions.GetAt(i)?;
        let aumid = s.SourceAppUserModelId()?.to_string().to_lowercase();
        let Ok(props) = s.TryGetMediaPropertiesAsync().and_then(|a| a.join()) else { continue };
        let title = props.Title().map(|h| h.to_string()).unwrap_or_default();
        let mut artist = props.Artist().map(|h| h.to_string()).unwrap_or_default();
        if artist.is_empty() {
            artist = props.AlbumArtist().map(|h| h.to_string()).unwrap_or_default();
        }
        let playing = s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).map(|st| st == Status::Playing).unwrap_or(false);
        let (mut position, mut duration) = (None, None);
        if let Ok(tl) = s.GetTimelineProperties() {
            let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
            let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
            let pos = tl.Position().map(|t| t.Duration).unwrap_or(0);
            if end > start {
                let mut p = (pos - start) as f64 / 1e7;
                // The position is a snapshot from LastUpdatedTime; move it forward.
                if playing {
                    if let Ok(upd) = tl.LastUpdatedTime() {
                        let now_ft = filetime_now();
                        let dt = (now_ft - upd.UniversalTime) as f64 / 1e7;
                        if (0.0..36_000.0).contains(&dt) {
                            p += dt;
                        }
                    }
                }
                let d = (end - start) as f64 / 1e7;
                position = Some(p.clamp(0.0, d));
                duration = Some(d);
            }
        }
        let track = Track { title, artist, position, duration, playing, cover_id: 0 };
        let cover = if want_cover(&aumid, &track) { props.Thumbnail().ok().and_then(|r| read_thumbnail(&r).ok()) } else { None };
        out.push(Info { aumid, track, cover });
    }
    Ok(out)
}

#[cfg(windows)]
fn read_thumbnail(r: &windows::Storage::Streams::IRandomAccessStreamReference) -> windows::core::Result<(Vec<u8>, String)> {
    use windows::Storage::Streams::DataReader;
    let stream = r.OpenReadAsync()?.join()?;
    let reader = DataReader::CreateDataReader(&stream)?;
    // Some players report size 0 for the stream: then read in chunks until it ends.
    let mut buf = Vec::new();
    loop {
        let n = reader.LoadAsync(64 * 1024)?.join()?;
        if n == 0 {
            break;
        }
        let mut chunk = vec![0u8; n as usize];
        reader.ReadBytes(&mut chunk)?;
        buf.extend_from_slice(&chunk);
        if buf.len() > 1_000_000 {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
    }
    // Players often leave the content type empty or vague: go by the bytes.
    let Some(mime) = sniff_image(&buf) else {
        return Err(windows::Win32::Foundation::E_FAIL.into());
    };
    Ok((buf, mime.to_string()))
}

/// Image type from its first bytes (the formats the server and browsers accept).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn sniff_image(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("image/png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else if b.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// Now as a Windows FILETIME (100 ns since 1601), the unit of DateTime.UniversalTime.
#[cfg(windows)]
fn filetime_now() -> i64 {
    let unix_100ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64 / 100)
        .unwrap_or(0);
    unix_100ns + 116_444_736_000_000_000
}

/// Development on other systems: the test tone has fake track info.
#[cfg(not(windows))]
pub fn read(_want_cover: &dyn Fn(&str, &Track) -> bool) -> Vec<Info> {
    if !crate::apps::fake_enabled() {
        return Vec::new();
    }
    let t = crate::core::now_ms() as f64 / 1000.0;
    let n = (t / 30.0) as u64;
    vec![Info {
        aumid: "test-tone".into(),
        track: Track {
            title: format!("Test tone #{}", n % 100),
            artist: "On Air".into(),
            position: Some(t % 30.0),
            duration: Some(30.0),
            playing: true,
            cover_id: 0,
        },
        cover: None,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_images() {
        assert_eq!(sniff_image(&[0x89, b'P', b'N', b'G', 13, 10]), Some("image/png"));
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"BM\0\0"), Some("image/bmp"));
        assert_eq!(sniff_image(b"<svg"), None);
    }

    #[test]
    fn matching() {
        assert!(aumid_matches("Spotify.exe", "spotify.exe"));
        assert!(aumid_matches("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify", "spotify.exe"));
        assert!(aumid_matches("Chrome", "chrome.exe"));
        assert!(aumid_matches("MSEdge", "msedge.exe"));
        assert!(aumid_matches("308046B0AF4A39CB", "firefox.exe"));
        assert!(!aumid_matches("Chrome", "spotify.exe"));
        assert!(!aumid_matches("Spotify.exe", "chrome.exe"));
        assert!(aumid_matches("test-tone", "test-tone"));
    }
}
