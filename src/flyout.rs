use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

slint::include_modules!();

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

/// Shows the flyout and returns once it has been closed and destroyed.
pub fn run(rows: Rc<VecModel<Row>>, anchor: Option<RECT>, on_set: impl Fn(usize, u32) + 'static) {
    static BACKEND: std::sync::Once = std::sync::Once::new();
    BACKEND.call_once(|| {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("skia-software".into())
            .with_winit_window_attributes_hook(|a| {
                use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
                a.with_skip_taskbar(true)
                    .with_resizable(false)
                    .with_corner_preference(CornerPreference::Round)
                    .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
                    .with_active(false)
            })
            .select()
            .unwrap();
    });

    #[cfg(feature = "trace")]
    let start = std::time::Instant::now();
    let ui = Flyout::new().unwrap();
    ui.set_rows(ModelRc::from(rows));
    ui.on_set_brightness(move |i, v| on_set(i as usize, v as u32));
    let weak = ui.as_weak();
    ui.on_dismiss(move || close(&weak));
    ui.window().set_position(position(&ui, anchor));
    let weak = ui.as_weak();
    let mut created = false;
    ui.window().on_winit_window_event(move |_, ev| {
        match ev {
            // The first resize happens while the window is being created; the timer runs once
            // creation is done and the window is visible with its first frame.
            winit::event::WindowEvent::Resized(_) if !std::mem::replace(&mut created, true) => {
                let weak = weak.clone();
                #[cfg(feature = "trace")]
                crate::trace::shown(start, weak.clone());
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        activate(&ui);
                    }
                });
            }
            winit::event::WindowEvent::Focused(false) => close(&weak),
            _ => {}
        }
        EventResult::Propagate
    });
    ui.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}

/// The window is shown without activation so it appears at once; activating it can stall for
/// ~100 ms while the shell is still handling the tray click.
fn activate(ui: &Flyout) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    ui.window().with_winit_window(|w| {
        if let Ok(handle) = w.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            let _ = unsafe { SetForegroundWindow(HWND(h.hwnd.get() as _)) };
        }
    });
}

pub fn close(ui: &slint::Weak<Flyout>) {
    if let Some(ui) = ui.upgrade() {
        let _ = ui.hide();
    }
    let _ = slint::quit_event_loop();
}

/// Bottom-right corner of the work area of the monitor holding the tray icon. Computed before
/// the window exists so it is created in place instead of moving after it becomes visible.
fn position(ui: &Flyout, anchor: Option<RECT>) -> PhysicalPosition {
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
    let scale = dpi as f32 / 96.0;
    let width = ui.get_flyout_width() * scale;
    let height = ui.get_flyout_height() * scale;
    let margin = MARGIN * scale;
    PhysicalPosition::new(
        mi.rcWork.right - (width + margin).ceil() as i32,
        mi.rcWork.bottom - (height + margin).ceil() as i32,
    )
}
