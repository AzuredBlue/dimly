//! KWin's D-Bus preview expires and shows an OSD. Instead, use its constant
//! mode and let KWin apply the tint. Keep the original keys across crashes.
use super::{bus, config};
use std::collections::HashMap;
use std::io;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zbus::zvariant::OwnedValue;

const NIGHT: bus::Object = (
    "org.kde.KWin",
    "/org/kde/KWin/NightLight",
    "org.kde.KWin.NightLight",
);
const KEYS: [&str; 3] = ["NightTemperature", "Mode", "Active"];

pub struct Controller {
    tx: Option<Sender<Option<u32>>>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    pub fn new() -> Self {
        watch();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut session = Session::default();
            let mut failed = false;
            while let Some(requested) = latest(&rx) {
                let result = session.apply(requested);
                if let Err(error) = &result {
                    eprintln!("Night Light: {error}");
                    if requested.is_some()
                        && let Err(error) = session.restore()
                    {
                        eprintln!("Restoring Night Light: {error}");
                    }
                }
                if failed != result.is_err() {
                    failed = result.is_err();
                    crate::defer(move || crate::night_light::report(failed));
                }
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

    pub fn set(&self, level: Option<u32>) {
        let _ = self.tx.as_ref().unwrap().send(level);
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

// A fixed window keeps the slider responsive throughout a long drag. A
// disconnected channel means quit, so skip pending writes and restore now.
fn latest<T>(rx: &mpsc::Receiver<T>) -> Option<T> {
    let mut value = rx.recv().ok()?;
    let until = Instant::now() + Duration::from_millis(100);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(newer) => value = newer,
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => break,
        }
    }
    Some(value)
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

fn parse_backup(text: &str) -> io::Result<Values> {
    let fields: Vec<_> = text.split('\t').map(String::from).collect();
    fields
        .try_into()
        .map_err(|_| io::Error::other("invalid Night Light backup"))
}

fn backup(current: &Values) -> io::Result<Values> {
    let path = config::dir().join("night-light.backup");
    if path.try_exists()? {
        // A crash may have left KWin in constant mode. Validate the original
        // settings before touching any keys in this session.
        return parse_backup(&std::fs::read_to_string(path)?);
    }
    std::fs::create_dir_all(config::dir())?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, current.join("\t"))?;
    std::fs::rename(tmp, path)?;
    Ok(current.clone())
}

fn settings(level: u32) -> [String; 3] {
    [
        (6500 - 45 * level).to_string(),
        "Constant".into(),
        (level != 0).to_string(),
    ]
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
            crate::with_app(crate::App::update_night_light);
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
}

impl Session {
    fn apply(&mut self, level: Option<u32>) -> io::Result<()> {
        let Some(level) = level else {
            return self.restore();
        };
        if self.original.is_none() {
            if !available() {
                return Err(io::Error::other("KWin Night Light unavailable"));
            }
            let paused = bus::get::<bool>(NIGHT, "inhibited").unwrap_or(false);
            crate::defer(move || crate::night_light::suspended(paused));
            self.expected = [read(KEYS[0])?, read(KEYS[1])?, read(KEYS[2])?];
            self.original = Some(backup(&self.expected)?);
        }
        self.update(settings(level), false, read, write)
    }

    fn restore(&mut self) -> io::Result<()> {
        let Some(original) = self.original.clone() else {
            return Ok(());
        };
        self.update(original, true, read, write)?;
        std::fs::remove_file(config::dir().join("night-light.backup"))?;
        self.original = None;
        Ok(())
    }

    fn update(
        &mut self,
        desired: Values,
        restoring: bool,
        mut get: impl FnMut(&str) -> io::Result<String>,
        mut set: impl FnMut(&str, &str) -> io::Result<()>,
    ) -> io::Result<()> {
        for (i, key) in KEYS.into_iter().enumerate() {
            if self.expected[i] == desired[i] {
                continue;
            }
            // Never undo a change made outside Dimly during our session.
            if get(key)? != self.expected[i] {
                if restoring {
                    continue;
                }
                return Err(io::Error::other("KDE Night Light settings changed"));
            }
            set(key, &desired[i])?;
            self.expected[i].clone_from(&desired[i]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn backup_preserves_missing_keys_and_rejects_truncation() {
        assert_eq!(parse_backup("4000\t\t").unwrap(), ["4000", "", ""]);
        assert!(parse_backup("4000\t").is_err());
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
