use crate::display::Controls;
use crate::ui::{Flyout, MonitorControls, Quick, QuickAction, Row, Style};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
};

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

pub struct Callbacks {
    pub set: Box<dyn Fn(usize, u32)>,
    pub preset: Box<dyn Fn(u32)>,
    pub expand: Box<dyn Fn(usize)>,
    /// Row, VCP code and value.
    pub control: Box<dyn Fn(usize, u8, u32)>,
    /// Row and the index of the chosen input.
    pub input: Box<dyn Fn(usize, usize)>,
    pub settings: Box<dyn Fn()>,
    pub quick: Box<dyn Fn(QuickAction)>,
    pub closed: Box<dyn Fn()>,
}

struct OpenFlyout {
    ui: Flyout,
    callbacks: Rc<Callbacks>,
    anchor: Option<RECT>,
}

thread_local! {
    static OPEN: RefCell<Option<OpenFlyout>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn restyle() {
    OPEN.with_borrow(|o| {
        o.iter()
            .for_each(|o| crate::ui::style(o.ui.global::<Style>()))
    });
}

pub fn show(
    rows: Rc<VecModel<Row>>,
    presets: &[u32],
    step: i32,
    anchor: Option<RECT>,
    callbacks: Callbacks,
) {
    if is_open() {
        return;
    }
    #[cfg(feature = "trace")]
    let start = std::time::Instant::now();
    let callbacks = Rc::new(callbacks);
    let ui = crate::ui::new_popup(Flyout::new);
    crate::ui::style(ui.global::<Style>());
    ui.set_rows(ModelRc::from(rows));
    ui.set_step(step);
    let c = callbacks.clone();
    ui.on_set_brightness(move |i, v| (c.set)(i as usize, v as u32));
    ui.set_presets(ModelRc::new(VecModel::from_iter(
        presets.iter().map(|&p| p as i32),
    )));
    let c = callbacks.clone();
    ui.on_preset(move |v| (c.preset)(v as u32));
    let c = callbacks.clone();
    ui.on_expand(move |row| (c.expand)(row as usize));
    let c = callbacks.clone();
    ui.on_control_changed(move |row, code, v| (c.control)(row as usize, code as u8, v as u32));
    let c = callbacks.clone();
    ui.on_input_selected(move |row, n| (c.input)(row as usize, n as usize));
    ui.on_dismiss(close);
    let c = callbacks.clone();
    ui.on_open_settings(move || {
        close();
        (c.settings)();
    });
    let c = callbacks.clone();
    ui.on_quick_action(move |action| (c.quick)(action));
    // Shown in place: Windows' own open transition (a short fade and zoom) is the animation.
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
    OPEN.set(Some(OpenFlyout {
        ui,
        callbacks,
        anchor,
    }));
}

pub fn reposition(anchor: Option<RECT>) {
    OPEN.with_borrow_mut(|open| {
        if let Some(flyout) = open {
            flyout.anchor = anchor;
            fit(flyout);
        }
    });
}

pub fn set_quick(quick: Quick) {
    OPEN.with_borrow(|open| open.iter().for_each(|f| f.ui.set_quick(quick.clone())));
}

/// Shows `panel` under row `row`, or none for -1, resizing the flyout upwards.
pub fn set_panel(row: i32, panel: MonitorControls) {
    OPEN.with_borrow(|open| {
        let Some(f) = open else { return };
        let resize = f.ui.get_expanded() != row;
        f.ui.set_panel(panel);
        f.ui.set_expanded(row);
        if resize {
            fit(f);
        }
    });
}

/// Sizes the flyout for its content and places it in the corner of the work area.
fn fit(f: &OpenFlyout) {
    let Some(hwnd) = crate::ui::hwnd(f.ui.window()) else {
        return;
    };
    let at = position(&f.ui, f.anchor);
    let scale = f.ui.window().scale_factor();
    let size = |l: f32| (l * scale).round() as i32;
    let (w, h) = (
        size(f.ui.get_flyout_width()),
        size(f.ui.get_flyout_height()),
    );
    // One call, so it is never shown at its new size in its old place.
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    let _ = unsafe { SetWindowPos(hwnd, None, at.x, at.y, w, h, flags) };
}

/// The panel while the monitor is read.
pub fn loading() -> MonitorControls {
    MonitorControls {
        loading: true,
        contrast: -1,
        volume: -1,
        input: -1,
        ..Default::default()
    }
}

pub fn panel(c: &Controls) -> MonitorControls {
    let names = c.inputs.iter().map(|&code| input_name(code).into());
    MonitorControls {
        loading: false,
        contrast: c.contrast.map_or(-1, |v| v as i32),
        volume: c.volume.map_or(-1, |v| v as i32),
        inputs: ModelRc::new(VecModel::from_iter(names)),
        input: c
            .input
            .and_then(|v| c.inputs.iter().position(|&i| i == v))
            .map_or(-1, |i| i as i32),
        ..Default::default()
    }
}

/// The name of an MCCS input source code.
fn input_name(code: u32) -> String {
    match code {
        0x01 | 0x02 => format!("VGA {}", code),
        0x03 | 0x04 => format!("DVI {}", code - 2),
        0x0F | 0x10 => format!("DP {}", code - 0x0E),
        0x11 | 0x12 => format!("HDMI {}", code - 0x10),
        0x1B => "USB-C".into(),
        _ => format!("Input {code:02X}"),
    }
}

pub fn close() {
    let Some(OpenFlyout { ui, callbacks, .. }) = OPEN.take() else {
        return;
    };
    let _ = ui.hide();
    (callbacks.closed)();
    crate::ui::trim_soon();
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
