use crate::platform::Rect;

pub fn show() {
    // TODO(linux): StatusNotifierItem.
}

pub fn remove() {}

/// Where the tray icon is, which popups open near.
pub fn anchor() -> Option<Rect> {
    None
}
