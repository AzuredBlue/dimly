//! KDE Plasma on Wayland. TODO(linux) marks what is not there yet.
pub mod apps;
pub mod config;
pub mod hotkeys;
pub mod idle;
pub mod time;
pub mod tray;
pub mod window;

use crate::cli::Launch;
use crate::display::Display;

/// Prepares the process. Returns false if Dimly is already running, after passing the launch on
/// to it.
pub fn start(_: &Launch, _: &[String]) -> bool {
    // TODO(linux): single instance.
    true
}

/// Starts receiving what needs the event loop.
pub fn listen() {}

/// The displays, and whether they are all there.
pub fn enumerate() -> (Vec<Display>, bool) {
    // TODO(linux): org.kde.ScreenBrightness.
    (Vec::new(), true)
}

pub fn turn_off_displays() {
    // TODO(linux): PowerDevil's Turn Off Screen.
}

pub fn accent() -> slint::Color {
    // TODO(linux): the portal's accent colour.
    slint::Color::from_rgb_u8(0x3d, 0xae, 0xe9)
}

/// Gives the heap's free pages back.
pub fn trim_memory() {
    unsafe { libc::malloc_trim(0) };
}

pub fn open_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Only Windows needs this.
pub fn attach_console() {}
