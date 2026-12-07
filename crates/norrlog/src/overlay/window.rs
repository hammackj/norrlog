//! The overlay's platform windows: opening and placing them, layer-shell
//! where there is one, and click-through on X11, Windows and macOS.

use super::*;

/// Open an overlay window. On Wayland it is a layer-shell surface on the
/// overlay layer, placed by margins from the top left of the output; failing
/// that, or under X11, an undecorated popup.
pub fn open(
    kind: Kind,
    api: Option<crate::api::Api>,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<OverlayView>)> {
    let mut saved = Saved::load(kind);
    let displays: Vec<(DisplayId, Bounds<Pixels>)> =
        cx.displays().iter().map(|d| (d.id(), d.bounds())).collect();
    let (display, g) = place(
        saved.bounds,
        &displays,
        cx.primary_display().map(|d| d.id()),
    );
    if g != saved.bounds {
        eprintln!(
            "[norrlog] overlay: saved position {},{} is on no display; moving to {},{}",
            saved.bounds.x, saved.bounds.y, g.x, g.y
        );
        saved.bounds = g;
        let _ = saved.save(kind);
    }
    // A layer surface is placed on its output, by margins from that
    // output's corner; a popup by the desktop's coordinates.
    let origin = displays
        .iter()
        .find(|d| Some(d.0) == display)
        .map(|d| d.1.origin)
        .unwrap_or_default();
    let margin = (f32::from(origin.x), f32::from(origin.y));
    eprintln!(
        "[norrlog] overlay at {},{} {}x{}, on display {:?} at {},{} (displays: {})",
        g.x,
        g.y,
        g.width,
        g.height,
        display,
        margin.0,
        margin.1,
        displays
            .iter()
            .map(|(id, b)| format!(
                "{id:?} {},{} {}x{}",
                f32::from(b.origin.x),
                f32::from(b.origin.y),
                f32::from(b.size.width),
                f32::from(b.size.height)
            ))
            .collect::<Vec<_>>()
            .join("; ")
    );
    let click = saved.click_through;
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() && cfg!(target_os = "linux");
    let mut attempts = Vec::new();
    if wayland {
        attempts.push(true);
    }
    attempts.push(false);
    for layer in attempts {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(g.x), px(g.y)),
                size(px(g.width), px(g.height)),
            ))),
            titlebar: None,
            focus: false,
            show: true,
            kind: window_kind(
                kind,
                layer,
                Geometry {
                    x: g.x - margin.0,
                    y: g.y - margin.1,
                    ..g
                },
            ),
            display_id: display,
            is_movable: false,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some("norrlog-overlay".into()),
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        };
        let saved = saved.clone();
        let api = api.clone();
        let mut view = None;
        let opened = cx.open_window(opts, |window, cx| {
            set_click_through(window, click);
            let v = cx.new(|cx| {
                let mut o = OverlayView::new(saved, cx);
                o.api = api;
                o
            });
            view = Some(v.clone());
            v
        });
        match (opened, view) {
            (Ok(h), Some(v)) => return Some((h.into(), v)),
            (Err(e), _) => eprintln!(
                "[norrlog] overlay window ({}): {e}",
                if layer { "layer shell" } else { "popup" }
            ),
            _ => {}
        }
    }
    None
}

/// Where an overlay goes: where it was saved if a useful part of it is on
/// some display, or else just inside the fallback display
/// (`visibleOverlayBounds`). Monitors can be arranged with gaps, and a
/// window placed in one is created and never seen.
pub(super) fn place(
    g: Geometry,
    displays: &[(DisplayId, Bounds<Pixels>)],
    fallback: Option<DisplayId>,
) -> (Option<DisplayId>, Geometry) {
    const MIN_VISIBLE: f32 = 40.;
    let overlap = |d: &Bounds<Pixels>| {
        let (dx, dy, dw, dh) = (
            f32::from(d.origin.x),
            f32::from(d.origin.y),
            f32::from(d.size.width),
            f32::from(d.size.height),
        );
        let w = (g.x + g.width).min(dx + dw) - g.x.max(dx);
        let h = (g.y + g.height).min(dy + dh) - g.y.max(dy);
        (w >= MIN_VISIBLE && h >= MIN_VISIBLE).then_some(w * h)
    };
    // The display holding most of it.
    if let Some((id, _)) = displays
        .iter()
        .filter_map(|(id, b)| Some((*id, overlap(b)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
    {
        return (Some(id), g);
    }
    let Some((id, d)) = displays
        .iter()
        .find(|d| Some(d.0) == fallback)
        .or(displays.first())
    else {
        // Nothing to check against; trust it.
        return (None, g);
    };
    let (dx, dy, dw, dh) = (
        f32::from(d.origin.x),
        f32::from(d.origin.y),
        f32::from(d.size.width),
        f32::from(d.size.height),
    );
    (
        Some(*id),
        Geometry {
            x: dx + 40.,
            y: dy + 40.,
            width: g.width.min(dw),
            height: g.height.min(dh),
        },
    )
}

#[cfg(target_os = "linux")]
pub(super) fn window_kind(kind: Kind, layer: bool, g: Geometry) -> WindowKind {
    if !layer {
        return WindowKind::PopUp;
    }
    use gpui::layer_shell::*;
    WindowKind::LayerShell(LayerShellOptions {
        namespace: match kind {
            Kind::Main => "norrlog-overlay".into(),
            Kind::Charm => "norrlog-charm".into(),
        },
        layer: Layer::Overlay,
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: Some((px(g.y), px(0.), px(0.), px(g.x))),
        keyboard_interactivity: KeyboardInteractivity::None,
        ..Default::default()
    })
}

#[cfg(not(target_os = "linux"))]
pub(super) fn window_kind(_kind: Kind, _layer: bool, _g: Geometry) -> WindowKind {
    WindowKind::PopUp
}

/// Let clicks through to the game, or take them.
///
/// Wayland has an input region for this. GPUI's is implemented only there,
/// so under X11 the window's input shape is emptied directly, which is what
/// Electron's `setIgnoreMouseEvents` does underneath. Windows and macOS have
/// a window flag each, set directly for the same reason.
pub fn set_click_through(window: &mut Window, on: bool) {
    #[cfg(target_os = "linux")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Wayland(_)) => {
                window.set_input_region(if on { Some(&[]) } else { None })
            }
            Ok(RawWindowHandle::Xlib(h)) => x11_click_through(h.window as u32, on),
            Ok(RawWindowHandle::Xcb(h)) => x11_click_through(h.window.get(), on),
            _ => {}
        }
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            #[cfg(windows)]
            Ok(RawWindowHandle::Win32(h)) => windows_click_through(h.hwnd.get() as _, on),
            #[cfg(target_os = "macos")]
            Ok(RawWindowHandle::AppKit(h)) => macos_click_through(h.ns_view.as_ptr(), on),
            _ => {}
        }
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        let _ = (window, on);
    }
}

/// `WS_EX_TRANSPARENT` passes clicks to whatever is underneath, and only does
/// so on a layered window. Layered at full opacity: GPUI draws through
/// DirectComposition, and the attribute only makes the style take effect.
/// Untested on real hardware.
#[cfg(windows)]
pub(super) fn windows_click_through(hwnd: windows_sys::Win32::Foundation::HWND, on: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
        WS_EX_LAYERED, WS_EX_TRANSPARENT,
    };
    // SAFETY: the handle is GPUI's live window, and this runs on its thread.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = if on {
            style | (WS_EX_LAYERED | WS_EX_TRANSPARENT) as isize
        } else {
            style & !(WS_EX_TRANSPARENT as isize)
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        if on {
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        }
    }
}

/// The window's own switch, what Electron calls on macOS. Untested on a Mac.
#[cfg(target_os = "macos")]
pub(super) fn macos_click_through(view: *mut std::ffi::c_void, on: bool) {
    use objc2_app_kit::NSView;
    // SAFETY: the pointer is GPUI's live content view, on the main thread.
    let Some(view) = (unsafe { view.cast::<NSView>().as_ref() }) else {
        return;
    };
    if let Some(window) = view.window() {
        window.setIgnoresMouseEvents(on);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn x11_click_through(id: u32, on: bool) {
    use x11rb::connection::Connection;
    use x11rb::protocol::shape::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{ClipOrdering, Rectangle};
    let r = (|| -> Result<(), String> {
        let (conn, _) = x11rb::connect(None).map_err(|e| e.to_string())?;
        let rects: &[Rectangle] = if on {
            &[]
        } else {
            &[Rectangle {
                x: 0,
                y: 0,
                width: u16::MAX,
                height: u16::MAX,
            }]
        };
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            id,
            0,
            0,
            rects,
        )
        .map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())
    })();
    if let Err(e) = r {
        eprintln!("[norrlog] overlay click-through: {e}");
    }
}
