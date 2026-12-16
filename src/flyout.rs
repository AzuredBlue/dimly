use crate::ui::{Flyout, Row};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

pub struct Callbacks {
    pub set: Box<dyn Fn(usize, u32)>,
    pub settings: Box<dyn Fn()>,
    pub closed: Box<dyn Fn()>,
}

struct OpenFlyout {
    ui: Flyout,
    callbacks: Rc<Callbacks>,
    animation: crate::ui::Animation,
}

thread_local! {
    static OPEN: RefCell<Option<OpenFlyout>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn show(rows: Rc<VecModel<Row>>, step: i32, anchor: Option<RECT>, callbacks: Callbacks) {
    if is_open() {
        return;
    }
    #[cfg(feature = "trace")]
    let start = std::time::Instant::now();
    let callbacks = Rc::new(callbacks);
    let ui = crate::ui::new_popup(Flyout::new);
    ui.set_rows(ModelRc::from(rows));
    ui.set_step(step);
    let c = callbacks.clone();
    ui.on_set_brightness(move |i, v| (c.set)(i as usize, v as u32));
    ui.on_dismiss(close);
    let c = callbacks.clone();
    ui.on_open_settings(move || {
        close();
        (c.settings)();
    });
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |_, ev| {
        // Hiding while focus moves to another Dimly window would swallow the click there.
        if matches!(ev, winit::event::WindowEvent::Focused(false)) && !keep_open() {
            let weak = weak.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if weak.upgrade().is_some_and(|ui| ui.window().is_visible()) {
                    close();
                }
            });
        }
        EventResult::Propagate
    });
    OPEN.set(Some(OpenFlyout {
        ui: ui.clone_strong(),
        callbacks: callbacks.clone(),
        animation: Default::default(),
    }));
    // Suppress Windows' own fade before mapping the native window. Otherwise the
    // compositor can show a snapshot while the real window is already moving.
    slint::spawn_local(async move {
        let _ = ui.window().winit_window().await;
        if !OPEN.with_borrow(|open| {
            open.as_ref()
                .is_some_and(|f| Rc::ptr_eq(&f.callbacks, &callbacks))
        }) {
            return;
        }
        if let Some(hwnd) = crate::ui::hwnd(ui.window()) {
            let disable = 1i32;
            let result = unsafe {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_TRANSITIONS_FORCEDISABLED,
                    (&raw const disable).cast(),
                    size_of::<i32>() as u32,
                )
            };
            #[cfg(feature = "trace")]
            crate::trace::event(&format!(
                "native transition disabled={} visible={}",
                result.is_ok(),
                ui.window().is_visible()
            ));
            let _ = result;
        }
        let animation = crate::ui::reveal(&ui, position(&ui, anchor), (72, 0));
        OPEN.with_borrow_mut(|open| open.as_mut().unwrap().animation = animation);
        ui.show().unwrap();
        #[cfg(feature = "trace")]
        crate::trace::shown(start, ui.as_weak());
        slint::Timer::single_shot(Duration::ZERO, move || {
            if ui.window().is_visible() {
                activate(&ui);
            }
        });
    })
    .unwrap();
}

pub fn reposition(anchor: Option<RECT>) {
    OPEN.with_borrow(|open| {
        if let Some(flyout) = open {
            flyout.animation.stop();
            flyout
                .ui
                .window()
                .set_position(position(&flyout.ui, anchor));
        }
    });
}

pub fn close() {
    let Some(OpenFlyout {
        ui,
        callbacks,
        animation,
    }) = OPEN.take()
    else {
        return;
    };
    animation.stop();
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
    if let Some(hwnd) = crate::ui::hwnd(ui.window()) {
        let _ = unsafe { SetForegroundWindow(hwnd) };
    }
}

/// Bottom-right corner of the work area of the monitor holding the tray icon. Computed before
/// the window exists so it is created in place instead of moving after it becomes visible.
fn position(ui: &Flyout, anchor: Option<RECT>) -> PhysicalPosition {
    let (work, scale) = crate::ui::work_area(anchor);
    let width = ui.get_flyout_width() * scale;
    let height = ui.get_flyout_height() * scale;
    let margin = MARGIN * scale;
    PhysicalPosition::new(
        work.right - (width + margin).ceil() as i32,
        work.bottom - (height + margin).ceil() as i32,
    )
}
