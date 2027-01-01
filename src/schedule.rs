//! Time-of-day brightness schedule: each point is reached at its time by a fade that ends there.
//! One one-shot timer runs at a time: for the next step of a fade, or for the next window.
use crate::config::{Point, SUNRISE, SUNSET, TRANSITIONS};
use crate::ui::{ScheduleSlider, ScheduleTime, SettingsWindow};
use crate::{App, shift, with_app};
use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::rc::Rc;
use std::time::Duration;

pub const MINUTE: i64 = 60_000;
pub const DAY: i64 = 24 * 60 * MINUTE;
/// How long it takes to get back to the schedule after a change to it.
const CATCH_UP: i64 = 2 * MINUTE;
/// The same after startup, sleep or a display change, when a monitor may have come up at any level.
const RESYNC: i64 = 3_000;
/// The shortest time between two writes of a fade.
const STEP: i64 = 3_000;

#[derive(Default)]
pub struct Scheduler {
    timer: Timer,
    fade: Option<Fade>,
    /// The settings window's cards.
    model: Option<Rc<VecModel<ScheduleTime>>>,
}

struct Fade {
    /// Time of the point being faded to, after which the next window is looked for.
    point: i64,
    end: i64,
    members: Vec<Member>,
    /// The linked slider's value once the fade is done.
    linked: Option<u32>,
}

struct Member {
    entry: usize,
    to: u32,
    /// When the fade of this display started and from what value; unset until it has been read.
    from: Option<(i64, u32)>,
    written: Option<u32>,
}

/// A schedule point resolved to a local date and time.
#[derive(Clone, Copy)]
struct Occurrence {
    index: usize,
    time: i64,
    window: i64,
}

impl App {
    /// Sets a flyout row for the user, whom the schedule then leaves alone until its next window.
    pub fn set_manual(&mut self, group: &[usize], value: u32) {
        let at = self.begin_manual();
        self.set_manual_at(group, value, at);
    }

    /// One gesture can affect several independent rows. Re-arm idle detection once.
    pub fn begin_manual(&mut self) -> i64 {
        self.reset_idle();
        self.end_app_hold();
        now()
    }

    pub fn set_manual_at(&mut self, group: &[usize], value: u32, now: i64) {
        for &i in group {
            self.entries[i].held_at = Some(now);
        }
        if let Some(fade) = &mut self.schedule.fade {
            fade.members.retain(|m| !group.contains(&m.entry));
            fade.linked = None;
        }
        self.set_group(group, value);
    }

    /// Takes back the displays the user moved, fading them to where the schedule has them now.
    pub fn resume_schedule(&mut self) {
        for e in &mut self.entries {
            e.held_at = None;
        }
        for (_, held_at) in self.known.values_mut() {
            *held_at = None;
        }
        self.reschedule();
    }

    /// Whether a display was moved since the schedule last set it, so it is left alone for now.
    pub fn off_schedule(&self) -> bool {
        if !self.config.schedule_on || self.config.schedule.is_empty() {
            return false;
        }
        let now = now();
        let (last, next) = self.around(now);
        let Some(current) = next.filter(|n| n.window <= now).or(last) else {
            return false;
        };
        let window = current.window;
        self.entries
            .iter()
            .any(|e| e.held_at.is_some_and(|t| t >= window))
    }

    /// Works out from the clock what the schedule should be doing now.
    pub fn reschedule(&mut self) {
        self.catch_up(CATCH_UP);
    }

    /// A clock or transition change affects both schedules. Changes to
    /// individual brightness points should leave the warmth timer alone.
    pub fn reschedule_all(&mut self) {
        #[cfg(target_os = "linux")]
        self.update_night_light();
        self.reschedule();
    }

    /// Like `reschedule`, but gets back to the schedule within seconds.
    pub fn resync(&mut self) {
        #[cfg(target_os = "linux")]
        self.update_night_light();
        self.catch_up(RESYNC);
    }

    fn catch_up(&mut self, within: i64) {
        self.schedule.fade = None;
        self.schedule.timer.stop();
        if !self.config.schedule_on || self.config.schedule.is_empty() {
            return;
        }
        let now = now();
        let (last, next) = self.around(now);
        if let Some(next) = next
            && next.window <= now
        {
            return self.fade_to(next, next.time.max(now + within));
        }
        if let Some(last) = last
            && next.is_none_or(|n| n.window > now + within)
        {
            self.fade_to(last, now + within);
        } else {
            self.arm(now);
        }
    }

    // Sunrise and sunset can cross fixed times. Resolve each day separately, then
    // order by the actual local instants. Fixed times win ties.
    fn around(&self, t: i64) -> (Option<Occurrence>, Option<Occurrence>) {
        let day = t.div_euclid(DAY);
        let mut events = Vec::new();
        for d in day - 3..=day + 3 {
            for (index, point) in self.config.schedule.iter().enumerate() {
                let time = match point.time {
                    SUNRISE | SUNSET => self.config.city.and_then(|c| c.local_time(d, point.time)),
                    m => Some(d * DAY + i64::from(m) * MINUTE),
                };
                if let Some(time) = time {
                    events.push((time, point.time, index));
                }
            }
        }
        events.sort_unstable();
        events.dedup_by_key(|e| e.0);
        let mut last = None;
        for (time, _, index) in events {
            let start = time - i64::from(self.config.transition) * MINUTE;
            let window = last.map_or(start, |p: Occurrence| p.time.max(start));
            let event = Occurrence {
                time,
                index,
                window,
            };
            if time > t {
                return (last, Some(event));
            }
            last = Some(event);
        }
        (last, None)
    }

    fn fade_to(&mut self, to: Occurrence, end: i64) {
        let window = to.window;
        let point = &self.config.schedule[to.index];
        let mut members = Vec::new();
        let mut linked = None;
        for group in self.groups() {
            let held = |&i: &usize| self.entries[i].held_at.is_some_and(|t| t >= window);
            if group.iter().any(held) {
                continue;
            }
            let value = point.value(if self.config.linked {
                "*"
            } else {
                &self.entries[group[0]].id
            });
            if group.len() > 1 {
                linked = Some(value);
            }
            for &i in &group {
                let offset = if group.len() > 1 {
                    self.prefs(i).offset
                } else {
                    0
                };
                members.push(Member {
                    entry: i,
                    to: shift(value, offset),
                    from: None,
                    written: None,
                });
            }
        }
        if members
            .iter()
            .all(|m| self.entries[m.entry].value == Some(m.to))
        {
            self.linked_value = linked.or(self.linked_value);
            return self.arm(to.time);
        }
        self.schedule.fade = Some(Fade {
            point: to.time,
            end,
            members,
            linked,
        });
        self.step();
    }

    /// Writes where the fade should be by now and waits for its next change.
    fn step(&mut self) {
        let Some(mut fade) = self.schedule.fade.take() else {
            return;
        };
        let now = now();
        let mut wake = fade.end;
        for m in &mut fade.members {
            if m.from.is_none()
                && let Some(value) = self.entries[m.entry].value
            {
                m.from = Some((now, value));
                m.written = Some(value);
            }
            // Each display fades from its own level, so linked ones that differ do not jump.
            let value = match m.from {
                _ if now >= fade.end => m.to,
                Some((start, from)) => {
                    let delta = m.to as i64 - from as i64;
                    let length = fade.end - start;
                    if delta != 0 {
                        // A short fade, as after waking, writes more often.
                        let step = (length / 10).clamp(100, STEP);
                        wake = wake.min(now + (length / delta.abs()).max(step));
                    }
                    // The clock may just have been set back.
                    (from as i64 + delta * (now - start).max(0) / length) as u32
                }
                None => {
                    wake = wake.min(now + ((fade.end - now) / 10).clamp(100, STEP));
                    continue;
                }
            };
            if m.written != Some(value) {
                m.written = Some(value);
                let i = m.entry;
                // Keep the wake-up level current without resending the idle cap.
                if self.idle.dimmed
                    && self.entries[i]
                        .value
                        .is_some_and(|v| self.output(i, v) == self.output(i, value))
                {
                    self.entries[i].value = Some(value);
                    if let Some(pending) = self.unsent.get_mut(&self.entries[i].id) {
                        *pending = value;
                    }
                } else {
                    self.set(i, value);
                }
            }
        }
        let mut members = fade.members.iter();
        if now >= fade.end || members.all(|m| m.from.is_some_and(|(_, from)| from == m.to)) {
            self.linked_value = fade.linked.or(self.linked_value);
            return self.arm(fade.point);
        }
        if fade.linked.is_some() {
            // The flyout then follows the displays.
            self.linked_value = None;
        }
        self.schedule.fade = Some(fade);
        self.start_timer(wake - now, || with_app(App::step));
    }

    /// Waits for the window of the first point after `t`.
    fn arm(&mut self, t: i64) {
        let Some(next) = self.around(t).1 else {
            // No solar event on the nearby dates. Try again tomorrow.
            let now = now();
            self.start_timer(DAY - now.rem_euclid(DAY), || with_app(App::reschedule));
            return;
        };
        self.start_timer(next.window - now(), move || with_app(|a| a.on_window(next)));
    }

    fn on_window(&mut self, next: Occurrence) {
        let now = now();
        if now < next.window {
            self.arm(next.time - 1);
        } else if now > next.time + MINUTE {
            // Slept or jumped past it.
            self.resync();
        } else {
            self.fade_to(next, next.time);
        }
    }

    fn start_timer(&mut self, ms: i64, f: impl FnMut() + 'static) {
        let ms = ms.max(0);
        #[cfg(feature = "trace")]
        let ms = ms / crate::trace::clock_scale();
        // Rounded up so it never fires before its time.
        let delay = Duration::from_millis(ms as u64 + 1);
        self.schedule.timer.start(TimerMode::SingleShot, delay, f);
    }

    /// The settings sliders of a point, as (label, display id).
    fn slots(&self) -> Vec<(SharedString, String)> {
        if self.config.linked {
            return vec![(SharedString::new(), "*".into())];
        }
        self.shown()
            .map(|i| (self.name(i).into(), self.entries[i].id.clone()))
            .collect()
    }

    fn cards(&self) -> Vec<ScheduleTime> {
        let slots = self.slots();
        self.config
            .schedule
            .iter()
            .map(|p| {
                let sliders: Vec<_> = slots
                    .iter()
                    .map(|(name, id)| ScheduleSlider {
                        name: name.clone(),
                        value: p.value(id) as i32,
                    })
                    .collect();
                ScheduleTime {
                    time: ((p.time / 30 + 2) % 50) as i32,
                    sliders: ModelRc::new(VecModel::from(sliders)),
                }
            })
            .collect()
    }

    /// After a change to the schedule or to the displays it covers.
    pub fn schedule_changed(&mut self) {
        self.refresh_schedule(CATCH_UP);
    }

    /// After the displays were enumerated again, as after waking.
    pub fn displays_changed(&mut self) {
        self.refresh_schedule(RESYNC);
    }

    fn refresh_schedule(&mut self, within: i64) {
        self.sort_schedule();
        if let Some(model) = &self.schedule.model {
            model.set_vec(self.cards());
        }
        self.catch_up(within);
    }

    /// Orders the points as they happen today, sunrise and sunset at the city's times (last
    /// without a city). Returns whether the order changed.
    fn sort_schedule(&mut self) -> bool {
        let day = now().div_euclid(DAY);
        let city = self.config.city;
        let key = move |p: &Point| {
            match p.time {
                SUNRISE | SUNSET => city.and_then(|c| c.local_time(day, p.time)),
                _ => None,
            }
            .unwrap_or(day * DAY + i64::from(p.time) * MINUTE)
        };
        let sorted = self.config.schedule.is_sorted_by_key(key);
        self.config.schedule.sort_by_key(key);
        !sorted
    }

    /// The first free half hour from `slot` on.
    fn free_time(&self, slot: u32, except: Option<usize>) -> u32 {
        (slot..slot + 48)
            .map(|s| s % 48 * 30)
            .find(|&time| {
                let mut points = self.config.schedule.iter().enumerate();
                !points.any(|(i, p)| p.time == time && Some(i) != except)
            })
            .unwrap_or(slot % 48 * 30)
    }

    fn add_time(&mut self) {
        if self
            .config
            .schedule
            .iter()
            .filter(|p| p.time < SUNRISE)
            .count()
            >= 48
        {
            return;
        }
        // An hour after the last one, or 8:00, at the current brightness so nothing changes yet.
        let slot = self
            .config
            .schedule
            .iter()
            .rfind(|p| p.time < SUNRISE)
            .map_or(16, |p| p.time / 30 + 2);
        let mut point = Point {
            time: self.free_time(slot, None),
            values: Vec::new(),
        };
        let shown: Vec<usize> = self.shown().collect();
        point.set("*", self.ready_value(&shown).unwrap_or(50));
        for i in shown {
            point.set(&self.entries[i].id, self.entries[i].value.unwrap_or(50));
        }
        self.config.schedule.push(point);
        self.config.save();
        self.schedule_changed();
    }

    fn set_time(&mut self, i: usize, slot: u32) {
        let time = if slot >= 48 {
            if self.config.schedule.iter().any(|p| p.time == slot * 30) {
                return self.schedule_changed();
            }
            slot * 30
        } else {
            self.free_time(slot, Some(i))
        };
        self.config.schedule[i].time = time;
        let moved = self.sort_schedule();
        self.config.save();
        // The cards are only rebuilt when needed, which would take the focus from the dropdown.
        if moved || time != slot * 30 {
            self.schedule_changed();
        } else {
            self.reschedule();
        }
    }
}

/// Fills the schedule section of the settings window and handles its changes.
pub fn bind(ui: &SettingsWindow) {
    crate::solar::bind(ui);
    #[cfg(target_os = "linux")]
    crate::night_light::bind_settings(ui);
    let mut times: Vec<SharedString> = (0..48)
        .map(|s| {
            let (h, m) = (s / 2, s % 2 * 30);
            let half = if h < 12 { "AM" } else { "PM" };
            format!("{}:{m:02} {half}", (h + 11) % 12 + 1).into()
        })
        .collect();
    times.insert(0, "Sunset".into());
    times.insert(0, "Sunrise".into());
    ui.set_times(ModelRc::new(VecModel::from(times)));
    let model = Rc::new(VecModel::default());
    ui.set_schedule(ModelRc::from(model.clone()));
    with_app(|a| {
        ui.set_schedule_on(a.config.schedule_on);
        let transition = TRANSITIONS.iter().position(|&t| t == a.config.transition);
        ui.set_transition(transition.unwrap_or(0) as i32);
        a.sort_schedule();
        model.set_vec(a.cards());
        a.schedule.model = Some(model);
    });
    ui.on_schedule_toggled(|on| {
        with_app(|a| {
            a.config.schedule_on = on;
            a.config.save();
            a.resume_schedule();
        })
    });
    ui.on_transition_selected(|i| {
        with_app(|a| {
            a.config.transition = TRANSITIONS[i as usize];
            a.config.save();
            a.reschedule_all();
        })
    });
    ui.on_time_added(|| with_app(App::add_time));
    ui.on_time_removed(|i| {
        with_app(|a| {
            a.config.schedule.remove(i as usize);
            a.config.save();
            a.schedule_changed();
        })
    });
    ui.on_time_selected(|i, slot| with_app(|a| a.set_time(i as usize, (slot as u32 + 48) % 50)));
    ui.on_value_set(|i, slider, value| {
        with_app(|a| {
            let (_, id) = a.slots().swap_remove(slider as usize);
            a.config.schedule[i as usize].set(&id, value as u32);
            a.config.save();
            a.reschedule();
        })
    });
}

/// Local wall clock time in milliseconds; midnights are multiples of `DAY`.
pub fn now() -> i64 {
    #[cfg(feature = "trace")]
    if let Some(t) = crate::trace::clock() {
        return t;
    }
    crate::platform::time::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_times_win_ties_with_the_sun() {
        crate::tests::start(&[]);
        with_app(|a| {
            let city = crate::solar::find("2950159").unwrap();
            let sunrise = city.local_time(20_625, SUNRISE).unwrap();
            let point = |time| Point {
                time,
                values: Vec::new(),
            };
            // The fixed time was added after sunrise.
            let fixed = (sunrise.rem_euclid(DAY) / MINUTE) as u32;
            a.config.city = Some(city);
            a.config.schedule = vec![point(SUNRISE), point(fixed)];
            let next = a.around(sunrise - 1).1.unwrap();
            assert_eq!((next.time, next.index), (sunrise, 1));
        });
    }
}
