//! Preview slider changes over D-Bus. Commit the settled level in KWin's
//! constant mode and keep the original keys across crashes.
use super::{bus, config};
use std::collections::HashMap;
use std::io;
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

enum Change {
    Set(Option<u32>),
    Preview(u32),
}

pub struct Controller {
    tx: Option<Sender<Change>>,
    worker: Option<JoinHandle<()>>,
}

impl Controller {
    pub fn new() -> Self {
        watch();
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut session = Session::default();
            let mut failed = false;
            let mut previewing = false;
            let mut pending = None;
            while let Some(mut change) = pending.take().or_else(|| rx.recv().ok()) {
                // Don't replay stale pointer positions if KWin was busy.
                for newer in rx.try_iter() {
                    change = newer;
                }
                let requested = match change {
                    Change::Set(level) => level,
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
                                pending = Some(next);
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => Some(level),
                        }
                    }
                };
                let result = session.apply(requested);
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
                if failed != result.is_err() {
                    failed = result.is_err();
                    crate::defer(move || crate::night_light::report(failed));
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

    pub fn set(&self, level: Option<u32>) {
        let _ = self.tx.as_ref().unwrap().send(Change::Set(level));
    }

    pub fn preview(&self, level: u32) {
        let _ = self.tx.as_ref().unwrap().send(Change::Preview(level));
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
        let path = config::dir().join("night-light.backup");
        if self.original.is_none() {
            if !path.try_exists()? {
                return Ok(());
            }
            let original = parse_backup(&std::fs::read_to_string(&path)?)?;
            self.expected = [read(KEYS[0])?, read(KEYS[1])?, read(KEYS[2])?];
            self.original = Some(original);
        }
        let original = self.original.clone().unwrap();
        self.update(original, true, read, write)?;
        std::fs::remove_file(path)?;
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
