//! Windows has no public Night Light setter. Only manage existing, decodable
//! CloudStore values. Keep registry work and Explorer's preview delay off the UI.
use super::{config, time};
use crate::night_light::{Change, Status, pace, toward};
use crate::schedule::{DAY, MINUTE};
use std::fs;
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use win_nightlight_lib::{
    ColorTemperature, ErrorKind, Nightlight, Schedule, ScheduleKind, TimeOfDay,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Values {
    temperature: ColorTemperature,
    scheduled: bool,
    active: bool,
}

impl Values {
    fn read(api: &Nightlight) -> Result<Self> {
        let settings = api.read_settings()?;
        let state = api.read_state()?;
        if !state.is_usable() || settings.is_previewing() {
            return Err("Windows Night Light unavailable or busy".into());
        }
        // We can only restore an explicit temperature.
        let kelvin = settings.color_temperature().ok_or("missing temperature")?;
        Ok(Self {
            temperature: ColorTemperature::new(kelvin.try_into()?)?,
            scheduled: settings.is_schedule_enabled(),
            active: state.is_active(),
        })
    }

    fn target(self, level: u32) -> Self {
        Self {
            temperature: if level == 0 {
                self.temperature
            } else {
                ColorTemperature::new(6500 - 45 * level.min(100) as u16).unwrap()
            },
            scheduled: false,
            active: level != 0,
        }
    }

    /// The warmth on screen.
    fn level(self) -> u32 {
        if !self.active {
            return 0;
        }
        (6500u32.saturating_sub(self.temperature.kelvin().into()) + 22).min(4500) / 45
    }

    // Only undo changes that still match one of our writes.
    fn restore(self, original: Self, ours: &[Self]) -> Self {
        Self {
            temperature: if ours.iter().any(|v| v.temperature == self.temperature) {
                original.temperature
            } else {
                self.temperature
            },
            scheduled: if ours.iter().any(|v| v.scheduled == self.scheduled) {
                original.scheduled
            } else {
                self.scheduled
            },
            active: if ours.iter().any(|v| v.active == self.active) {
                original.active
            } else {
                self.active
            },
        }
    }

    fn encode(self) -> [u8; 4] {
        let [lo, hi] = self.temperature.kelvin().to_le_bytes();
        [lo, hi, self.scheduled as u8, self.active as u8]
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        match *bytes {
            [lo, hi, scheduled @ 0..=1, active @ 0..=1] => Ok(Self {
                temperature: ColorTemperature::new(u16::from_le_bytes([lo, hi]))?,
                scheduled: scheduled != 0,
                active: active != 0,
            }),
            _ => Err("invalid Night Light backup".into()),
        }
    }
}

/// The settings from before Dimly, and what it wrote over them.
struct Backup {
    original: Values,
    /// The values before and after the last write, and when the original on/off state was seen, in
    /// milliseconds since 1970. None in older backups, which only have the original.
    ours: Option<([Values; 2], i64)>,
}

impl Backup {
    fn encode(original: Values, ours: [Values; 2], since: i64) -> Vec<u8> {
        let values = [original, ours[0], ours[1]].map(Values::encode).concat();
        [values.as_slice(), &since.to_le_bytes()].concat()
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let original = Values::decode(bytes.get(..4).unwrap_or_default())?;
        let ours = match bytes.len() {
            4 => None,
            20 => Some((
                [
                    Values::decode(&bytes[4..8])?,
                    Values::decode(&bytes[8..12])?,
                ],
                i64::from_le_bytes(bytes[12..].try_into()?),
            )),
            _ => return Err("invalid Night Light backup".into()),
        };
        Ok(Self { original, ours })
    }
}

fn millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn available() -> bool {
    Values::read(&Nightlight::new()).is_ok()
}

// A Windows manual override lasts until the next native transition. Keep it
// if Dimly ran only briefly, even if it disagrees with the schedule.
fn restore_active(original: bool, since: i64, now: i64, start: TimeOfDay, end: TimeOfDay) -> bool {
    let crossed = |t: TimeOfDay| {
        let offset = (60 * i64::from(t.hour()) + i64::from(t.minute())) * MINUTE;
        (now - offset).div_euclid(DAY) > (since - offset).div_euclid(DAY)
    };
    if start == end || !(crossed(start) || crossed(end)) {
        return original;
    }
    let minutes = now.rem_euclid(DAY) / MINUTE;
    TimeOfDay::new((minutes / 60) as u8, (minutes % 60) as u8)
        .unwrap()
        .is_within(start, end)
}

struct Saved {
    original: Values,
    last: Values,
    /// When the original on/off state was seen, in milliseconds since 1970.
    since: i64,
}

struct Session {
    api: Nightlight,
    saved: Option<Saved>,
    cleanup_preview: bool,
}

impl Session {
    /// The level now on screen, also before Dimly has set one.
    fn level(&self) -> Option<u32> {
        Values::read(&self.api).ok().map(Values::level)
    }

    fn apply(&mut self, level: Option<u32>, auto: bool) -> Result<Status> {
        let dir = config::dir();
        let path = dir.join("night-light.backup");
        let backup = if self.saved.is_none() {
            match fs::read(&path) {
                Ok(data) => Some(Backup::decode(&data)?),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if level.is_none() {
                        return Ok(Status::Applied);
                    }
                    None
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
        // A crash can strand the preview flag. Never clear another app's
        // preview on first use without a valid recovery file.
        if self.cleanup_preview || (backup.is_some() && self.api.read_settings()?.is_previewing()) {
            self.api.end_preview()?;
            self.cleanup_preview = false;
        } else if auto && self.saved.is_some() && self.api.read_settings()?.is_previewing() {
            // The strength slider in Windows Settings is being dragged.
            return Ok(Status::Changed);
        }
        let current = Values::read(&self.api)?;
        let now = millis(SystemTime::now());
        let saved = match &mut self.saved {
            Some(saved) => {
                if level.is_some() && current != saved.last {
                    if auto {
                        return Ok(Status::Changed);
                    }
                    // The user is back in Dimly. Take over, but restore the outside change later.
                    if current.active != saved.last.active {
                        saved.since = now;
                    }
                    saved.original = current.restore(saved.original, &[saved.last]);
                    saved.last = current;
                }
                saved
            }
            none => none.insert(match backup {
                Some(Backup {
                    original,
                    ours: Some((ours, since)),
                }) => Saved {
                    original: current.restore(original, &ours),
                    last: current,
                    since: if ours.iter().any(|v| v.active == current.active) {
                        since
                    } else {
                        now
                    },
                },
                Some(Backup {
                    original,
                    ours: None,
                }) => Saved {
                    original,
                    last: current,
                    // An older backup was written once, before the first change.
                    since: millis(path.metadata()?.modified()?),
                },
                None => Saved {
                    original: current,
                    last: current,
                    since: now,
                },
            }),
        };
        if let Some(level) = level {
            // Written first, so a crash at any point leaves values that are known to be Dimly's.
            let ours = [current, current.target(level)];
            fs::create_dir_all(&dir)?;
            let tmp = path.with_extension("tmp");
            fs::write(&tmp, Backup::encode(saved.original, ours, saved.since))?;
            fs::rename(tmp, &path)?;
        }
        let Saved {
            original,
            last,
            since,
        } = saved;
        let target = match level {
            Some(level) => current.target(level),
            None => {
                let mut target = current.restore(*original, &[*last]);
                if target.scheduled
                    && current.scheduled == last.scheduled
                    && current.active == last.active
                {
                    let settings = self.api.read_settings()?;
                    let (start, end) = match settings.schedule_kind() {
                        ScheduleKind::SunsetToSunrise => (settings.sunset(), settings.sunrise()),
                        ScheduleKind::SetHours => {
                            (settings.schedule_start(), settings.schedule_end())
                        }
                    };
                    if let Some(since) = time::to_local(*since) {
                        target.active =
                            restore_active(original.active, since, time::now(), start, end);
                    }
                }
                target
            }
        };
        // Track successful writes individually so a failure halfway through
        // can still give the schedule and temperature back to Windows.
        if current.scheduled != target.scheduled {
            self.api.update_settings(|settings| {
                settings.set_schedule(if !target.scheduled {
                    Schedule::Off
                } else {
                    match settings.schedule_kind() {
                        ScheduleKind::SunsetToSunrise => Schedule::SunsetToSunrise,
                        ScheduleKind::SetHours => Schedule::SetHours {
                            start: None,
                            end: None,
                        },
                    }
                });
            })?;
            last.scheduled = target.scheduled;
        }
        if !target.active && current.active {
            self.api.set_active(false)?;
            last.active = false;
        }
        if current.temperature != target.temperature {
            // Explorer may ignore temperature-only writes after a restart.
            // A short native preview makes the change visible while active.
            if let Err(e) = self.api.apply_color_temperature(target.temperature) {
                if e.kind() == ErrorKind::PreviewCleanup {
                    // The temperature write succeeded, but preview is still on.
                    last.temperature = target.temperature;
                    self.cleanup_preview = true;
                }
                return Err(e.into());
            }
            last.temperature = target.temperature;
        }
        if target.active && !current.active {
            self.api.set_active(true)?;
            last.active = true;
        }
        if level.is_none() {
            fs::remove_file(path)?;
            self.saved = None;
        }
        Ok(Status::Applied)
    }
}

/// Steps of a change made by the user. With the wait after each, they take the two seconds that
/// KWin also needs, which Windows would jump over.
const GLIDE_STEPS: u32 = 12;

/// A change on its way.
struct Glide {
    to: u32,
    step: u32,
    wait: Duration,
    auto: bool,
}

pub struct Controller {
    tx: Option<Sender<Change>>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Change>();
        let worker = thread::spawn(move || {
            let mut session = Session {
                api: Nightlight::new(),
                saved: None,
                cleanup_preview: false,
            };
            let mut status = Status::default();
            let mut glide: Option<Glide> = None;
            loop {
                let change = match &glide {
                    Some(glide) => match rx.recv_timeout(glide.wait) {
                        Ok(change) => Some(change),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    None => match rx.recv() {
                        Ok(change) => Some(change),
                        Err(_) => break,
                    },
                };
                // Each CloudStore write advances its timestamp by at least two
                // seconds. Sample continuous drags and skip stale positions.
                match change.map(|change| change.latest(&rx)) {
                    Some(Change::Set(None)) => glide = None,
                    Some(Change::Set(Some(to))) => {
                        let from = session.level().unwrap_or(to);
                        glide = Some(Glide {
                            to,
                            step: from.abs_diff(to).div_ceil(GLIDE_STEPS),
                            wait: Duration::ZERO,
                            auto: false,
                        });
                    }
                    Some(Change::Preview(to)) => {
                        glide = Some(Glide {
                            to,
                            step: 100,
                            wait: Duration::ZERO,
                            auto: false,
                        });
                    }
                    Some(Change::Auto { level, slowly }) => match &mut glide {
                        Some(glide) if !glide.auto => glide.to = level,
                        _ => {
                            glide = Some(Glide {
                                to: level,
                                step: if slowly { 1 } else { 100 },
                                wait: pace(),
                                auto: true,
                            });
                        }
                    },
                    None => {}
                }
                let auto = glide.as_ref().is_some_and(|g| g.auto);
                let level = glide.as_ref().map(|g| {
                    let from = session.level().unwrap_or(g.to);
                    toward(from, g.to, g.step.max(1))
                });
                let result = session.apply(level, auto);
                if let Err(e) = &result {
                    eprintln!("Night Light: {e}");
                    if level.is_some() {
                        let _ = session.apply(None, false);
                    }
                }
                let new = result.unwrap_or(Status::Failed);
                if new != Status::Applied || glide.as_ref().is_some_and(|g| level == Some(g.to)) {
                    glide = None;
                }
                if status != new {
                    status = new;
                    crate::defer(move || crate::night_light::report(status));
                }
                if level.is_some() {
                    thread::sleep(Duration::from_millis(120));
                }
            }
            if let Err(e) = session.apply(None, false) {
                eprintln!("Restoring Night Light: {e}");
            }
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    pub fn send(&self, change: Change) {
        let _ = self.tx.as_ref().unwrap().send(change);
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original() -> Values {
        Values {
            temperature: ColorTemperature::new(3400).unwrap(),
            scheduled: true,
            active: false,
        }
    }

    #[test]
    fn native_transitions_expire_manual_overrides_even_across_midnight() {
        let start = TimeOfDay::new(21, 0).unwrap();
        let end = TimeOfDay::new(7, 0).unwrap();
        let hour = 60 * MINUTE;
        let active = |on, from, to| restore_active(on, from * hour, to * hour, start, end);
        assert!(active(false, 15, 21));
        assert!(active(false, 15, 26));
        assert!(!active(true, 23, 31));
        assert!(!active(false, 22, 26));
        assert!(active(true, 10, 11));
        assert!(!active(true, 10, 58));
    }

    #[test]
    fn native_schedule_pauses_and_zero_turns_the_filter_off() {
        let start = original();
        let warm = start.target(50);
        assert!(warm.active);
        assert!(!warm.scheduled);
        assert_eq!(warm.temperature.kelvin(), 4250);
        assert_eq!(warm.target(100).temperature.kelvin(), 2000);
        let off = warm.target(0);
        assert!(!off.active);
        assert!(!off.scheduled);
        assert_eq!(off.temperature, warm.temperature);
        assert_eq!(off.restore(start, &[off]), start);
        assert_eq!((warm.level(), off.level()), (50, 0));
        for level in 0..=100 {
            assert_eq!(start.target(level).level(), level);
        }
    }

    #[test]
    fn recovery_keeps_what_was_changed_after_a_crash() {
        let start = original();
        let ours = [start.target(40), start.target(41)];
        let backup = Backup::decode(&Backup::encode(start, ours, 7)).unwrap();
        let (ours, since) = backup.ours.unwrap();
        assert_eq!((backup.original, since), (start, 7));
        // Before or after the last write, everything is still Dimly's.
        for current in ours {
            assert_eq!(current.restore(start, &ours), start);
        }
        let off = Values {
            active: false,
            ..ours[1]
        };
        let kept = Values {
            active: false,
            ..start
        };
        assert_eq!(off.restore(start, &ours), kept);
    }

    #[test]
    fn restore_keeps_external_edits_and_handles_partial_writes() {
        let start = original();
        let last = start.target(75);
        let external = Values {
            temperature: ColorTemperature::new(3100).unwrap(),
            ..last
        };
        assert_eq!(
            external.restore(start, &[last]),
            Values {
                temperature: external.temperature,
                ..start
            }
        );
        let partial = Values {
            scheduled: false,
            ..start
        };
        assert_eq!(partial.restore(start, &[partial]), start);
    }

    #[test]
    fn invalid_backups_are_never_applied() {
        let data = original().encode();
        let old = Backup::decode(&data).unwrap();
        assert_eq!(old.original, original());
        assert!(old.ours.is_none());
        assert!(Backup::decode(&data[..3]).is_err());
        assert!(Backup::decode(&[data, data].concat()).is_err());
        assert!(Values::decode(&[0, 0, 1, 0]).is_err());
        assert!(Values::decode(&[data[0], data[1], 2, 0]).is_err());
    }
}
