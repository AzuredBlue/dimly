use crate::display::{Controls, VCP_CONTRAST};
use crate::platform::Rect;
use crate::platform::window::{self, Popup};
use crate::ui::{Flyout, MonitorControls, Quick, QuickAction, Row, Style};
use crate::with_app;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Logical pixels between the flyout and the work area edges.
const MARGIN: f32 = 12.0;

struct OpenFlyout {
    ui: Flyout,
    anchor: Option<Rect>,
    popup: Rc<Popup>,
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

pub fn show(rows: Rc<VecModel<Row>>, presets: &[u32], step: i32, anchor: Option<Rect>) {
    #[cfg(feature = "trace")]
    let start = Instant::now();
    let ui = crate::ui::new_popup(Flyout::new);
    crate::ui::style(ui.global::<Style>());
    ui.set_rows(ModelRc::from(rows));
    ui.set_step(step);
    #[cfg(target_os = "linux")]
    crate::night_light::bind_flyout(&ui);
    ui.on_set_brightness(|row, v| {
        with_app(|a| {
            let group = a.groups[row as usize].clone();
            a.set_manual(&group, v as u32);
            a.show_quick();
        })
    });
    ui.set_presets(ModelRc::new(VecModel::from_iter(
        presets.iter().map(|&p| p as i32),
    )));
    ui.on_preset(|v| crate::set_all(|_| v));
    ui.on_expand(|row| crate::toggle_panel(row as usize));
    ui.on_control_changed(|row, code, value| {
        with_app(|a| {
            let Some(p) = a.panel.as_mut().filter(|p| p.row == row as usize) else {
                return;
            };
            let code = code as u8;
            match code {
                VCP_CONTRAST => p.shown.contrast = value,
                _ => p.shown.volume = value,
            }
            for e in a.entries.iter().filter(|e| p.keys.contains(&e.key)) {
                e.worker.set_control(code, value as u32);
            }
        })
    });
    ui.on_input_selected(|row, n| crate::select_input(row as usize, n as usize));
    ui.on_dismiss(close);
    ui.on_open_settings(|| {
        close();
        crate::open_settings();
    });
    ui.on_quick_action(|action| match action {
        QuickAction::Link => crate::set_linked(!with_app(|a| a.config.linked)),
        QuickAction::Refresh => {
            crate::reenumerate();
            with_app(|a| a.show_quick());
        }
        QuickAction::Resume => with_app(|a| {
            a.resume_schedule();
            a.show_quick();
        }),
    });
    let popup = Rc::new(Popup::place(&ui, position(&ui, anchor)));
    let p = popup.clone();
    let weak = ui.as_weak();
    let mut created = false;
    ui.window().on_winit_window_event(move |window, ev| {
        p.on_event(window, ev);
        match ev {
            // The first resize happens while the window is being created; the timer runs once
            // creation is done and the window is visible with its first frame.
            winit::event::WindowEvent::Resized(_) if !std::mem::replace(&mut created, true) => {
                let weak = weak.clone();
                #[cfg(feature = "trace")]
                crate::trace::shown(start, weak.clone());
                slint::Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        window::activate(ui.window());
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
    OPEN.set(Some(OpenFlyout { ui, anchor, popup }));
}

pub fn reposition(anchor: Option<Rect>) {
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
    let at = position(&f.ui, f.anchor);
    let (w, h) = (f.ui.get_flyout_width(), f.ui.get_flyout_height());
    f.popup.resize(f.ui.window(), at, w, h);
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
    let Some(OpenFlyout { ui, popup, .. }) = OPEN.take() else {
        return;
    };
    popup.stop();
    let _ = ui.hide();
    with_app(|a| {
        a.rows = None;
        a.panel = None;
        a.closed_at = Some(Instant::now());
        a.watch_hung();
    });
    #[cfg(feature = "trace")]
    crate::trace::event("flyout closed");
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

/// Bottom-right corner of the work area of the monitor holding the tray icon, or on Linux the one
/// next to the panel. Computed before
/// the window exists so it is created in place instead of moving after it becomes visible.
fn position(ui: &Flyout, anchor: Option<Rect>) -> PhysicalPosition {
    let (work, scale) = window::work_area(anchor);
    let width = ui.get_flyout_width() * scale;
    let height = ui.get_flyout_height() * scale;
    let margin = MARGIN * scale;
    let (left, top) = window::corner(anchor, &work);
    PhysicalPosition::new(
        if left {
            work.left + margin.ceil() as i32
        } else {
            work.right - (width + margin).ceil() as i32
        },
        if top {
            work.top + margin.ceil() as i32
        } else {
            work.bottom - (height + margin).ceil() as i32
        },
    )
}
