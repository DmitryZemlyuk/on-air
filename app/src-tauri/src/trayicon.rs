//! Tray icon: Fluent "live" glyph, white or black to suit the taskbar, red while on air.

use tauri::image::Image;

/// Fluent UI System Icons, live_20_filled (MIT). The filled weight stays legible at 16 px.
const LIVE_FILLED: &str = "M4.34 4.34A.75.75 0 0 1 5.4 5.4a6.5 6.5 0 0 0 0 9.2.75.75 0 0 1-1.06 1.06 8 8 0 0 1 0-11.32m10.26 0c.29-.29.76-.29 1.06 0a8 8 0 0 1 0 11.32.75.75 0 1 1-1.06-1.06 6.5 6.5 0 0 0 0-9.2.75.75 0 0 1 0-1.06M6.46 6.46a.75.75 0 0 1 1.06 1.06 3.5 3.5 0 0 0 0 4.95.75.75 0 0 1-1.06 1.07 5 5 0 0 1 0-7.08m6.01 0c.3-.29.77-.29 1.06 0a5 5 0 0 1 0 7.08.75.75 0 0 1-1.06-1.07 3.5 3.5 0 0 0 0-4.95.75.75 0 0 1 0-1.06M10 8.75a1.25 1.25 0 1 1 0 2.5 1.25 1.25 0 0 1 0-2.5";

/// Tray icon size in physical pixels for a display scale (16 px at 100%).
pub fn tray_px(scale: f64) -> u32 {
    ((16.0 * scale).round() as u32).clamp(16, 64)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Idle,
    Live,
}

pub fn render(look: Look, px: u32) -> Image<'static> {
    let (path, color) = match look {
        Look::Live => (LIVE_FILLED, "#FF4D4F"),
        Look::Idle => (LIVE_FILLED, if system_uses_light_theme() { "#1A1A1A" } else { "#FFFFFF" }),
    };
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20"><path fill="{color}" d="{path}"/></svg>"#);
    rasterize(&svg, px, px)
}

/// Rasterizes an SVG (anti-aliased) to straight-alpha RGBA at exactly `w`×`h` pixels.
fn rasterize(svg: &str, w: u32, h: u32) -> Image<'static> {
    use resvg::{tiny_skia, usvg};
    let empty = || Image::new_owned(vec![0u8; (w * h * 4) as usize], w, h);
    let Ok(tree) = usvg::Tree::from_str(svg, &usvg::Options::default()) else { return empty() };
    let Some(mut pixmap) = tiny_skia::Pixmap::new(w, h) else { return empty() };
    let size = tree.size();
    let t = tiny_skia::Transform::from_scale(w as f32 / size.width(), h as f32 / size.height());
    resvg::render(&tree, t, &mut pixmap.as_mut());
    let mut buf = Vec::with_capacity((w * h * 4) as usize);
    for p in pixmap.pixels() {
        let c = p.demultiply();
        buf.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Image::new_owned(buf, w, h)
}

#[cfg(windows)]
pub fn system_uses_light_theme() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v == 1)
        .unwrap_or(false)
}

#[cfg(not(windows))]
pub fn system_uses_light_theme() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_render() {
        for look in [Look::Idle, Look::Live] {
            for px in [16, 24, 32] {
                let img = render(look, px);
                assert_eq!((img.width(), img.height()), (px, px));
                let opaque = img.rgba().chunks(4).filter(|p| p[3] > 128).count();
                assert!(opaque > (px * px / 10) as usize, "{look:?} {px}: {opaque}");
            }
        }
        let live = render(Look::Live, 32);
        assert!(live.rgba().chunks(4).any(|p| p[3] > 200 && p[0] > 200 && p[1] < 120));
    }
}
