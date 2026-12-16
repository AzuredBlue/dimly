use crate::config;
use crate::ui::{DisplaySettings, SettingsWindow};
use slint::winit_030::WinitWindowAccessor;
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::time::Duration;

thread_local! {
    static OPEN: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
}

pub fn show(
    displays: Vec<DisplaySettings>,
    linked: bool,
    step: u32,
    on_step: impl Fn(u32) + 'static,
    on_linked: impl Fn(bool) + 'static,
    on_display: impl Fn(usize, DisplaySettings) + 'static,
) {
    if let Some(open) = OPEN.with_borrow(|w| w.as_ref().map(ComponentHandle::clone_strong)) {
        open.window().set_minimized(false);
        open.window().with_winit_window(|w| w.focus_window());
        return;
    }
    let ui = SettingsWindow::new().unwrap();
    ui.set_autostart(config::autostart());
    ui.set_linked(linked);
    ui.set_step(step as i32);
    ui.on_step_changed(move |v| on_step(v as u32));
    ui.set_displays(ModelRc::new(VecModel::from(displays)));
    ui.on_autostart_toggled(config::set_autostart);
    ui.on_linked_toggled(on_linked);
    ui.on_display_changed(move |i, d| on_display(i as usize, d));
    crate::schedule::bind(&ui);
    ui.window().on_close_requested(|| {
        if let Some(ui) = OPEN.take() {
            slint::Timer::single_shot(Duration::ZERO, move || drop(ui));
        }
        CloseRequestResponse::HideWindow
    });
    ui.show().unwrap();
    #[cfg(feature = "trace")]
    if let Ok(path) = std::env::var("DIMLY_SETTINGS_SNAPSHOT") {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            if let Some(Ok(image)) = weak.upgrade().map(|ui| ui.window().take_snapshot()) {
                let _ = crate::trace::save_bmp(&path, &image);
            }
        });
    }
    OPEN.set(Some(ui));
}
