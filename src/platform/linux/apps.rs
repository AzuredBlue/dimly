/// Starts or stops reporting the app in front.
pub fn watch(_: bool) {
    // TODO(linux): org_kde_plasma_window_management.
}

/// The name and monitor of the app in front, or `None` if it leaves the hold as it is.
pub fn in_front() -> Option<Option<(String, String)>> {
    None
}

/// The apps with a window on the taskbar, other than Dimly.
pub fn running() -> Vec<String> {
    Vec::new()
}
