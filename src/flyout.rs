use crate::ui::{Flyout, Row};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

pub struct Callbacks {
    pub set: Box<dyn Fn(usize, u32)>,
    pub settings: Box<dyn Fn()>,
    pub closed: Box<dyn Fn()>,
}

thread_local! {
    static OPEN: RefCell<Option<(Flyout, Rc<Callbacks>)>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn show(rows: Rc<VecModel<Row>>, step: u32, anchor: Option<RECT>, callbacks: Callbacks) {
    if is_open() {
        return;
    }
    #[cfg(feature = "trace")]
    let start = std::time::Instant::now();
    let callbacks = Rc::new(callbacks);
    let ui = crate::ui::new_flyout();
    ui.set_rows(ModelRc::from(rows));
    ui.set_step(step as i32);
    let c = callbacks.clone();
    ui.on_set_brightness(move |i, v| (c.set)(i as usize, v as u32));
    ui.on_dismiss(close);
    let c = callbacks.clone();
    ui.on_open_settings(move || {
        close();
        (c.settings)();
    });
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
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        activate(&ui);
                    }
                });
            }
            // Hiding while focus moves to another Dimly window would swallow the click there.
            winit::event::WindowEvent::Focused(false) if !keep_open() => {
                let weak = weak.clone();
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if weak.upgrade().is_some_and(|ui| ui.window().is_visible()) {
                        close();
                    }
                });
            }
            _ => {}
        }
        EventResult::Propagate
    });
    ui.show().unwrap();
    OPEN.set(Some((ui, callbacks)));
}

pub fn close() {
    let Some((ui, callbacks)) = OPEN.take() else {
        return;
    };
    let _ = ui.hide();
    (callbacks.closed)();
    // This can run inside one of the flyout's own callbacks, so it is dropped afterwards.
    slint::Timer::single_shot(Duration::ZERO, move || drop(ui));
}

/// Trace builds can keep the flyout open on a hidden desktop, which never holds the focus.
fn keep_open() -> bool {
    #[cfg(feature = "trace")]
    return std::env::var_os("DIMLY_KEEP_OPEN").is_some();
    #[cfg(not(feature = "trace"))]
    false
}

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
