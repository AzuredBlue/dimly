use crate::config;
use crate::display::Controls;
use crate::platform::{self, window};
use crate::ui::{DisplayControls, DisplaySettings, SettingsWindow, Style};
use slint::winit_030::winit::window::Icon;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{
    CloseRequestResponse, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer,
    VecModel,
};
use std::cell::RefCell;
use std::time::Duration;

thread_local! {
    static OPEN: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
}

pub fn is_open() -> bool {
    OPEN.with_borrow(Option::is_some)
}

/// Applies a new accent colour to the open window.
pub fn restyle() {
    OPEN.with_borrow(|w| {
        w.iter()
            .for_each(|ui| crate::ui::style(ui.global::<Style>()))
    });
}

pub fn set_linked(linked: bool) {
    OPEN.with_borrow(|w| w.iter().for_each(|ui| ui.set_linked(linked)));
}

pub fn set_linkable(linkable: bool) {
    OPEN.with_borrow(|w| w.iter().for_each(|ui| ui.set_linkable(linkable)));
}

/// Shows a display's contrast and volume, once read, on the Displays page.
pub fn set_controls(id: &str, c: &Controls) {
    OPEN.with_borrow(|w| {
        let Some(ui) = w else { return };
        let model = ui.get_controls();
        if let Some(i) = model.iter().position(|row| row.id == id) {
            model.set_row_data(
                i,
                DisplayControls {
                    id: id.into(),
                    contrast: c.contrast.map_or(-1, |v| v as i32),
                    volume: c.volume.map_or(-1, |v| v as i32),
                },
            );
        }
    });
}

pub struct Preferences {
    pub linkable: bool,
    pub linked: bool,
    pub step: u32,
    pub invert_scroll: bool,
    pub osd_position: u32,
}

pub fn show(
    displays: Vec<DisplaySettings>,
    prefs: Preferences,
    on_step: impl Fn(u32) + 'static,
    on_osd_position: impl Fn(u32) + 'static,
    on_linked: impl Fn(bool) + 'static,
    on_display: impl Fn(usize, DisplaySettings) + 'static,
) {
    if let Some(open) = OPEN.with_borrow(|w| w.as_ref().map(ComponentHandle::clone_strong)) {
        open.window().set_minimized(false);
        window::focus(open.window());
        return;
    }
    // For what can be typed, and the names of cities and apps.
    platform::fonts::load();
    let ui = SettingsWindow::new().unwrap();
    let logo = logo();
    ui.set_logo(Image::from_rgba8(
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&logo, LOGO_SIZE, LOGO_SIZE),
    ));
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
    ui.set_autostart(platform::config::autostart());
    crate::ui::style(ui.global::<Style>());
    ui.on_check_updates(|| platform::open_url("https://github.com/AzuredBlue/dimly/releases"));
    let weak = ui.as_weak();
    ui.on_preset_added(move |v| edit_presets(&weak, |p| p.push(v as u32)));
    let weak = ui.as_weak();
    ui.on_preset_removed(move |i| {
        edit_presets(&weak, |p| {
            p.remove(i as usize);
        })
    });
    crate::with_app(|a| ui.set_presets(presets(&a.config.presets)));
    ui.set_invert_scroll(prefs.invert_scroll);
    ui.on_invert_scroll_toggled(|invert| {
        crate::with_app(|a| {
            a.config.invert_scroll = invert;
            a.config.save();
        });
    });
    ui.set_linkable(prefs.linkable);
    ui.set_linked(prefs.linked);
    ui.set_step(prefs.step as i32);
    ui.set_osd_position(prefs.osd_position as i32);
    ui.on_osd_position_changed(move |index| on_osd_position(index as u32));
    ui.on_step_changed(move |v| on_step(v as u32));
    ui.set_displays(ModelRc::new(VecModel::from(displays)));
    crate::with_app(|a| {
        let controls = a.entries.iter().map(|e| DisplayControls {
            id: e.id.as_str().into(),
            contrast: -1,
            volume: -1,
        });
        ui.set_controls(ModelRc::new(VecModel::from_iter(controls)));
    });
    ui.on_controls_requested(|| {
        crate::with_app(|a| {
            for e in a.entries.iter().filter(|e| e.controls) {
                e.worker.read_controls();
            }
        })
    });
    ui.on_control_changed(|id, code, value| {
        crate::with_app(|a| {
            if let Some(e) = a.entries.iter().find(|e| e.id == id.as_str()) {
                e.worker.set_control(code as u8, value as u32);
            }
        })
    });
    ui.on_autostart_toggled(platform::config::set_autostart);
    ui.on_linked_toggled(on_linked);
    ui.on_display_changed(move |i, d| on_display(i as usize, d));
    crate::idle::bind(&ui);
    crate::schedule::bind(&ui);
    crate::hotkeys::bind(&ui);
    crate::apps::bind(&ui);
    let weak = ui.as_weak();
    ui.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            // Slint does not notice that Plasma restored the window.
            ui.window().set_minimized(false);
            ui.window().set_minimized(true);
        }
    });
    ui.window().on_close_requested(|| {
        if let Some(ui) = OPEN.take() {
            crate::hotkeys::record(&ui, -1);
            crate::ui::trim_soon();
            slint::Timer::single_shot(Duration::ZERO, move || {
                drop(ui);
                #[cfg(feature = "trace")]
                crate::trace::event("settings dropped");
            });
        }
        CloseRequestResponse::HideWindow
    });
    // Set on the first event, once the native window exists.
    let mut icon = Icon::from_rgba(logo, LOGO_SIZE, LOGO_SIZE).ok();
    let weak = ui.as_weak();
    ui.on_caption_changed(move || weak.upgrade().iter().for_each(paint_caption));
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |w, event| {
        platform::hotkeys::seen(event);
        if let Some(icon) = icon.take() {
            window::prepare(w);
            window::set_taskbar_icon(w, icon);
            weak.upgrade().iter().for_each(paint_caption);
        }
        EventResult::Propagate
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

/// Gives the title bar the window's background colour.
fn paint_caption(ui: &SettingsWindow) {
    window::set_caption(ui.window(), ui.get_caption());
}

fn presets(values: &[u32]) -> ModelRc<i32> {
    ModelRc::new(VecModel::from_iter(values.iter().map(|&v| v as i32)))
}

fn edit_presets(ui: &slint::Weak<SettingsWindow>, edit: impl FnOnce(&mut Vec<u32>)) {
    let Some(ui) = ui.upgrade() else { return };
    crate::with_app(|a| {
        let p = &mut a.config.presets;
        edit(p);
        p.sort();
        p.dedup();
        p.truncate(config::MAX_PRESETS);
        ui.set_presets(presets(p));
        crate::hotkeys::presets_changed(&ui, &mut a.config);
        a.config.save();
    });
}

/// The logo's size, which Slint requests for the window icon.
const LOGO_SIZE: u32 = 64;

/// The app logo as RGBA bytes.
fn logo() -> Vec<u8> {
    crate::sun::sun(LOGO_SIZE as i32)
        .into_iter()
        .flat_map(|p| {
            let [b, g, r, a] = p.to_le_bytes();
            [r, g, b, a]
        })
        .collect()
}
