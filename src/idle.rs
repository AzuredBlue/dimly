use crate::{App, defer, platform, with_app};
use slint::Timer;

#[derive(Default)]
pub struct Idle {
    pub timer: Timer,
    pub generation: u64,
    pub dimmed: bool,
}

impl App {
    pub fn reset_idle(&mut self) {
        self.idle.generation += 1;
        self.idle.timer.stop();
        if self.idle.dimmed {
            platform::idle::stop();
            self.dim(false);
        }
        if self.config.idle_on {
            self.check_idle(true);
        }
    }

    pub fn dim(&mut self, on: bool) {
        self.idle.dimmed = on;
        for i in 0..self.entries.len() {
            if let Some(value) = self.entries[i].value
                && !self.prefs(i).hidden
                && self.held(i).unwrap_or(value) > self.config.idle_level
            {
                self.set(i, value);
            }
        }
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("dimmed {on}"));
    }

    // Keep scheduled slider values separate from the temporary hardware cap.
    pub fn output(&self, i: usize, value: u32) -> u32 {
        let p = self.prefs(i);
        let value = self.held(i).unwrap_or(value);
        let v = if self.idle.dimmed && !p.hidden {
            value.min(self.config.idle_level)
        } else {
            value
        };
        p.monitor_value(v)
    }
}

pub fn bind(ui: &crate::ui::SettingsWindow) {
    with_app(|a| {
        ui.set_idle_on(a.config.idle_on);
        ui.set_idle_minutes(a.config.idle_minutes as i32);
        ui.set_idle_level(a.config.idle_level as i32);
    });
    ui.on_idle_changed(|on, minutes, level| {
        with_app(|a| {
            if a.idle.dimmed {
                a.reset_idle();
            }
            a.config.idle_on = on;
            a.config.idle_minutes = minutes.clamp(1, 120) as u32;
            a.config.idle_level = level.clamp(0, 100) as u32;
            a.config.save();
            a.reset_idle();
            if !on {
                platform::idle::stop();
            }
        })
    });
}

#[cfg(feature = "trace")]
pub fn testing() -> bool {
    std::env::var_os("DIMLY_FAKE_DISPLAYS").is_some()
        && std::env::var_os("DIMLY_TEST_IDLE").is_some()
}

/// Dims with `dim` unless something is playing.
pub fn idled(generation: u64, dim: impl FnOnce(&mut App) + Send + 'static) {
    std::thread::spawn(move || {
        let active = playing();
        defer(move || {
            with_app(|a| {
                if a.idle.generation != generation {
                    return;
                }
                #[cfg(feature = "trace")]
                crate::trace::event(&format!("playback {active}"));
                if active {
                    a.reset_idle();
                } else {
                    dim(a);
                }
            })
        });
    });
}

/// Whether something is playing, which puts the dimming off.
fn playing() -> bool {
    #[cfg(feature = "trace")]
    if testing()
        && let Ok(mock) = std::env::var("DIMLY_TEST_PLAYBACK")
    {
        return mock == "1";
    }
    platform::idle::playing()
}
