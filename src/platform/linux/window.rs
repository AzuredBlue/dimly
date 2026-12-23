//! What Slint does not do for windows. Positions are in KWin's logical coordinates.
use crate::platform::Rect;
use slint::winit_030::winit;
use slint::winit_030::winit::window::{Icon, WindowAttributes};
use slint::{ComponentHandle, PhysicalPosition};

pub fn popup_attributes(a: WindowAttributes) -> WindowAttributes {
    a.with_resizable(false)
}

/// The place of an open popup.
pub struct Popup;

impl Popup {
    pub fn place<T: ComponentHandle>(_: &T, _: PhysicalPosition) -> Self {
        // TODO(linux): org_kde_plasma_shell.
        Self
    }

    /// Without the slide: KWin animates popups itself.
    pub fn slide<T: ComponentHandle>(ui: &T, position: PhysicalPosition, _: (i32, i32)) -> Self {
        Self::place(ui, position)
    }

    pub fn on_event(&self, _: &slint::Window, _: &winit::event::WindowEvent) {}

    /// Moves the popup; Slint resizes it.
    pub fn resize(&self, _: &slint::Window, _: PhysicalPosition, _: f32, _: f32) {}

    pub fn stop(&self) {}
}

/// The work area of the output holding the tray icon, and the scale of its units.
pub fn work_area(_: Option<Rect>) -> (Rect, f32) {
    // TODO(linux): Plasma's StrutManager.
    let area = Rect {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 720,
    };
    (area, 1.0)
}

/// KWin gives new windows the focus.
pub fn activate(_: &slint::Window) {}

/// Makes a shown window take neither focus nor clicks.
pub fn pass_through(_: &slint::Window) {}

/// The overlay's layer keeps it on top.
pub fn raise(_: &slint::Window) {}

/// The taskbar takes the icon from the desktop file.
pub fn set_taskbar_icon(_: &slint::Window, _: Icon) {}

/// KWin colours title bars.
pub fn set_caption(_: &slint::Window, _: slint::Color) {}
