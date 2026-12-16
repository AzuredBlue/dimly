use slint::winit_030::winit;
use std::cell::Cell;

slint::include_modules!();

thread_local! {
    // The attributes hook runs while a component is constructed, before its title is known.
    static CREATING_FLYOUT: Cell<bool> = const { Cell::new(false) };
}

pub fn init() {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-software".into())
        .with_winit_window_attributes_hook(|a| {
            use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
            if !CREATING_FLYOUT.get() {
                return a;
            }
            // Shown without activation so it appears at once; activating it while the shell is
            // still handling the tray click can stall for ~100 ms, so it is activated afterwards.
            a.with_skip_taskbar(true)
                .with_resizable(false)
                .with_corner_preference(CornerPreference::Round)
                .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
                .with_active(false)
        })
        .select()
        .unwrap();
}

pub fn new_flyout() -> Flyout {
    CREATING_FLYOUT.set(true);
    let flyout = Flyout::new().unwrap();
    CREATING_FLYOUT.set(false);
    flyout
}
