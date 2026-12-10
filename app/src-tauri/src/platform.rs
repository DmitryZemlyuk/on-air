//! Platform look: system accent colour, backdrop materials.

use serde::Serialize;
use tauri::window::{Effect, EffectState, EffectsBuilder};
use tauri::{Runtime, WebviewWindow};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    /// "windows" | "macos" | "linux"
    pub os: String,
    /// The window has a system material behind it (Acrylic / Mica / vibrancy):
    /// the page must keep its background transparent.
    pub backdrop: bool,
    /// Windows accent shades (`#rrggbb`): Fluent uses "Dark 1" on light theme and
    /// "Light 2" on dark theme. Empty elsewhere (macOS uses the CSS system colour).
    pub accent_on_light: String,
    pub accent_on_dark: String,
}

pub fn info() -> PlatformInfo {
    let os = std::env::consts::OS.to_string();
    #[cfg(windows)]
    {
        let (accent_on_light, accent_on_dark) = windows_accent();
        return PlatformInfo { os, backdrop: windows_has_backdrop(), accent_on_light, accent_on_dark };
    }
    #[cfg(target_os = "macos")]
    {
        return PlatformInfo { os, backdrop: true, accent_on_light: String::new(), accent_on_dark: String::new() };
    }
    #[allow(unreachable_code)]
    PlatformInfo { os, backdrop: false, accent_on_light: String::new(), accent_on_dark: String::new() }
}

/// Windows 11 22H2+ (build 22621) has the system backdrop types (Mica, transient
/// Acrylic). Older builds get an opaque fallback instead of the laggy legacy acrylic.
#[cfg(windows)]
pub fn windows_has_backdrop() -> bool {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
        .and_then(|k| k.get_value::<String, _>("CurrentBuildNumber"))
        .ok()
        .and_then(|b| b.parse::<u32>().ok())
        .is_some_and(|b| b >= 22621)
}

/// Reads the accent palette Windows generates from the user's accent colour.
/// `AccentPalette` is 8 RGBA entries: Light3, Light2, Light1, Base, Dark1, Dark2, Dark3, …
#[cfg(windows)]
fn windows_accent() -> (String, String) {
    use winreg::enums::HKEY_CURRENT_USER;
    let fallback = ("#005FB8".to_string(), "#60CDFF".to_string());
    let Ok(key) = winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent")
    else {
        return fallback;
    };
    let Ok(raw) = key.get_raw_value("AccentPalette") else { return fallback };
    palette_shades(&raw.bytes).unwrap_or(fallback)
}

/// (Dark 1, Light 2) from the raw palette bytes.
#[cfg(any(windows, test))]
pub fn palette_shades(bytes: &[u8]) -> Option<(String, String)> {
    if bytes.len() < 32 {
        return None;
    }
    let hex = |i: usize| format!("#{:02X}{:02X}{:02X}", bytes[i * 4], bytes[i * 4 + 1], bytes[i * 4 + 2]);
    Some((hex(4), hex(1)))
}

/// Windows animates ordinary top-level windows when they are shown and hidden (a short
/// zoom and fade). System flyouts, just appear: switch the transitions off so the popup does the same.
#[cfg(windows)]
pub fn disable_window_transitions<R: Runtime>(win: &WebviewWindow<R>) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: *mut core::ffi::c_void, attr: u32, value: *const core::ffi::c_void, size: u32) -> i32;
    }
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    if let Ok(hwnd) = win.hwnd() {
        let on: i32 = 1;
        // SAFETY: a valid window handle and a 4-byte BOOL, as the attribute expects.
        let hr = unsafe {
            DwmSetWindowAttribute(hwnd.0 as *mut core::ffi::c_void, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const i32 as *const _, 4)
        };
        if hr != 0 {
            log::warn!("DwmSetWindowAttribute(TRANSITIONS_FORCEDISABLED) = {hr:#x}");
        }
    }
}

#[cfg(not(windows))]
pub fn disable_window_transitions<R: Runtime>(_win: &WebviewWindow<R>) {}

/// Material behind the tray popup.
pub fn apply_popup_effects<R: Runtime>(win: &WebviewWindow<R>, info: &PlatformInfo) {
    disable_window_transitions(win);
    if !info.backdrop {
        return;
    }
    if cfg!(target_os = "macos") {
        let _ = win.set_effects(
            EffectsBuilder::new().effect(Effect::Popover).state(EffectState::Active).radius(12.0).build(),
        );
        let _ = win.set_shadow(true);
    } else if cfg!(windows) {
        // Transient Acrylic is what the system flyouts (volume, battery) use.
        let _ = win.set_effects(EffectsBuilder::new().effect(Effect::Acrylic).build());
        // Undecorated + shadow gives the rounded corners and shadow of Windows 11.
        let _ = win.set_shadow(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_palette() {
        let mut b = vec![0u8; 32];
        // Light2 at index 1, Dark1 at index 4
        b[4..8].copy_from_slice(&[0x99, 0xEB, 0xFF, 0]);
        b[16..20].copy_from_slice(&[0x00, 0x5A, 0x9E, 0]);
        assert_eq!(palette_shades(&b), Some(("#005A9E".into(), "#99EBFF".into())));
        assert_eq!(palette_shades(&b[..10]), None);
    }
}
