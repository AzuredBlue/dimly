//! What Slint does not do for windows: popup placement, focus and frames.
use crate::platform::Rect;
use slint::winit_030::winit::platform::windows::{
    CornerPreference, WindowAttributesExtWindows, WindowExtWindows,
};
use slint::winit_030::winit::window::{Icon, WindowAttributes};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PhysicalPosition};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_TIMING_INFO, DWMWA_CAPTION_COLOR, DwmFlush, DwmGetCompositionTimingInfo,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, IsWindowVisible, LWA_ALPHA,
    SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, SystemParametersInfoW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
};

pub fn rect(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// Popups are shown without activation: the OSD never takes it, and the flyout appears
/// at once, as activating it while the shell is still handling the tray click can stall
/// for ~100 ms, so it is activated afterwards.
pub fn popup_attributes(a: WindowAttributes) -> WindowAttributes {
    a.with_skip_taskbar(true)
        .with_resizable(false)
        .with_corner_preference(CornerPreference::Round)
        .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
        .with_active(false)
}

/// For the settings window's first event. Nothing to do.
pub fn prepare(_: &slint::Window) {}

/// Windows always gives a registered hotkey to its app.
pub fn capture_shortcuts(_: &slint::Window, _: bool) {}

fn hwnd(window: &slint::Window) -> Option<HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window
        .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
            _ => None,
        })
        .flatten()
}

/// The place of an open popup.
#[derive(Default)]
pub struct Popup(Arc<AtomicBool>);

impl Popup {
    /// Shows `ui` in place: Windows' own open transition (a short fade and zoom) is the animation.
    pub fn place<T: ComponentHandle>(ui: &T, position: PhysicalPosition) -> Self {
        ui.window().set_position(position);
        Self::default()
    }

    /// Slides `ui` to its place from `offset` away.
    pub fn slide<T: ComponentHandle + 'static>(
        ui: &T,
        position: PhysicalPosition,
        offset: (i32, i32),
    ) -> Self {
        let mut enabled = windows::core::BOOL(0);
        let animations = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut enabled as *mut windows::core::BOOL).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok()
            && enabled.as_bool();
        let animation = Self::default();
        if !animations {
            ui.window().set_position(position);
            return animation;
        }
        let at = move |fraction: f32| {
            PhysicalPosition::new(
                position.x + (offset.0 as f32 * fraction).round() as i32,
                position.y + (offset.1 as f32 * fraction).round() as i32,
            )
        };
        ui.window().set_position(at(1.));
        let weak = ui.as_weak();
        let stopped = animation.0.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if stopped.load(Ordering::Relaxed) {
                return;
            }
            let Some(hwnd) = weak.upgrade().and_then(|ui| hwnd(ui.window())) else {
                return;
            };
            let hwnd = hwnd.0 as isize;
            std::thread::spawn(move || {
                let hwnd = HWND(hwnd as _);
                for _ in 0..100 {
                    if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                // Two round trips to the UI thread: its first frame and activation are done.
                for _ in 0..2 {
                    let (tx, rx) = std::sync::mpsc::channel();
                    if slint::invoke_from_event_loop(move || {
                        let _ = tx.send(());
                    })
                    .is_err()
                    {
                        return;
                    }
                    let _ = rx.recv_timeout(Duration::from_millis(200));
                }
                let _ = unsafe { DwmFlush() };
                // Synchronous and without a repaint: each move is on screen before the next one.
                let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW;
                let mut previous = at(1.);
                let length = 0.18;
                // Exactly one refresh per composed frame, so steps shrink evenly at any rate and a stall pauses instead of jumping.
                let frame = refresh_period().unwrap_or(1. / 60.);
                let mut elapsed = 0.;
                while !stopped.load(Ordering::Relaxed) {
                    if unsafe { DwmFlush() }.is_err() {
                        std::thread::sleep(Duration::from_secs_f32(frame));
                    }
                    elapsed += frame;
                    // Decelerating, so the window moves from its first visible frame.
                    let next = at((1. - elapsed / length).max(0.).powi(3));
                    if next != previous {
                        if unsafe { SetWindowPos(hwnd, None, next.x, next.y, 0, 0, flags) }.is_err()
                        {
                            break;
                        }
                        #[cfg(feature = "trace")]
                        crate::trace::event(&format!("slide x={} y={}", next.x, next.y));
                        previous = next;
                    }
                    if next == position {
                        break;
                    }
                }
            });
        });
        animation
    }

    /// Nothing to do: the position was set before the window existed.
    pub fn on_event(&self, _: &slint::Window, _: &winit::event::WindowEvent) {}

    /// Moves and resizes the popup in one call, so it is never shown at its new size in its old
    /// place. The size is in logical pixels.
    pub fn resize(&self, window: &slint::Window, at: PhysicalPosition, width: f32, height: f32) {
        let Some(hwnd) = hwnd(window) else {
            return;
        };
        let scale = window.scale_factor();
        let size = |l: f32| (l * scale).round() as i32;
        let (w, h) = (size(width), size(height));
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(hwnd, None, at.x, at.y, w, h, flags) };
    }

    pub fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn refresh_period() -> Option<f32> {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    let rate = info.rateRefresh;
    (rate.uiNumerator > 0).then(|| rate.uiDenominator as f32 / rate.uiNumerator as f32)
}

/// The work area and DPI scale of the monitor holding the tray icon.
pub fn work_area(anchor: Option<Rect>) -> (Rect, f32) {
    let pt = anchor.map_or(POINT::default(), |r| POINT {
        x: r.left,
        y: r.top,
    });
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut unused) = (96, 0);
    unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(monitor, &mut mi);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
    }
    (rect(mi.rcWork), dpi as f32 / 96.0)
}

/// Whether the flyout goes to the left and to the top of the work area.
pub fn corner(_: Option<Rect>, _: &Rect) -> (bool, bool) {
    (false, false)
}

/// Brings the settings window to the front.
pub fn focus(window: &slint::Window) {
    window.with_winit_window(|w| w.focus_window());
}

pub fn activate(window: &slint::Window) {
    if let Some(hwnd) = hwnd(window) {
        let _ = unsafe { SetForegroundWindow(hwnd) };
    }
}

/// Makes a shown window take neither focus nor clicks.
pub fn pass_through(window: &slint::Window) {
    // Click-through is set through winit so that it survives winit's style updates.
    window.with_winit_window(|w| w.set_cursor_hittest(false));
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        // Click-through makes the window layered, which is invisible until given an opacity.
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    }
    raise(window);
}

/// Keeps the overlay above windows that became topmost after it.
pub fn raise(window: &slint::Window) {
    if let Some(hwnd) = hwnd(window) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }
}

/// Slint only sets the small icon; the taskbar and Alt+Tab show this one.
pub fn set_taskbar_icon(window: &slint::Window, icon: Icon) {
    window.with_winit_window(|w| w.set_taskbar_icon(Some(icon)));
}

/// Gives the title bar a colour.
pub fn set_caption(window: &slint::Window, c: slint::Color) {
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    let rgb = c.red() as u32 | (c.green() as u32) << 8 | (c.blue() as u32) << 16;
    let _set =
        unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const rgb).cast(), 4) };
    #[cfg(feature = "trace")]
    crate::trace::event(&format!("caption {rgb:06x} {_set:?}"));
}
