use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::rc::Rc;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};

slint::include_modules!();

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

/// Shows the flyout and returns once it has been closed and destroyed.
pub fn run(rows: Rc<VecModel<Row>>, anchor: Option<RECT>, on_set: impl Fn(usize, u32) + 'static) {
    static BACKEND: std::sync::Once = std::sync::Once::new();
    BACKEND.call_once(|| {
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .with_winit_window_attributes_hook(|a| {
                use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
                a.with_skip_taskbar(true)
                    .with_resizable(false)
                    .with_corner_preference(CornerPreference::Round)
                    .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
            })
            .select()
            .unwrap();
    });

    #[cfg(feature = "trace")]
    let (start, mut traced) = (std::time::Instant::now(), false);
    let ui = Flyout::new().unwrap();
    ui.set_rows(ModelRc::from(rows));
    ui.on_set_brightness(move |i, v| on_set(i as usize, v as u32));
    let weak = ui.as_weak();
    ui.on_dismiss(move || close(&weak));
    let work = work_area(anchor);
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |window, ev| {
        match ev {
            winit::event::WindowEvent::Resized(size) => {
                let margin = (MARGIN * window.scale_factor()) as i32;
                window.set_position(PhysicalPosition::new(
                    work.right - size.width as i32 - margin,
                    work.bottom - size.height as i32 - margin,
                ));
                #[cfg(feature = "trace")]
                if !std::mem::replace(&mut traced, true) {
                    crate::trace::shown(start, weak.clone());
                }
            }
            winit::event::WindowEvent::Focused(false) => close(&weak),
            _ => {}
        }
        EventResult::Propagate
    });
    ui.show().unwrap();
    slint::run_event_loop_until_quit().unwrap();
}

pub fn close(ui: &slint::Weak<Flyout>) {
    if let Some(ui) = ui.upgrade() {
        let _ = ui.hide();
    }
    let _ = slint::quit_event_loop();
}

/// Work area of the monitor holding the tray icon; the flyout sits in its bottom-right corner.
fn work_area(anchor: Option<RECT>) -> RECT {
    let pt = anchor.map_or(POINT::default(), |r| POINT {
        x: r.left,
        y: r.top,
    });
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    }
    mi.rcWork
}
