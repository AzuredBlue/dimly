use crate::platform::Rect;
use crate::platform::window::{self, Popup};
use crate::ui::{Osd, Row, Style};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// How long the overlay stays after the last change.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Logical pixels between the overlay and the bottom of the work area.
const MARGIN: f32 = 48.0;
/// Logical pixels between the bottom-right overlay and the work area corner.
const CORNER_MARGIN: f32 = 12.0;

thread_local! {
    static OPEN: RefCell<Option<(Osd, Timer, Rc<Popup>)>> = const { RefCell::new(None) };
}

/// Shows the rows near the bottom of the screen for a moment, without taking focus or clicks.
/// `anchor` selects the monitor.
pub fn show(rows: Vec<Row>, anchor: Option<Rect>, at: u32) {
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    let names = SharedString::from(names.join("\n"));
    let rows = ModelRc::new(VecModel::from(rows));
    let updated = OPEN.with_borrow(|open| {
        let Some((ui, timer, _)) = open else {
            return false;
        };
        ui.set_rows(rows.clone());
        ui.set_names(names.clone());
        window::raise(ui.window());
        timer.restart();
        true
    });
    if updated {
        #[cfg(feature = "trace")]
        crate::trace::event("osd update");
        return;
    }
    let ui = crate::ui::new_popup(Osd::new);
    crate::ui::style(ui.global::<Style>());
    ui.set_rows(rows);
    ui.set_names(names);
    let popup = Rc::new(Popup::slide(&ui, position(&ui, anchor, at), (0, 8)));
    let p = popup.clone();
    let weak = ui.as_weak();
    let mut created = false;
    ui.window().on_winit_window_event(move |window, ev| {
        p.on_event(window, ev);
        match ev {
            // As in the flyout, the timer runs once the window is visible.
            winit::event::WindowEvent::Resized(_) if !std::mem::replace(&mut created, true) => {
                let weak = weak.clone();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        window::pass_through(ui.window());
                        #[cfg(feature = "trace")]
                        crate::trace::osd_shown(&ui);
                    }
                });
            }
            #[cfg(feature = "trace")]
            winit::event::WindowEvent::Focused(true) => crate::trace::event("osd focused"),
            _ => {}
        }
        EventResult::Propagate
    });
    ui.show().unwrap();
    #[cfg(feature = "trace")]
    crate::trace::event("osd show");
    let timer = Timer::default();
    timer.start(TimerMode::SingleShot, TIMEOUT, close);
    OPEN.set(Some((ui, timer, popup)));
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn close() {
    let Some((ui, timer, popup)) = OPEN.take() else {
        return;
    };
    popup.stop();
    let _ = ui.hide();
    // This can run from the timer's own callback, so both are dropped afterwards.
    crate::ui::trim_soon();
    Timer::single_shot(Duration::ZERO, move || {
        drop((ui, timer));
        #[cfg(feature = "trace")]
        crate::trace::event("osd drop");
    });
}

/// Position within the work area, computed before the window exists. `at` is as in the config.
fn position(ui: &Osd, anchor: Option<Rect>, at: u32) -> PhysicalPosition {
    let (work, scale) = window::work_area(anchor);
    let width = ui.get_osd_width() * scale;
    let height = ui.get_osd_height() * scale;
    let left = work.left + (work.right - work.left - width.round() as i32) / 2;
    if at == 2 {
        return PhysicalPosition::new(
            left,
            work.top + (work.bottom - work.top - height.round() as i32) / 2,
        );
    }
    if at == 1 {
        // Above the clock, where notifications appear.
        let margin = CORNER_MARGIN * scale;
        return PhysicalPosition::new(
            work.right - (width + margin).round() as i32,
            work.bottom - (height + margin).round() as i32,
        );
    }
    PhysicalPosition::new(left, work.bottom - (height + MARGIN * scale).round() as i32)
}
