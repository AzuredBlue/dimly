use slint::{ComponentHandle, PlatformError};
use std::cell::Cell;
use std::time::Duration;

slint::include_modules!();

/// How long nothing has to happen before memory is given back. On Linux, D-Bus calls still wake a
/// thread when their time limit of 5 seconds ends, which would bring parts of the program back.
const TRIM_AFTER: Duration = Duration::from_secs(if cfg!(target_os = "linux") { 6 } else { 3 });

thread_local! {
    // The attributes hook runs while a component is constructed, before its title is known.
    static CREATING_POPUP: Cell<bool> = const { Cell::new(false) };
    static TRIM: slint::Timer = slint::Timer::default();
}

/// Before the first `defer`, which needs the event loop to exist.
pub fn init() {
    crate::platform::fonts::init();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-software".into())
        .with_winit_window_attributes_hook(|a| {
            if !CREATING_POPUP.get() {
                return a;
            }
            crate::platform::window::popup_attributes(a)
        })
        .select()
        .unwrap();
}

pub fn new_popup<T: ComponentHandle>(new: fn() -> Result<T, PlatformError>) -> T {
    CREATING_POPUP.set(true);
    let ui = new().unwrap();
    CREATING_POPUP.set(false);
    ui
}

/// Applies the accent colour to a window's `Style`.
pub fn style(style: Style) {
    style.set_seed(crate::platform::accent());
}

/// Gives Dimly's memory pages back to the system once nothing is shown.
pub fn trim_soon() {
    TRIM.with(|t| {
        t.start(slint::TimerMode::SingleShot, TRIM_AFTER, || {
            if crate::flyout::is_open() || crate::osd::is_open() || crate::settings::is_open() {
                return;
            }
            crate::platform::trim_memory();
            #[cfg(feature = "trace")]
            crate::trace::event("trimmed");
        })
    });
}
