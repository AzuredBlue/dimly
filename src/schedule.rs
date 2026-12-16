//! Time-of-day brightness schedule: each point is reached at its time by a fade that ends there.
//! One one-shot timer runs at a time: for the next step of a fade, or for the next window.
use crate::config::{Point, TRANSITIONS};
use crate::ui::{ScheduleSlider, ScheduleTime, SettingsWindow};
use crate::{App, shift, with_app};
use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Time::SystemTimeToFileTime;

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
/// How long it takes to get back to the schedule after startup, sleep or a change to it.
const CATCH_UP: i64 = 2 * MINUTE;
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

/// One point on one day. `number` counts the points of all days in order.
#[derive(Clone, Copy)]
struct Occurrence {
    number: i64,
    time: i64,
    window: i64,
}

impl App {
    /// Sets a flyout row for the user, whom the schedule then leaves alone until its next window.
    pub fn set_manual(&mut self, group: &[usize], value: u32) {
        let now = now();
        for &i in group {
            self.entries[i].held_at = Some(now);
        }
        if let Some(fade) = &mut self.schedule.fade {
            fade.members.retain(|m| !group.contains(&m.entry));
            fade.linked = None;
        }
        self.set_group(group, value);
    }

    /// Works out from the clock what the schedule should be doing now.
    pub fn reschedule(&mut self) {
        self.schedule.fade = None;
        self.schedule.timer.stop();
        if !self.config.schedule_on || self.config.schedule.is_empty() {
            return;
        }
        let now = now();
        let next = self.after(now);
        if next.window <= now {
            // Never less than the catch-up time, so a fade that is nearly due is not squeezed.
            return self.fade_to(next, next.time.max(now + CATCH_UP));
        }
        let last = self.occurrence(next.number - 1);
        if next.window > now + CATCH_UP {
            self.fade_to(last, now + CATCH_UP);
        } else {
            // The next window starts first and fades from here.
            self.arm(last.time);
        }
    }

    fn occurrence(&self, number: i64) -> Occurrence {
        let points = &self.config.schedule;
        let time = |n: i64| {
            let count = points.len() as i64;
            n.div_euclid(count) * DAY + points[n.rem_euclid(count) as usize].time as i64 * MINUTE
        };
        let transition = self.config.transition as i64 * MINUTE;
        Occurrence {
            number,
            time: time(number),
            window: (time(number) - transition).max(time(number - 1)),
        }
    }

    /// The first point later than `t`.
    fn after(&self, t: i64) -> Occurrence {
        let mut number = t.div_euclid(DAY) * self.config.schedule.len() as i64;
        while self.occurrence(number).time <= t {
            number += 1;
        }
        self.occurrence(number)
    }

    fn fade_to(&mut self, to: Occurrence, end: i64) {
        let now = now();
        let next = self.after(now);
        let window = if next.window <= now {
            next.window
        } else {
            self.occurrence(next.number - 1).window
        };
        let count = self.config.schedule.len() as i64;
        let point = &self.config.schedule[to.number.rem_euclid(count) as usize];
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
                        wake = wake.min(now + (length / delta.abs()).max(STEP));
                    }
                    (from as i64 + delta * (now - start) / length) as u32
                }
                None => {
                    wake = wake.min(now + STEP);
                    continue;
                }
            };
            if m.written != Some(value) {
                m.written = Some(value);
                self.set(m.entry, value);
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
        let next = self.after(t);
        self.start_timer(next.window - now(), move || with_app(|a| a.on_window(next)));
    }

    fn on_window(&mut self, next: Occurrence) {
        let now = now();
        if now < next.window {
            self.arm(next.time - 1);
        } else if now > next.time + MINUTE {
            // Slept or jumped past it.
            self.reschedule();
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
        (0..self.entries.len())
            .filter(|&i| !self.prefs(i).hidden)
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
                    time: (p.time / 30) as i32,
                    sliders: ModelRc::new(VecModel::from(sliders)),
                }
            })
            .collect()
    }

    /// After a change to the schedule or to the displays it covers.
    pub fn schedule_changed(&mut self) {
        if let Some(model) = &self.schedule.model {
            model.set_vec(self.cards());
        }
        self.reschedule();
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
        if self.config.schedule.len() >= 48 {
            return;
        }
        // An hour after the last one, or 8:00, at the current brightness so nothing changes yet.
        let slot = self.config.schedule.last().map_or(16, |p| p.time / 30 + 2);
        let mut point = Point {
            time: self.free_time(slot, None),
            values: Vec::new(),
        };
        let shown: Vec<usize> = (0..self.entries.len())
            .filter(|&i| !self.prefs(i).hidden)
            .collect();
        let row = self.row(&shown);
        point.set("*", if row.ready { row.value as u32 } else { 50 });
        for i in shown {
            point.set(&self.entries[i].id, self.entries[i].value.unwrap_or(50));
        }
        self.config.schedule.push(point);
        self.config.schedule.sort_by_key(|p| p.time);
        self.config.save();
        self.schedule_changed();
    }

    fn set_time(&mut self, i: usize, slot: u32) {
        let time = self.free_time(slot, Some(i));
        self.config.schedule[i].time = time;
        let sorted = self.config.schedule.is_sorted_by_key(|p| p.time);
        self.config.schedule.sort_by_key(|p| p.time);
        self.config.save();
        // The cards are only rebuilt when needed, which would take the focus from the dropdown.
        if !sorted || time != slot * 30 {
            self.schedule_changed();
        } else {
            self.reschedule();
        }
    }
}

/// Fills the schedule section of the settings window and handles its changes.
pub fn bind(ui: &SettingsWindow) {
    let times: Vec<SharedString> = (0..48)
        .map(|s| {
            let (h, m) = (s / 2, s % 2 * 30);
            let half = if h < 12 { "AM" } else { "PM" };
            format!("{}:{m:02} {half}", (h + 11) % 12 + 1).into()
        })
        .collect();
    ui.set_times(ModelRc::new(VecModel::from(times)));
    let model = Rc::new(VecModel::default());
    ui.set_schedule(ModelRc::from(model.clone()));
    with_app(|a| {
        ui.set_schedule_on(a.config.schedule_on);
        let transition = TRANSITIONS.iter().position(|&t| t == a.config.transition);
        ui.set_transition(transition.unwrap_or(0) as i32);
        model.set_vec(a.cards());
        a.schedule.model = Some(model);
    });
    ui.on_schedule_toggled(|on| {
        with_app(|a| {
            a.config.schedule_on = on;
            a.config.save();
            for e in &mut a.entries {
                e.held_at = None;
            }
            a.reschedule();
        })
    });
    ui.on_transition_selected(|i| {
        with_app(|a| {
            a.config.transition = TRANSITIONS[i as usize];
            a.config.save();
            a.reschedule();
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
    ui.on_time_selected(|i, slot| with_app(|a| a.set_time(i as usize, slot as u32)));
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
fn now() -> i64 {
    #[cfg(feature = "trace")]
    if let Some(t) = crate::trace::clock() {
        return t;
    }
    let mut t = FILETIME::default();
    let _ = unsafe { SystemTimeToFileTime(&GetLocalTime(), &mut t) };
    ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) / 10_000
}
