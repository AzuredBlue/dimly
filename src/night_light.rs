//! A solar schedule for all outputs, independent of the monitor brightness points.
use crate::config::{Config, SUNRISE, SUNSET};
use crate::platform::night_light::Controller;
use crate::schedule::{DAY, MINUTE, now};
use crate::ui::{Flyout, SettingsWindow};
use crate::{App, with_app};
use slint::{ComponentHandle, Timer, TimerMode, Weak};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The wait between steps of one percentage point when catching up, as after startup or sleep.
const PACE: Duration = Duration::from_secs(1);

pub fn pace() -> Duration {
    #[cfg(feature = "trace")]
    if let Some(ms) = std::env::var("DIMLY_PACE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    PACE
}

/// A request to the platform's worker.
#[derive(Debug, PartialEq)]
pub enum Change {
    /// Made by the user in Dimly. None gives the system settings back.
    Set(Option<u32>),
    Preview(u32),
    /// Made by the schedule. Leaves the system settings alone once they were changed outside Dimly.
    Auto {
        level: u32,
        slowly: bool,
    },
}

impl Change {
    pub fn followed_by(self, newer: Self) -> Self {
        match (self, newer) {
            // A schedule step must not hide that the user asked for a change.
            (Self::Set(Some(_)) | Self::Preview(_), Self::Auto { level, .. }) => {
                Self::Set(Some(level))
            }
            (_, newer) => newer,
        }
    }

    /// Skips requests that newer ones replace.
    pub fn latest(self, rx: &Receiver<Self>) -> Self {
        rx.try_iter().fold(self, Self::followed_by)
    }
}

/// The next level on the way from one to another.
pub fn toward(from: u32, to: u32, step: u32) -> u32 {
    to.clamp(from.saturating_sub(step), from + step)
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Status {
    #[default]
    Applied,
    Failed,
    /// Paused, as the system settings were changed outside Dimly.
    Changed,
}

#[derive(PartialEq)]
enum Cause {
    Schedule,
    User,
    Drag,
}

#[derive(Default)]
pub struct NightLight {
    timer: Timer,
    finished: bool,
    checked_backup: bool,
    save_timer: Timer,
    controller: Option<Controller>,
    manual: Option<(i64, u32)>,
    held: bool,
    level: u32,
    status: Status,
    suspended: bool,
    flyout: Weak<Flyout>,
    settings: Weak<SettingsWindow>,
}

#[derive(Debug, PartialEq)]
struct Plan {
    level: u32,
    wake: i64,
    held: bool,
    manual: Option<(i64, u32)>,
}

/// Reconstruct the fade from wall time, including on startup or after sleep.
/// Look farther than a week at high latitudes where the previous sunset can be months ago.
fn plan(config: &Config, t: i64, manual: Option<(i64, u32)>) -> Plan {
    let day = t.div_euclid(DAY);
    let mut last = None;
    let mut next = None;
    for distance in 0..=185 {
        for d in [day - distance, day + distance] {
            for (slot, hour, level) in [(SUNRISE, 7, 0), (SUNSET, 19, config.warmth)] {
                let time = match config.city {
                    Some(city) => city.local_time(d, slot),
                    None => Some(d * DAY + hour * 60 * MINUTE),
                };
                if let Some(time) = time {
                    if time <= t {
                        last = last.max(Some((time, level)));
                    } else if next.is_none_or(|(n, _)| time < n) {
                        next = Some((time, level));
                    }
                }
            }
        }
        // UTC dates may land on the adjacent local day.
        if distance >= 2 && last.is_some() && next.is_some() {
            break;
        }
    }
    let (at, mut from) = last.unwrap_or((day * DAY, 0));
    let (end, to) = next.unwrap_or(((day + 1) * DAY, from));
    let length = i64::from(config.transition) * MINUTE;
    let start = at.max(end - length);
    let fading = t >= start;
    // Keep an override made during a fade through its endpoint. The next
    // fade starts at the user's actual level, even if it is already warmer.
    let manual = manual.filter(|(since, _)| *since >= at - length && *since <= t);
    let held = manual.is_some_and(|(since, _)| !fading || since >= start);
    if let Some((_, level)) = manual {
        from = level;
    }
    if held || !fading || from == to {
        return Plan {
            level: from,
            wake: if fading { end } else { start },
            held,
            manual,
        };
    }
    // Wake once per percentage point.
    let steps = i64::from(from.abs_diff(to));
    let done = (t - start) * steps / (end - start);
    let level = if to > from {
        from + done as u32
    } else {
        from - done as u32
    };
    let wake = start + ((done + 1) * (end - start) + steps - 1) / steps;
    Plan {
        level,
        wake,
        held: false,
        manual,
    }
}

impl App {
    pub fn update_night_light(&mut self) {
        self.apply_night_light(Cause::Schedule);
    }

    fn apply_night_light(&mut self, cause: Cause) {
        let night = &mut self.night;
        if night.finished {
            return;
        }
        let previous = night.level;
        night.timer.stop();
        let on = self.config.night_light;
        if on == Some(true) && self.config.schedule_night {
            let t = now();
            let p = plan(&self.config, t, night.manual);
            night.manual = p.manual;
            night.held = p.held;
            night.level = p.level;
            let ms = p.wake - t;
            #[cfg(feature = "trace")]
            let ms = ms / crate::trace::clock_scale();
            night.timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(ms as u64 + 1),
                || with_app(App::update_night_light),
            );
        } else {
            night.manual = None;
            night.held = false;
            night.level = if on == Some(true) {
                self.config.warmth
            } else {
                0
            };
        }
        #[cfg(feature = "trace")]
        let fake = std::env::var_os("DIMLY_FAKE_DISPLAYS").is_some();
        #[cfg(not(feature = "trace"))]
        let fake = false;
        let enabled = !cfg!(test) && !fake;
        let recover = enabled
            && on.is_none()
            && !night.checked_backup
            && crate::platform::config::dir()
                .join("night-light.backup")
                .is_file();
        night.checked_backup = true;
        if enabled && (on.is_some() || night.controller.is_some() || recover) {
            let controller = night.controller.get_or_insert_with(Controller::new);
            let level = night.level;
            if cause == Cause::Drag && on == Some(true) && !night.suspended {
                if previous != level {
                    controller.send(Change::Preview(level));
                }
            } else if cause == Cause::Schedule && on.is_some() {
                let slowly = on == Some(true) && self.config.transition > 0;
                controller.send(Change::Auto { level, slowly });
            } else {
                controller.send(Change::Set(on.map(|_| level)));
            }
        }
        self.show_night();
    }

    fn show_night(&self) {
        let night = &self.night;
        let state = self.config.night_light;
        if let Some(ui) = night.flyout.upgrade() {
            ui.set_manage_night(state.is_some());
            ui.set_night_on(state == Some(true));
            ui.set_night_held(night.held);
            ui.set_warmth(night.level as f32);
            ui.set_night_error(night.status == Status::Failed);
            ui.set_night_changed(night.status == Status::Changed);
            ui.set_night_suspended(night.suspended);
        }
        if let Some(ui) = night.settings.upgrade() {
            ui.set_manage_night(state.is_some());
            ui.set_schedule_night(self.config.schedule_night);
            ui.set_night_on(state == Some(true));
            ui.set_warmth(self.config.warmth as i32);
            ui.set_night_error(night.status == Status::Failed);
            ui.set_night_changed(night.status == Status::Changed);
            ui.set_night_suspended(night.suspended);
        }
    }

    fn set_target_warmth(&mut self, level: u32) {
        self.config.warmth = level;
        // Apply live, but avoid rewriting settings.txt for every pointer event.
        self.night
            .save_timer
            .start(TimerMode::SingleShot, Duration::from_millis(250), || {
                with_app(|a| a.config.save());
            });
        if !self.night.finished
            && !self.night.suspended
            && self.config.night_light.is_some()
            && (self.config.schedule_night || self.config.night_light == Some(false))
        {
            // Preview the full target even during daylight or with the tray
            // switch off. Replace the next schedule tick until editing settles.
            self.night.level = level;
            self.night.held = false;
            if let Some(controller) = &self.night.controller {
                controller.send(Change::Preview(level));
            }
            self.night
                .timer
                .start(TimerMode::SingleShot, Duration::from_millis(1500), || {
                    with_app(|a| a.apply_night_light(Cause::User))
                });
            self.show_night();
        } else {
            self.apply_night_light(Cause::Drag);
        }
    }

    pub fn finish_night_light(&mut self) {
        // WM_ENDSESSION may be the last chance to restore the system settings.
        self.night.finished = true;
        self.night.timer.stop();
        self.night.controller.take();
        if self.night.save_timer.running() {
            self.night.save_timer.stop();
            self.config.save();
        }
    }

    fn manage_night(&mut self, state: Option<bool>) {
        let resize = self.config.night_light.is_some() != state.is_some();
        self.config.night_light = state;
        self.config.save();
        self.apply_night_light(Cause::User);
        if resize && crate::flyout::is_open() {
            crate::flyout::reposition(crate::platform::tray::anchor());
        }
    }
}

#[cfg(target_os = "linux")]
pub fn suspended(paused: bool) {
    with_app(|a| {
        a.night.suspended = paused;
        a.show_night();
    });
}

pub fn report(status: Status) {
    with_app(|a| {
        a.night.status = status;
        a.show_night();
    });
}

pub fn bind_settings(ui: &SettingsWindow) {
    with_app(|a| {
        a.night.settings = ui.as_weak();
        ui.set_night_available(a.config.night_light.is_some());
        a.show_night();
    });
    if !ui.get_night_available() {
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            if crate::platform::night_light::available() {
                let _ = weak.upgrade_in_event_loop(|ui| ui.set_night_available(true));
            }
        });
    }
    ui.on_manage_night_toggled(|on| with_app(|a| a.manage_night(on.then_some(true))));
    ui.on_warmth_set(|level| with_app(|a| a.set_target_warmth(level as u32)));
    ui.on_schedule_night_toggled(|on| {
        with_app(|a| {
            a.config.schedule_night = on;
            a.config.save();
            a.apply_night_light(Cause::User);
        })
    });
}

pub fn bind_flyout(ui: &Flyout) {
    with_app(|a| {
        a.night.flyout = ui.as_weak();
        a.show_night();
    });
    ui.on_night_toggled(|on| with_app(|a| a.manage_night(Some(on))));
    ui.on_warmth_set(|level| {
        with_app(|a| {
            if !a.config.schedule_night {
                return a.set_target_warmth(level as u32);
            }
            a.night.manual = Some((now(), level as u32));
            a.apply_night_light(Cause::Drag);
        })
    });
    ui.on_resume_night(|| {
        with_app(|a| {
            a.night.manual = None;
            a.apply_night_light(Cause::User);
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const MORNING: i64 = 7 * 60 * MINUTE;
    const EVENING: i64 = 19 * 60 * MINUTE;

    fn config() -> Config {
        Config {
            warmth: 60,
            schedule_night: true,
            transition: 30,
            ..Default::default()
        }
    }

    #[test]
    fn reaches_both_targets_even_when_brightness_is_disabled() {
        let c = config();
        for (t, expected) in [
            (0, 60),
            (MORNING - 15 * MINUTE, 30),
            (MORNING, 0),
            (EVENING - 30 * MINUTE, 0),
            (EVENING - 15 * MINUTE, 30),
            (EVENING, 60),
        ] {
            let p = plan(&c, t, None);
            assert_eq!(p.level, expected);
            assert!(p.wake > t);
        }
        assert_eq!(plan(&c, MORNING, None).wake, EVENING - 30 * MINUTE);
    }

    #[test]
    fn solar_fade_tracks_the_selected_city() {
        crate::tests::set_time_zone();
        let city = crate::solar::find("2950159").unwrap();
        let c = Config {
            city: Some(city),
            ..config()
        };
        for day in [20_625, 20_808] {
            let sunset = city.local_time(day, SUNSET).unwrap();
            let sunrise = city.local_time(day, SUNRISE).unwrap();
            assert_eq!(plan(&c, sunrise, None).wake, sunset - 30 * MINUTE);
            assert_eq!(plan(&c, sunset - 15 * MINUTE, None).level, 30);
            assert_eq!(plan(&c, sunset, None).level, 60);
        }
    }

    #[test]
    fn manual_during_a_fade_holds_until_the_next_fade_then_eases_back() {
        let c = config();
        let manual = Some((EVENING - 5 * MINUTE, 40));
        let next = DAY + MORNING;
        for t in [EVENING - MINUTE, EVENING, DAY, next - 31 * MINUTE] {
            let p = plan(&c, t, manual);
            assert!(p.held);
            assert_eq!(p.level, 40);
        }
        let start = plan(&c, next - 30 * MINUTE, manual);
        assert!(!start.held);
        assert_eq!(start.level, 40);
        assert_eq!(plan(&c, next - 15 * MINUTE, start.manual).level, 20);
        assert_eq!(plan(&c, next, manual).manual, None);
        assert_eq!(plan(&c, next, manual).level, 0);
    }

    #[test]
    fn catching_up_takes_single_steps_and_ends_on_the_target() {
        assert_eq!(toward(0, 60, 1), 1);
        assert_eq!(toward(60, 0, 1), 59);
        assert_eq!(toward(50, 60, 100), 60);
        assert_eq!(toward(0, 0, 1), 0);
    }

    #[test]
    fn a_schedule_step_keeps_the_users_request() {
        let auto = || Change::Auto {
            level: 40,
            slowly: true,
        };
        for user in [Change::Set(Some(30)), Change::Preview(30)] {
            assert_eq!(user.followed_by(auto()), Change::Set(Some(40)));
        }
        assert_eq!(Change::Set(None).followed_by(auto()), auto());
        assert_eq!(auto().followed_by(Change::Set(None)), Change::Set(None));
    }

    #[test]
    fn a_new_target_keeps_the_tray_override() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.night.manual = Some((now(), 83));
            a.update_night_light();
        });
        let ui = SettingsWindow::new().unwrap();
        bind_settings(&ui);
        ui.invoke_warmth_set(35);
        with_app(|a| a.night.save_timer.stop());
        assert_eq!(with_app(|a| a.night.level), 35);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(2));
        assert_eq!(with_app(|a| a.night.level), 83);
        assert!(with_app(|a| a.night.held));
    }

    #[test]
    fn target_preview_restarts_and_returns_to_off() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(false);
            a.update_night_light();
        });
        let ui = SettingsWindow::new().unwrap();
        bind_settings(&ui);
        for level in [35, 75] {
            ui.invoke_warmth_set(level);
            with_app(|a| a.night.save_timer.stop());
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            assert_eq!(with_app(|a| a.night.level), level as u32);
            assert!(!ui.get_night_on());
        }
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        assert_eq!(with_app(|a| a.night.level), 0);
        assert_eq!(ui.get_warmth(), 75);
    }

    #[test]
    fn flyout_override_and_resume_keep_the_same_compact_row() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.update_night_light();
        });
        let ui = Flyout::new().unwrap();
        let base = ui.get_flyout_height();
        bind_flyout(&ui);
        assert_eq!(ui.get_flyout_height(), base + 52.);
        ui.invoke_warmth_set(83);
        assert!(ui.get_night_held());
        assert_eq!(ui.get_warmth(), 83.);
        ui.invoke_resume_night();
        assert!(!ui.get_night_held());
        assert_eq!(with_app(|a| a.config.warmth), 60);
        ui.set_night_on(false);
        assert_eq!(ui.get_flyout_height(), base + 52.);
        assert_eq!(ui.get_flyout_width(), 320.);
    }

    #[test]
    fn tray_wheel_uses_the_configured_direction_and_step() {
        use slint::platform::WindowEvent;
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.night.manual = Some((now(), 50));
            a.update_night_light();
        });
        let ui = Flyout::new().unwrap();
        bind_flyout(&ui);
        ui.set_step(-5);
        ui.show().unwrap();
        let position = slint::LogicalPosition::new(200., ui.get_flyout_height() - 32.);
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: 60.,
        });
        assert_eq!(ui.get_warmth(), 45.);
        assert_eq!(with_app(|a| a.config.warmth), 60);
        assert!(ui.get_night_held());
    }

    #[test]
    fn manual_mode_cancels_the_fade_and_uses_the_saved_target() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.night.manual = Some((now(), 83));
            a.update_night_light();
            assert!(a.night.timer.running());

            a.config.schedule_night = false;
            a.update_night_light();
            assert!(!a.night.timer.running());
            assert!(!a.night.held);
            assert_eq!(a.night.manual, None);
            assert_eq!(a.night.level, 60);

            a.config.night_light = Some(false);
            a.update_night_light();
            assert_eq!(a.night.level, 0);
            a.config.night_light = Some(true);
            a.update_night_light();
            assert_eq!(a.night.level, 60);
            a.config.schedule_night = true;
            a.update_night_light();
            assert!(a.night.timer.running());
        });
    }

    #[test]
    fn brightness_edits_leave_warmth_alone_but_clock_changes_resync_it() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.night.manual = Some((now(), 83));
            a.resync();
            assert!(a.night.held);
            assert!(a.night.timer.running());

            // Stop the timer so an unnecessary restart is observable.
            a.night.timer.stop();
            a.resume_schedule();
            a.schedule_changed();
            a.displays_changed();
            assert!(!a.night.timer.running());
            assert_eq!(a.night.level, 83);

            a.reschedule_all();
            assert!(a.night.timer.running());
            assert!(a.night.held);
            assert_eq!(a.night.level, 83);
        });
    }

    #[test]
    fn queued_clock_change_cannot_restart_a_fade_after_sign_out() {
        i_slint_backend_testing::init_no_event_loop();
        crate::tests::start(&[]);
        with_app(|a| {
            a.config = config();
            a.config.night_light = Some(true);
            a.update_night_light();
            assert!(a.night.timer.running());
            a.finish_night_light();
            a.reschedule_all();
            assert!(!a.night.timer.running());
        });
    }

    #[test]
    fn instant_and_zero_warmth_have_no_intermediate_steps() {
        let mut c = config();
        c.transition = 0;
        assert_eq!(plan(&c, EVENING - 1, None).wake, EVENING);
        assert_eq!(plan(&c, EVENING, Some((EVENING - 1, 25))).level, 60);
        c.warmth = 0;
        c.transition = 60;
        assert_eq!(plan(&c, EVENING - 1, None).wake, EVENING);
    }
}
