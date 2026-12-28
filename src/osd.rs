use crate::platform::Rect;
use crate::platform::window::{self, Popup};
use crate::ui::{Osd, Row, Style};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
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
    /// While a slider is dragged, which keeps the overlay open.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
}

/// Shows the rows near the bottom of the screen for a moment, without taking focus.
/// `set` gets the row and value of a slider the user moves by `step` or drags.
pub fn show(rows: Vec<Row>, at: u32, step: i32, set: impl Fn(usize, u32) + 'static) {
    let open = OPEN.with_borrow(|open| open.as_ref().map(|(ui, ..)| ui.clone_strong()));
    let update = open.is_some();
    let ui = open.unwrap_or_else(|| {
        let ui = crate::ui::new_popup(Osd::new);
        crate::ui::style(ui.global::<Style>());
        ui
    });
    set_rows(&ui, rows);
    ui.set_step(step);
    ui.on_set_brightness(move |i, v| set(i as usize, v as u32));
    if update {
        window::raise(ui.window());
        keep();
        #[cfg(feature = "trace")]
        crate::trace::event("osd update");
        return;
    }
    let anchor = crate::platform::tray::anchor();
    let popup = Rc::new(Popup::slide(&ui, position(&ui, anchor, at)));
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
                        window::keep_unfocused(ui.window());
                        #[cfg(feature = "trace")]
                        crate::trace::osd_shown(&ui);
                    }
                });
            }
            winit::event::WindowEvent::MouseInput { state, .. } => {
                PRESSED.set(state.is_pressed());
                keep();
            }
            winit::event::WindowEvent::Touch(touch) => {
                use winit::event::TouchPhase::{Moved, Started};
                PRESSED.set(matches!(touch.phase, Started | Moved));
                keep();
            }
            // Not merely being there: the overlay can appear under a resting pointer.
            winit::event::WindowEvent::CursorMoved { .. }
            | winit::event::WindowEvent::MouseWheel { .. } => keep(),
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

/// Always a new model, which makes new sliders: one the user has moved no longer follows its row.
fn set_rows(ui: &Osd, rows: Vec<Row>) {
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    ui.set_names(SharedString::from(names.join("\n")));
    ui.set_rows(ModelRc::new(VecModel::from(rows)));
}

/// Starts the time until the overlay closes over, or holds it while a slider is dragged.
fn keep() {
    OPEN.with_borrow(|open| {
        let Some((_, timer, _)) = open else { return };
        if PRESSED.get() {
            timer.stop();
        } else {
            timer.start(TimerMode::SingleShot, TIMEOUT, close);
        }
    });
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn close() {
    let Some((ui, timer, popup)) = OPEN.take() else {
        return;
    };
    PRESSED.set(false);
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

#[cfg(test)]
mod tests {
    use super::*;
    use slint::LogicalPosition;
    use slint::platform::{PointerEventButton, WindowEvent};

    #[test]
    fn a_used_slider_follows_later_changes() {
        i_slint_backend_testing::init_no_event_loop();
        let row = |value| Row {
            value,
            ready: true,
            ..Default::default()
        };
        let ui = Osd::new().unwrap();
        set_rows(&ui, vec![row(40)]);
        ui.set_step(5);
        let level = Rc::new(Cell::new(0));
        let set = level.clone();
        ui.on_set_brightness(move |_, v| set.set(v));
        ui.show().unwrap();

        let position = LogicalPosition::new(ui.get_osd_width() / 2.0, ui.get_osd_height() / 2.0);
        let button = PointerEventButton::Left;
        let window = ui.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        assert!(level.get() > 40, "the click did not reach the slider");

        // The level changes elsewhere, then the wheel turns over the slider.
        set_rows(&ui, vec![row(80)]);
        window.dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: 60.0,
        });
        assert_eq!(level.get(), 85);
    }
}
