use crate::ui::{Osd, Row};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::time::Duration;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
};

/// How long the overlay stays after the last change.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Logical pixels between the overlay and the bottom of the work area.
const MARGIN: f32 = 48.0;

thread_local! {
    static OPEN: RefCell<Option<(Osd, Timer, crate::ui::Animation)>> = const { RefCell::new(None) };
}

/// Shows the rows near the bottom of the screen for a moment, without taking focus or clicks.
/// `anchor` selects the monitor.
pub fn show(rows: Vec<Row>, anchor: Option<RECT>, bottom_right: bool) {
    let rows = ModelRc::new(VecModel::from(rows));
    let updated = OPEN.with_borrow(|open| {
        let Some((ui, timer, _)) = open else {
            return false;
        };
        ui.set_rows(rows.clone());
        timer.restart();
        true
    });
    if updated {
        #[cfg(feature = "trace")]
        crate::trace::event("osd update");
        return;
    }
    let ui = crate::ui::new_popup(Osd::new);
    ui.set_rows(rows);
    let animation = crate::ui::reveal(&ui, position(&ui, anchor, bottom_right), (0, 8));
    let weak = ui.as_weak();
    let mut created = false;
    ui.window().on_winit_window_event(move |_, ev| {
        match ev {
            // As in the flyout, the timer runs once the window is visible.
            winit::event::WindowEvent::Resized(_) if !std::mem::replace(&mut created, true) => {
                let weak = weak.clone();
                Timer::single_shot(Duration::ZERO, move || {
                    if let Some(ui) = weak.upgrade() {
                        pass_through(&ui);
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
    OPEN.set(Some((ui, timer, animation)));
}

pub fn close() {
    let Some((ui, timer, animation)) = OPEN.take() else {
        return;
    };
    animation.stop();
    let _ = ui.hide();
    // This can run from the timer's own callback, so both are dropped afterwards.
    Timer::single_shot(Duration::ZERO, move || {
        drop((ui, timer));
        #[cfg(feature = "trace")]
        crate::trace::event("osd drop");
    });
}

fn pass_through(ui: &Osd) {
    // Click-through is set through winit so that it survives winit's style updates.
    ui.window()
        .with_winit_window(|w| w.set_cursor_hittest(false));
    let Some(hwnd) = crate::ui::hwnd(ui.window()) else {
        return;
    };
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & !(WS_EX_APPWINDOW.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
        // Click-through makes the window layered, which is invisible until given an opacity.
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    }
}

/// Position within the work area, computed before the window exists.
fn position(ui: &Osd, anchor: Option<RECT>, bottom_right: bool) -> PhysicalPosition {
    let (work, scale) = crate::ui::work_area(anchor);
    let width = ui.get_osd_width() * scale;
    let height = ui.get_osd_height() * scale;
    PhysicalPosition::new(
        if bottom_right {
            tray_x(
                work,
                anchor,
                width.round() as i32,
                (12.0 * scale).round() as i32,
            )
        } else {
            work.left + (work.right - work.left - width.round() as i32) / 2
        },
        work.bottom - (height + MARGIN * scale).round() as i32,
    )
}

fn tray_x(work: RECT, anchor: Option<RECT>, width: i32, margin: i32) -> i32 {
    let right = work.right - width - margin;
    anchor.map_or(right, |r| {
        let x = r.left + (r.right - r.left - width) / 2;
        x.max(work.left + margin).min(right)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_above_icon_and_keep_inside_work_area() {
        let work = RECT {
            left: -1920,
            right: 0,
            ..Default::default()
        };
        let icon = |x| {
            Some(RECT {
                left: x - 16,
                right: x + 16,
                ..Default::default()
            })
        };
        assert_eq!(tray_x(work, icon(-300), 216, 12), -408);
        assert_eq!(tray_x(work, icon(-30), 216, 12), -228);
        assert_eq!(tray_x(work, icon(-1900), 216, 12), -1908);
        assert_eq!(tray_x(work, None, 216, 12), -228);
    }
}
