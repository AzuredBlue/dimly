//! KWin's D-Bus preview expires and shows an OSD. Instead, use its constant
//! mode and let KWin apply the tint. Keep the original keys across crashes.
use super::{bus, config};
use std::io;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut applied = None;
            'worker: while let Ok(mut requested) = rx.recv() {
                // Coalesce a slider drag before spawning any KConfig tools.
                loop {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(newer) => requested = newer,
                        Err(RecvTimeoutError::Disconnected) => break 'worker,
                        Err(RecvTimeoutError::Timeout) => break,
                    }
                }
                if requested == applied && applied.is_some() {
                    continue;
                }
                match apply(requested, applied) {
                    Ok(()) => {
                        applied = requested;
                        crate::defer(|| crate::night_light::report(false));
                    }
                    Err(error) => {
                        eprintln!("Night Light: {error}");
                        applied = None;
                        if let Err(error) = restore(None) {
                            eprintln!("Restoring Night Light: {error}");
                        }
                        crate::defer(|| crate::night_light::report(true));
                    }
                }
            }
            if let Err(error) = restore(applied) {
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

fn backup() -> io::Result<()> {
    let path = config::dir().join("night-light.backup");
    if path.try_exists()? {
        return Ok(());
    }
    let values = KEYS.map(read).into_iter().collect::<io::Result<Vec<_>>>()?;
    std::fs::create_dir_all(config::dir())?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, values.join("\t"))?;
    std::fs::rename(tmp, path)
}

fn settings(level: u32) -> [String; 3] {
    [
        (6500 - 45 * level).to_string(),
        "Constant".into(),
        (level != 0).to_string(),
    ]
}

fn restore(applied: Option<u32>) -> io::Result<()> {
    let path = config::dir().join("night-light.backup");
    if !path.try_exists()? {
        return Ok(());
    }
    let text = std::fs::read_to_string(&path)?;
    let values: Vec<_> = text.split('\t').collect();
    if values.len() != KEYS.len() {
        return Err(io::Error::other("invalid Night Light backup"));
    }
    let expected = applied.map(settings);
    for (i, key) in KEYS.into_iter().enumerate() {
        // Leave keys changed in System Settings since our last write alone.
        if let Some(expected) = &expected
            && read(key)? != expected[i]
        {
            continue;
        }
        write(key, values[i])?;
    }
    std::fs::remove_file(path)
}

pub fn available() -> bool {
    bus::get::<bool>(NIGHT, "available").unwrap_or(false)
}

fn apply(level: Option<u32>, applied: Option<u32>) -> io::Result<()> {
    let Some(level) = level else {
        return restore(applied);
    };
    if applied.is_none() {
        if !available() {
            return Err(io::Error::other("KWin Night Light unavailable"));
        }
        backup()?;
    }
    let previous = applied.map(settings);
    let desired = settings(level);
    for (i, key) in KEYS.into_iter().enumerate() {
        if previous.as_ref().is_none_or(|old| old[i] != desired[i]) {
            write(key, &desired[i])?;
        }
    }
    Ok(())
}
