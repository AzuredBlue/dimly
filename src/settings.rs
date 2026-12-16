use crate::config;
use crate::ui::{DisplaySettings, SettingsWindow};
use slint::winit_030::WinitWindowAccessor;
use slint::{
    CloseRequestResponse, ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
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
    ui.set_logo(logo());
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    #[cfg(feature = "trace")]
    {
        let var = |name| std::env::var(name).ok();
        if let Some(page) = var("DIMLY_SETTINGS_PAGE").and_then(|p| p.parse().ok()) {
            ui.set_page(page);
        }
        if let Some(theme) = var("DIMLY_SETTINGS_THEME") {
            ui.invoke_set_dark(theme == "dark");
        }
    }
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
            slint::Timer::single_shot(Duration::ZERO, move || {
                drop(ui);
                #[cfg(feature = "trace")]
                crate::trace::event("settings dropped");
            });
        }
        CloseRequestResponse::HideWindow
    });
    ui.show().unwrap();
    #[cfg(feature = "trace")]
    if let Ok(path) = std::env::var("DIMLY_SETTINGS_SNAPSHOT") {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(500), move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Ok(image) = ui.window().take_snapshot() {
                let _ = crate::trace::save_bmp(&path, &image);
            }
            if std::env::var_os("DIMLY_SETTINGS_CLOSE").is_some() {
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
        });
    }
    OPEN.set(Some(ui));
}

/// The app logo, sized for the window icon, which Slint requests at 64 px.
fn logo() -> Image {
    let size = 64;
    let mut image = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    let pixels = crate::sun::sun(size as i32, 17.0, crate::sun::LOGO);
    for (out, p) in image.make_mut_slice().iter_mut().zip(pixels) {
        let [b, g, r, a] = p.to_le_bytes();
        *out = Rgba8Pixel { r, g, b, a };
    }
    Image::from_rgba8(image)
}
