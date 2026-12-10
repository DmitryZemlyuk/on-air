//! Popup placement next to the tray icon (from Station Battery, unit-tested geometry).

use tauri::{AppHandle, Manager, PhysicalPosition, Rect, Runtime, WebviewWindow};

/// Where the popup is pinned, so later height changes can be applied idempotently.
/// All values describe the *visible* popup in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub x: i32,
    /// Bottom edge when `bottom` is true, otherwise the top edge.
    pub edge_y: i32,
    pub bottom: bool,
    /// Vertical bounds the popup must stay within (work area minus the gap).
    pub min_y: i32,
    pub max_y: i32,
    /// Offset of the visible area inside the OS window. On Windows 11 an undecorated
    /// window with a shadow keeps an invisible frame (about 8 px left/right/bottom).
    pub frame_dx: i32,
    pub frame_dy: i32,
}

impl Anchor {
    /// Top-left y of the visible popup for the given physical height.
    pub fn y_for(&self, height: i32) -> i32 {
        let y = if self.bottom { self.edge_y - height } else { self.edge_y };
        let hi = (self.max_y - height).max(self.min_y);
        y.clamp(self.min_y, hi)
    }

    /// Position to give the OS window so that the visible popup lands on the anchor.
    pub fn window_pos(&self, height: i32) -> (i32, i32) {
        (self.x - self.frame_dx, self.y_for(height) - self.frame_dy)
    }
}

/// Inputs for [`compute_anchor`], all in physical pixels. Rects are (x0, y0, x1, y1).
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub monitor: (i32, i32, i32, i32),
    /// The monitor minus taskbar / menu bar / Dock.
    pub work: (i32, i32, i32, i32),
    /// Popup width.
    pub w: i32,
    /// Distance kept from the bar and the screen edges.
    pub gap: i32,
    /// Where to go when there is no tray icon position: under the top bar (macOS)
    /// instead of above the bottom one.
    pub prefer_top: bool,
}

/// Decide where the popup goes. Pure geometry, unit-tested.
/// `icon` is (x, y, w, h) of the tray icon.
pub fn compute_anchor(icon: Option<(f64, f64, f64, f64)>, sc: Screen) -> Anchor {
    let (mx0, my0, mx1, my1) = sc.monitor;
    // A missing or nonsensical work area falls back to the whole monitor.
    let (wx0, wy0, wx1, wy1) = {
        let (a, b, c, d) = sc.work;
        if c - a >= sc.w && d - b >= 100 && a >= mx0 && b >= my0 && c <= mx1 && d <= my1 {
            sc.work
        } else {
            sc.monitor
        }
    };
    let (w, gap) = (sc.w, sc.gap);
    // Under a top bar the popup hangs closer (half the gap), as system popovers do.
    let min_y = wy0 + gap / 2;
    let max_y = wy1 - gap;
    let clamp_x = |x: i32| x.clamp(wx0 + gap, (wx1 - w - gap).max(wx0 + gap));
    let anchor = |x: i32, edge_y: i32, bottom: bool| Anchor { x: clamp_x(x), edge_y, bottom, min_y, max_y, frame_dx: 0, frame_dy: 0 };

    let Some((ix, iy, iw, ih)) = icon else {
        // Opened from the menu or by a second launch: the corner next to the tray.
        let x = wx1 - w - gap;
        return if sc.prefer_top { anchor(x, wy0 + gap / 2, false) } else { anchor(x, wy1 - gap, true) };
    };
    let cx = (ix + iw / 2.0) as i32;
    let cy = (iy + ih / 2.0) as i32;
    // Which bar holds the icon? Exact when the work area shows it (the icon lies inside
    // the strip the bar takes from the monitor)...
    #[derive(PartialEq)]
    enum Bar {
        Bottom,
        Top,
        Left,
        Right,
    }
    let bar = if cy >= wy1 && wy1 < my1 {
        Bar::Bottom
    } else if cy < wy0 && wy0 > my0 {
        Bar::Top
    } else if cx < wx0 && wx0 > mx0 {
        Bar::Left
    } else if cx >= wx1 && wx1 < mx1 {
        Bar::Right
    } else {
        // ...otherwise (auto-hidden bar) guess from the nearest monitor edge. A side bar
        // is only assumed when the icon hugs the side and is clearly away from the
        // top and bottom, since tray icons of a horizontal bar also sit near a corner.
        let d_v = (cy - my0).min(my1 - cy);
        let d_h = (cx - mx0).min(mx1 - cx);
        if d_h < d_v && d_v > 100 {
            if cx - mx0 < mx1 - cx {
                Bar::Left
            } else {
                Bar::Right
            }
        } else if cy - my0 < my1 - cy {
            Bar::Top
        } else {
            Bar::Bottom
        }
    };
    match bar {
        // Above a bottom taskbar (or above the icon when the taskbar auto-hides).
        Bar::Bottom => anchor(cx - w / 2, (wy1 - gap).min(iy as i32 - gap), true),
        // Under the menu bar.
        Bar::Top => anchor(cx - w / 2, (wy0 + gap / 2).max((iy + ih) as i32 + gap / 2), false),
        Bar::Left => anchor((wx0 + gap).max((ix + iw) as i32 + gap), (cy + 60).min(wy1 - gap), true),
        Bar::Right => anchor((wx1 - w - gap).min(ix as i32 - w - gap), (cy + 60).min(wy1 - gap), true),
    }
}

/// Popup width in logical pixels (matches the flyout width in ui/popup.css).
pub fn popup_width() -> f64 {
    360.0
}

/// Offset of the client area inside the window frame (see [`Anchor::frame_dx`]).
fn frame_offset<R: Runtime>(win: &WebviewWindow<R>, scale: f64) -> (i32, i32) {
    let (Ok(inner), Ok(outer)) = (win.inner_position(), win.outer_position()) else { return (0, 0) };
    let (dx, dy) = (inner.x - outer.x, inner.y - outer.y);
    let max = (40.0 * scale) as i32;
    // Anything else is a platform reporting nonsense for a hidden window.
    if (0..=max).contains(&dx) && (0..=max).contains(&dy) {
        (dx, dy)
    } else {
        (0, 0)
    }
}

/// Place the popup next to the tray icon, inside the monitor that holds it.
/// `height` is the popup's current logical height. Sizes are computed from known
/// values instead of asking the OS, which may report nonsense for a hidden window.
pub fn place_popup<R: Runtime>(win: &WebviewWindow<R>, tray_rect: Option<Rect>, height: f64) -> Option<Anchor> {
    let win_scale = win.scale_factor().unwrap_or(1.0);
    let icon = tray_rect.map(|r| {
        let p = r.position.to_physical::<f64>(win_scale);
        let s = r.size.to_physical::<f64>(win_scale);
        (p.x, p.y, s.width, s.height)
    });
    let monitor = icon
        .and_then(|(ix, iy, iw, ih)| {
            let (cx, cy) = (ix + iw / 2.0, iy + ih / 2.0);
            win.available_monitors().ok()?.into_iter().find(|m| {
                let p = m.position();
                let s = m.size();
                cx >= p.x as f64
                    && cx < (p.x + s.width as i32) as f64
                    && cy >= p.y as f64
                    && cy < (p.y + s.height as i32) as f64
            })
        })
        .or_else(|| win.primary_monitor().ok().flatten())?;
    let mp = monitor.position();
    let ms = monitor.size();
    let wa = monitor.work_area();
    // The popup takes the scale of the monitor it is shown on.
    let scale = monitor.scale_factor();
    let mac = cfg!(target_os = "macos");
    let screen = Screen {
        monitor: (mp.x, mp.y, mp.x + ms.width as i32, mp.y + ms.height as i32),
        work: (
            wa.position.x,
            wa.position.y,
            wa.position.x + wa.size.width as i32,
            wa.position.y + wa.size.height as i32,
        ),
        w: (popup_width() * scale).round() as i32,
        // Windows flyouts keep 12 px from the taskbar and the screen edge.
        gap: ((if mac { 8.0 } else { 12.0 }) * scale).round() as i32,
        prefer_top: mac,
    };
    let h = (height * scale).round() as i32;

    let mut anchor = compute_anchor(icon, screen);
    (anchor.frame_dx, anchor.frame_dy) = frame_offset(win, scale);
    let (x, y) = anchor.window_pos(h);
    let _ = win.set_position(PhysicalPosition::new(x, y));
    Some(anchor)
}

pub fn popup<R: Runtime>(app: &AppHandle<R>) -> Option<WebviewWindow<R>> {
    app.get_webview_window("popup")
}

#[cfg(test)]
mod tests {
    use super::*;

    // 1920×1080 with a 48 px taskbar at the bottom.
    const WIN: Screen = Screen { monitor: (0, 0, 1920, 1080), work: (0, 0, 1920, 1032), w: 320, gap: 12, prefer_top: false };
    // 1512×982 MacBook: 25 px menu bar, 70 px Dock.
    const MAC: Screen = Screen { monitor: (0, 0, 1512, 982), work: (0, 25, 1512, 912), w: 300, gap: 8, prefer_top: true };

    #[test]
    fn windows_flyout_sits_above_the_taskbar() {
        let a = compute_anchor(Some((1700.0, 1044.0, 24.0, 24.0)), WIN);
        assert!(a.bottom);
        // 12 px above the taskbar, never over it, whatever the height.
        assert_eq!(a.edge_y, 1032 - 12);
        assert_eq!(a.y_for(140) + 140, 1020);
        assert_eq!(a.y_for(500) + 500, 1020);
        // Centred on the icon.
        assert_eq!(a.x, 1712 - 160);
        // Applying it repeatedly gives the same place (no drift).
        assert_eq!(a.window_pos(300), a.window_pos(300));
    }

    #[test]
    fn windows_flyout_keeps_the_edge_margin_and_frame_offset() {
        // Icon near the right edge: the visible popup stops 12 px from the screen edge.
        let mut a = compute_anchor(Some((1890.0, 1044.0, 24.0, 24.0)), WIN);
        assert_eq!(a.x + 320, 1920 - 12);
        // The invisible frame of a shadowed window moves the OS window, not the popup.
        (a.frame_dx, a.frame_dy) = (8, 1);
        let (wx, wy) = a.window_pos(200);
        assert_eq!((wx + 8, wy + 1), (a.x, a.y_for(200)));
        assert_eq!(wx + 8 + 320, 1920 - 12);
    }

    #[test]
    fn auto_hidden_taskbar_uses_the_icon() {
        let sc = Screen { work: (0, 0, 1920, 1080), ..WIN };
        let a = compute_anchor(Some((1700.0, 1044.0, 24.0, 24.0)), sc);
        assert!(a.bottom);
        assert_eq!(a.edge_y, 1044 - 12);
    }

    #[test]
    fn vertical_taskbar_puts_the_flyout_beside_it() {
        // Taskbar on the right (Windows 10), tray at its bottom.
        let sc = Screen { work: (0, 0, 1858, 1080), ..WIN };
        let a = compute_anchor(Some((1880.0, 1000.0, 24.0, 24.0)), sc);
        assert_eq!(a.x + 320, 1858 - 12);
        assert!(a.y_for(300) + 300 <= 1080 - 12);
        // And on the left.
        let sc = Screen { work: (62, 0, 1920, 1080), ..WIN };
        let a = compute_anchor(Some((20.0, 1000.0, 24.0, 24.0)), sc);
        assert_eq!(a.x, 62 + 12);
        // Auto-hidden side taskbar, icon half-way up: still beside the icon.
        let sc = Screen { work: (0, 0, 1920, 1080), ..WIN };
        let a = compute_anchor(Some((1880.0, 500.0, 24.0, 24.0)), sc);
        assert_eq!(a.x + 320, 1880 - 12);
        // Auto-hidden bottom taskbar, icon in the very corner: still above it.
        let a = compute_anchor(Some((1890.0, 1044.0, 24.0, 24.0)), sc);
        assert!(a.bottom);
        assert_eq!((a.x + 320, a.edge_y), (1920 - 12, 1044 - 12));
    }

    #[test]
    fn mac_panel_hangs_under_the_menu_bar_despite_the_dock() {
        let a = compute_anchor(Some((1200.0, 2.0, 30.0, 22.0)), MAC);
        assert!(!a.bottom);
        assert_eq!(a.y_for(140), 29);
        assert_eq!(a.y_for(400), 29);
        assert_eq!(a.x, 1215 - 150);
        // Near the right edge it stays on screen.
        let a = compute_anchor(Some((1480.0, 2.0, 30.0, 22.0)), MAC);
        assert_eq!(a.x + 300, 1512 - 8);
    }

    #[test]
    fn without_an_icon_it_goes_to_the_tray_corner() {
        let a = compute_anchor(None, WIN);
        assert!(a.bottom);
        assert_eq!((a.x + 320, a.y_for(200) + 200), (1920 - 12, 1032 - 12));
        let a = compute_anchor(None, MAC);
        assert!(!a.bottom);
        assert_eq!((a.x + 300, a.y_for(200)), (1512 - 8, 29));
    }

    #[test]
    fn stays_on_screen_and_handles_bad_work_areas() {
        // Taller than the work area: clamped to the top margin.
        let a = compute_anchor(Some((1700.0, 1044.0, 24.0, 24.0)), WIN);
        assert_eq!(a.y_for(5000), 6);
        // Second monitor to the right, above the primary's origin.
        let sc = Screen { monitor: (1920, -200, 4480, 1240), work: (1920, -200, 4480, 1192), ..WIN };
        let a = compute_anchor(Some((4300.0, 1200.0, 24.0, 24.0)), sc);
        assert!(a.x >= 1920 + 12 && a.x + 320 <= 4480 - 12);
        assert_eq!(a.y_for(140) + 140, 1192 - 12);
        // A zero work area (some drivers / hidden windows) falls back to the monitor.
        let sc = Screen { work: (0, 0, 0, 0), ..WIN };
        let a = compute_anchor(Some((1700.0, 1044.0, 24.0, 24.0)), sc);
        assert_eq!(a.edge_y, 1044 - 12);
    }

}
