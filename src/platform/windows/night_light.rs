//! Windows has no public Night Light setter. Only manage existing, decodable
//! CloudStore values. Keep registry work and Explorer's preview delay off the UI.
use super::{config, time};
use crate::schedule::{DAY, MINUTE};
use std::fs;
use std::io;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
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

    // Only undo changes that still match our last write.
    fn restore(self, original: Self, last: Self) -> Self {
        Self {
            temperature: if self.temperature == last.temperature {
                original.temperature
            } else {
                self.temperature
            },
            scheduled: if self.scheduled == last.scheduled {
                original.scheduled
            } else {
                self.scheduled
            },
            active: if self.active == last.active {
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

struct Session {
    api: Nightlight,
    saved: Option<(Values, Values)>,
    cleanup_preview: bool,
}

impl Session {
    fn apply(&mut self, level: Option<u32>) -> Result<()> {
        let dir = config::dir();
        let path = dir.join("night-light.backup");
        let backup = if self.saved.is_none() {
            match fs::read(&path) {
                Ok(data) => Some(Values::decode(&data)?),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if level.is_none() {
                        return Ok(());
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
        }
        let current = Values::read(&self.api)?;
        if self.saved.is_none() {
            if backup.is_none() {
                fs::create_dir_all(&dir)?;
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, current.encode())?;
                fs::rename(tmp, &path)?;
            }
            self.saved = Some((backup.unwrap_or(current), current));
        }
        let (original, last) = self.saved.as_mut().unwrap();
        let target = match level {
            Some(level) => current.target(level),
            None => {
                let mut target = current.restore(*original, *last);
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
                    // The backup is written once, before the first change, and survives restarts.
                    let stamp = path
                        .metadata()?
                        .modified()?
                        .duration_since(std::time::UNIX_EPOCH)?;
                    if let Some(since) = time::to_local(stamp.as_millis() as i64) {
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
        Ok(())
    }
}

pub struct Controller {
    tx: Option<Sender<Option<u32>>>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut session = Session {
                api: Nightlight::new(),
                saved: None,
                cleanup_preview: false,
            };
            let mut failed = false;
            while let Ok(mut level) = rx.recv() {
                // Each CloudStore write advances its timestamp by at least two
                // seconds. Sample continuous drags and skip stale positions.
                for newer in rx.try_iter() {
                    level = newer;
                }
                let result = session.apply(level);
                if let Err(e) = &result {
                    eprintln!("Night Light: {e}");
                    if level.is_some() {
                        let _ = session.apply(None);
                    }
                }
                if failed != result.is_err() {
                    failed = result.is_err();
                    crate::defer(move || crate::night_light::report(failed));
                }
                if level.is_some() {
                    thread::sleep(Duration::from_millis(120));
                }
            }
            if let Err(e) = session.apply(None) {
                eprintln!("Restoring Night Light: {e}");
            }
        });
        Self {
            tx: Some(tx),
            worker: Some(worker),
        }
    }

    pub fn set(&self, level: Option<u32>) {
        let _ = self.tx.as_ref().unwrap().send(level);
    }

    pub fn preview(&self, level: u32) {
        self.set(Some(level));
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
        assert_eq!(off.restore(start, off), start);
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
            external.restore(start, last),
            Values {
                temperature: external.temperature,
                ..start
            }
        );
        let partial = Values {
            scheduled: false,
            ..start
        };
        assert_eq!(partial.restore(start, partial), start);
    }

    #[test]
    fn invalid_backups_are_never_applied() {
        let data = original().encode();
        assert_eq!(Values::decode(&data).unwrap(), original());
        assert!(Values::decode(&data[..3]).is_err());
        assert!(Values::decode(&[0, 0, 1, 0]).is_err());
        assert!(Values::decode(&[data[0], data[1], 2, 0]).is_err());
    }
}
