use crate::ui::{Osd, Row, Style};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc, PhysicalPosition, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::time::Duration;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE,
};

/// How long the overlay stays after the last change.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// Logical pixels between the overlay and the bottom of the work area.
const MARGIN: f32 = 48.0;
/// Logical pixels between the bottom-right overlay and the work area corner.
const CORNER_MARGIN: f32 = 12.0;

thread_local! {
    static OPEN: RefCell<Option<(Osd, Timer, crate::ui::Animation)>> = const { RefCell::new(None) };
}

/// Shows the rows near the bottom of the screen for a moment, without taking focus or clicks.
/// `anchor` selects the monitor.
pub fn show(rows: Vec<Row>, anchor: Option<RECT>, at: u32) {
    let rows = ModelRc::new(VecModel::from(rows));
    let updated = OPEN.with_borrow(|open| {
        let Some((ui, timer, _)) = open else {
            return false;
        };
        ui.set_rows(rows.clone());
        raise(ui);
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
    let animation = crate::ui::reveal(&ui, position(&ui, anchor, at), (0, 8));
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

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

pub fn close() {
    let Some((ui, timer, animation)) = OPEN.take() else {
        return;
    };
    animation.stop();
    let _ = ui.hide();
    // This can run from the timer's own callback, so both are dropped afterwards.
    crate::ui::trim_soon();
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
    raise(ui);
}

/// Position within the work area, computed before the window exists. `at` is as in the config.
fn position(ui: &Osd, anchor: Option<RECT>, at: u32) -> PhysicalPosition {
    let (work, scale) = crate::ui::work_area(anchor);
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

/// Keeps the overlay above windows that became topmost after it.
fn raise(ui: &Osd) {
    if let Some(hwnd) = crate::ui::hwnd(ui.window()) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }
}
