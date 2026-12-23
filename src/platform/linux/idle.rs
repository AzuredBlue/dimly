use crate::App;

/// Stops waiting for the input that ends the dimming.
pub fn stop() {}

impl App {
    /// Dims the displays once there has been no input for the set time; from now on if `reset`.
    pub fn check_idle(&mut self, _reset: bool) {
        // TODO(linux): ext_idle_notifier_v1.
    }
}

pub fn playing() -> bool {
    // TODO(linux): MPRIS and audio streams.
    false
}
