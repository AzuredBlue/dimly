use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, PlatformError};
use std::cell::Cell;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

slint::include_modules!();

thread_local! {
    // The attributes hook runs while a component is constructed, before its title is known.
    static CREATING_POPUP: Cell<bool> = const { Cell::new(false) };
}

pub fn init() {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-software".into())
        .with_winit_window_attributes_hook(|a| {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            if !CREATING_POPUP.get() {
                return a;
            }
            // Popups are shown without activation: the OSD never takes it, and the flyout appears
            // at once, as activating it while the shell is still handling the tray click can stall
            // for ~100 ms, so it is activated afterwards.
            a.with_skip_taskbar(true)
                .with_resizable(false)
                .with_corner_preference(CornerPreference::Round)
                .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
                .with_active(false)
        })
        .select()
        .unwrap();
}

pub fn new_popup<T: ComponentHandle>(new: fn() -> Result<T, PlatformError>) -> T {
    CREATING_POPUP.set(true);
    let ui = new().unwrap();
    CREATING_POPUP.set(false);
    ui
}

pub fn hwnd(window: &slint::Window) -> Option<HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window
        .with_winit_window(|w| match w.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
            _ => None,
        })
        .flatten()
}

/// The work area and DPI scale of the monitor holding the tray icon.
pub fn work_area(anchor: Option<RECT>) -> (RECT, f32) {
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
    (mi.rcWork, dpi as f32 / 96.0)
}
