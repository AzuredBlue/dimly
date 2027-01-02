//! Preview slider changes over D-Bus. Commit the settled level in KWin's
//! constant mode and keep the original keys across crashes.
use super::{bus, config};
use crate::night_light::{Change, Status, pace, toward};
use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use zbus::zvariant::OwnedValue;

const NIGHT: bus::Object = (
    "org.kde.KWin",
    "/org/kde/KWin/NightLight",
    "org.kde.KWin.NightLight",
);
const KEYS: [&str; 3] = ["NightTemperature", "Mode", "Active"];

pub struct Controller {
    tx: Option<Sender<Change>>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    pub fn new() -> Self {
        watch();
        let (tx, rx) = mpsc::channel::<Change>();
        let worker = thread::spawn(move || {
            let mut session = Session::default();
            let mut status = Status::default();
            let mut previewing = false;
            let mut pending = None;
            // Where the schedule is still slowly heading.
            let mut easing = None;
            loop {
                let change = match (pending.take(), easing.take()) {
                    (Some(change), _) => change,
                    (None, Some(level)) => match rx.recv_timeout(pace()) {
                        Ok(change) => change,
                        Err(RecvTimeoutError::Timeout) => Change::Auto {
                            level,
                            slowly: true,
                        },
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    (None, None) => match rx.recv() {
                        Ok(change) => change,
                        Err(_) => break,
                    },
                };
                // Don't replay stale pointer positions if KWin was busy.
                let change = change.latest(&rx);
                let auto = matches!(change, Change::Auto { .. });
                let requested = match change {
                    Change::Set(level) => level,
                    Change::Auto { level, slowly } => {
                        let next = if slowly {
                            toward(session.level().unwrap_or(level), level, 1)
                        } else {
                            level
                        };
                        easing = (next != level).then_some(level);
                        Some(next)
                    }
                    Change::Preview(level) => {
                        if session.original.is_some()
                            && bus::call(NIGHT, "preview", &temperature(level)).is_ok()
                        {
                            previewing = true;
                        }
                        // Sample continuous drags without restarting KWin's
                        // animation on every pointer event.
                        std::thread::sleep(Duration::from_millis(50));
                        match rx.recv_timeout(Duration::from_millis(70)) {
                            Ok(next) => {
                                // Process this request along with any newer ones.
                                pending = Some(Change::Preview(level).followed_by(next));
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => Some(level),
                        }
                    }
                };
                let result = session.apply(requested, auto);
                if let Err(error) = &result {
                    eprintln!("Night Light: {error}");
                    if requested.is_some()
                        && let Err(error) = session.restore()
                    {
                        eprintln!("Restoring Night Light: {error}");
                    }
                }
                if previewing {
                    // Let KWin finish its fast adjustment before stopPreview
                    // returns to the slower normal transition.
                    if result.is_ok() && requested.is_some() {
                        pending = rx.recv_timeout(Duration::from_millis(450)).ok();
                    }
                    if !matches!(pending, Some(Change::Preview(_))) {
                        let _ = bus::call(NIGHT, "stopPreview", &());
                        previewing = false;
                    }
                }
                let new = result.unwrap_or(Status::Failed);
                if new != Status::Applied {
                    easing = None;
                }
                if status != new {
                    status = new;
                    crate::defer(move || crate::night_light::report(status));
                }
            }
            if previewing {
                let _ = bus::call(NIGHT, "stopPreview", &());
            }
            if let Err(error) = session.restore() {
                eprintln!("Restoring Night Light: {error}");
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

fn tool(program: &str, key: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(["--file", "kwinrc", "--group", "NightColor", "--key", key]);
    cmd
}

fn read(key: &str) -> io::Result<String> {
    let out = tool("kreadconfig6", key).output()?;
    if !out.status.success() {
        return Err(io::Error::other("cannot read kwinrc"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn write(key: &str, value: &str) -> io::Result<()> {
    let mut cmd = tool("kwriteconfig6", key);
    cmd.arg("--notify");
    if value.is_empty() {
        cmd.arg("--delete");
    } else {
        cmd.arg("--").arg(value);
    }
    if !cmd.status()?.success() {
        return Err(io::Error::other("cannot write kwinrc"));
    }
    Ok(())
}

type Values = [String; 3];

/// The settings from before Dimly, and what it last wrote and was about to write over them.
struct Backup {
    original: Values,
    /// None in older backups, which only have the original.
    ours: Option<[Values; 2]>,
}

impl Backup {
    fn path() -> PathBuf {
        config::dir().join("night-light.backup")
    }

    fn load() -> io::Result<Option<Self>> {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => Self::parse(&text).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn parse(text: &str) -> io::Result<Self> {
        let fields: Vec<_> = text.split('\t').map(String::from).collect();
        let values = |i: usize| -> Values { std::array::from_fn(|k| fields[3 * i + k].clone()) };
        let ours = match fields.len() {
            3 => None,
            9 => Some([values(1), values(2)]),
            _ => return Err(io::Error::other("invalid Night Light backup")),
        };
        Ok(Self {
            original: values(0),
            ours,
        })
    }

    fn save(&self) -> io::Result<()> {
        let path = Self::path();
        std::fs::create_dir_all(config::dir())?;
        let tmp = path.with_extension("tmp");
        let mut fields = self.original.to_vec();
        fields.extend(self.ours.iter().flatten().flatten().cloned());
        std::fs::write(&tmp, fields.join("\t"))?;
        std::fs::rename(tmp, path)
    }

    /// What to restore, given the settings now: those Dimly did not write were changed since by
    /// the user, and are kept.
    fn merge(self, current: &Values) -> Values {
        let mut original = self.original;
        for i in 0..KEYS.len() {
            if let Some(ours) = &self.ours
                && ours.iter().all(|values| values[i] != current[i])
            {
                original[i].clone_from(&current[i]);
            }
        }
        original
    }
}

fn read_all() -> io::Result<Values> {
    Ok([read(KEYS[0])?, read(KEYS[1])?, read(KEYS[2])?])
}

fn temperature(level: u32) -> u32 {
    6500 - 45 * level
}

fn settings(level: u32) -> [String; 3] {
    [
        temperature(level).to_string(),
        "Constant".into(),
        (level != 0).to_string(),
    ]
}

fn level(temperature: u32) -> u32 {
    (6500u32.saturating_sub(temperature) + 22).min(4500) / 45
}

// Only subscribe once Dimly is asked to manage Night Light. A lock may
// belong to a game, a color-sensitive app or Plasma's own shortcut.
fn watch() {
    let properties = (NIGHT.0, NIGHT.1, "org.freedesktop.DBus.Properties");
    bus::listen(bus::signal(properties, "PropertiesChanged"), |message| {
        type Changes = (String, HashMap<String, OwnedValue>, Vec<String>);
        if let Ok((interface, mut values, _)) = bus::read::<Changes>(&message)
            && interface == NIGHT.2
            && let Some(value) = values.remove("inhibited")
            && let Ok(paused) = bool::try_from(value)
        {
            crate::night_light::suspended(paused);
        }
    });
    bus::listen(bus::owner_changed(NIGHT.2), |message| {
        if let Ok((_, _, owner)) = bus::read::<(String, String, String)>(&message)
            && !owner.is_empty()
        {
            std::thread::spawn(|| {
                let paused = bus::get::<bool>(NIGHT, "inhibited").unwrap_or(false);
                crate::defer(move || {
                    crate::night_light::suspended(paused);
                    crate::with_app(crate::App::update_night_light);
                });
            });
        }
    });
}

pub fn available() -> bool {
    bus::get::<bool>(NIGHT, "available").unwrap_or(false)
}

#[derive(Default)]
struct Session {
    original: Option<Values>,
    // Track successful writes individually. A failed operation may have
    // changed only one of the three keys, including during restoration.
    expected: Values,
    /// The last level applied.
    level: Option<u32>,
}

impl Session {
    /// The level now on screen, also before Dimly has set one.
    fn level(&self) -> Option<u32> {
        self.level.or_else(|| {
            let now = bus::get::<u32>(NIGHT, "currentTemperature").ok()?;
            Some(level(now))
        })
    }

    fn apply(&mut self, level: Option<u32>, auto: bool) -> io::Result<Status> {
        let Some(level) = level else {
            self.restore()?;
            return Ok(Status::Applied);
        };
        if self.original.is_none() && !available() {
            return Err(io::Error::other("KWin Night Light unavailable"));
        }
        let current = read_all()?;
        let original = match self.original.take() {
            Some(original) if current == self.expected => original,
            Some(original) if auto => {
                self.original = Some(original);
                return Ok(Status::Changed);
            }
            // The user is back in Dimly. Take over, but restore the outside change later.
            Some(original) => Backup {
                original,
                ours: Some([self.expected.clone(), self.expected.clone()]),
            }
            .merge(&current),
            None => {
                let paused = bus::get::<bool>(NIGHT, "inhibited").unwrap_or(false);
                crate::defer(move || crate::night_light::suspended(paused));
                match Backup::load()? {
                    Some(backup) => backup.merge(&current),
                    None => current.clone(),
                }
            }
        };
        let desired = settings(level);
        // Written first, so a crash at any point leaves values that are known to be Dimly's.
        let backup = Backup {
            original,
            ours: Some([current.clone(), desired.clone()]),
        };
        self.expected = current;
        let saved = backup.save();
        self.original = Some(backup.original);
        saved?;
        let status = self.update(desired, false, read, write)?;
        self.level = Some(level);
        Ok(status)
    }

    fn restore(&mut self) -> io::Result<()> {
        self.level = None;
        if self.original.is_none() {
            let Some(backup) = Backup::load()? else {
                return Ok(());
            };
            self.expected = read_all()?;
            self.original = Some(backup.merge(&self.expected));
        }
        let original = self.original.clone().unwrap();
        self.update(original, true, read, write)?;
        std::fs::remove_file(Backup::path())?;
        self.original = None;
        Ok(())
    }

    fn update(
        &mut self,
        desired: Values,
        restoring: bool,
        mut get: impl FnMut(&str) -> io::Result<String>,
        mut set: impl FnMut(&str, &str) -> io::Result<()>,
    ) -> io::Result<Status> {
        for (i, key) in KEYS.into_iter().enumerate() {
            if self.expected[i] == desired[i] {
                continue;
            }
            // Never undo a change made outside Dimly during our session.
            if get(key)? != self.expected[i] {
                if restoring {
                    continue;
                }
                return Ok(Status::Changed);
            }
            set(key, &desired[i])?;
            self.expected[i].clone_from(&desired[i]);
        }
        Ok(Status::Applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn backup_preserves_missing_keys_and_rejects_truncation() {
        let old = Backup::parse("4000\t\t").unwrap();
        assert_eq!(old.original, ["4000", "", ""]);
        assert!(old.ours.is_none());
        assert!(Backup::parse("4000\t").is_err());
    }

    #[test]
    fn recovery_keeps_what_was_changed_after_a_crash() {
        let text = "4000\t\tfalse\t5000\tConstant\ttrue\t4955\tConstant\ttrue";
        let merge = |current: [&str; 3]| {
            let backup = Backup::parse(text).unwrap();
            backup.merge(&current.map(String::from))
        };
        // Before or after the last write, everything is still Dimly's.
        for kelvin in ["5000", "4955"] {
            assert_eq!(merge([kelvin, "Constant", "true"]), ["4000", "", "false"]);
        }
        assert_eq!(merge(["3350", "Constant", "true"]), ["3350", "", "false"]);
    }

    #[test]
    fn levels_survive_the_trip_through_kelvin() {
        for l in 0..=100 {
            assert_eq!(level(temperature(l)), l);
        }
        assert_eq!(level(1000), 100);
    }

    #[test]
    fn partial_writes_and_restore_retries_leave_external_edits_alone() {
        let original: Values = ["4000".into(), "DarkLight".into(), "false".into()];
        let current = RefCell::new(original.clone());
        let index = |key: &str| KEYS.iter().position(|k| *k == key).unwrap();
        let get = |key: &str| Ok(current.borrow()[index(key)].clone());
        let set = |key: &str, value: &str| {
            current.borrow_mut()[index(key)] = value.into();
            Ok(())
        };
        let mut session = Session {
            original: Some(original.clone()),
            expected: original.clone(),
            level: None,
        };
        let fail = |key: &str, value: &str| {
            if key == "Mode" {
                Err(io::Error::other("locked"))
            } else {
                set(key, value)
            }
        };
        assert!(session.update(settings(50), false, get, fail).is_err());
        assert_eq!(*current.borrow(), ["4250", "DarkLight", "false"]);
        session.update(settings(50), false, get, set).unwrap();
        assert!(session.update(original.clone(), true, get, fail).is_err());
        current.borrow_mut()[0] = "3500".into();
        current.borrow_mut()[1] = "Automatic".into();
        session.update(original, true, get, set).unwrap();
        assert_eq!(*current.borrow(), ["3500", "Automatic", "false"]);
    }
}
