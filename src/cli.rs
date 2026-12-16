//! Queries read the displays once. Changes go to the tray instance through WM_COPYDATA.
use crate::App;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_COPYDATA};

/// A tray launch, read-only query, brightness change or invalid invocation.
#[derive(Clone, Copy)]
pub enum Launch {
    App,
    Query { list: bool, display: Option<usize> },
    Command(Command),
    Invalid,
}

/// A brightness change from the command line.
#[derive(Clone, Copy)]
pub struct Command {
    /// A value to set, or with `relative` a change to make.
    value: i32,
    relative: bool,
    /// The flyout row, 1-based; `None` for every shown row.
    display: Option<usize>,
}

/// A command waiting for the first reads, applied to each row once its value is known.
pub struct Pending {
    command: Command,
    /// The ids of the displays it has been applied to, which outlast enumerating them again.
    done: Vec<String>,
}

/// Parses the arguments after the executable's name.
pub fn parse(args: &[String]) -> Launch {
    if args.is_empty() {
        return Launch::App;
    }
    let mut set = None;
    let mut query = None;
    let mut display = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--get" | "--list" if query.is_none() && set.is_none() => query = Some(arg == "--list"),
            "--set" if query.is_none() && set.is_none() => match args.next().and_then(|v| value(v))
            {
                Some(v) => set = Some(v),
                None => return Launch::Invalid,
            },
            "--display" if display.is_none() => {
                match args.next().and_then(|n| n.parse().ok()).filter(|&n| n > 0) {
                    Some(n) => display = Some(n),
                    None => return Launch::Invalid,
                }
            }
            _ => return Launch::Invalid,
        }
    }
    if let Some(list) = query {
        return Launch::Query { list, display };
    }
    match set {
        Some((value, relative)) => Launch::Command(Command {
            value,
            relative,
            display,
        }),
        None => Launch::Invalid,
    }
}

/// A value to set, or with a sign a change by it; both within 0-100.
fn value(text: &str) -> Option<(i32, bool)> {
    let value: i32 = text.parse().ok()?;
    let relative = text.starts_with(['+', '-']);
    (-100..=100).contains(&value).then_some((value, relative))
}

pub fn query(list: bool, display: Option<usize>) -> i32 {
    use std::io::Write;
    use std::time::Duration;
    use windows::Win32::System::Console::*;

    // A GUI executable has no console unless its caller redirected stdout.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(crate::enumerate().0);
    });
    let Ok(displays) = rx.recv_timeout(Duration::from_secs(5)) else {
        return 2;
    };
    let config = crate::config::Config::load();
    let mut shown: Vec<_> = displays
        .into_iter()
        .filter(|d| !config.display(&d.id).hidden)
        .collect();
    let linked = config.linked && shown.len() > 1;
    if shown.is_empty() || display.is_some_and(|n| n > if linked { 1 } else { shown.len() }) {
        return 2;
    }
    if !linked && let Some(n) = display {
        shown = vec![shown.remove(n - 1)];
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let reads: Vec<_> = shown
        .into_iter()
        .map(|mut d| {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(d.backend.get().ok());
            });
            (d.id, d.name, rx)
        })
        .collect();
    let mut rows = Vec::new();
    for (id, name, rx) in reads {
        let prefs = config.display(&id);
        let value = rx
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .ok()
            .flatten()
            .map(|v| prefs.slider_value(v));
        if linked {
            if let Some(v) = value {
                rows.push(("All displays".into(), Some(crate::shift(v, -prefs.offset))));
                break;
            }
        } else {
            rows.push((
                if prefs.name.is_empty() {
                    name
                } else {
                    prefs.name.clone()
                },
                value,
            ));
        }
    }
    if rows.is_empty() {
        rows.push(("All displays".into(), None));
    }
    let mut out = std::io::stdout().lock();
    for (i, (name, value)) in rows.iter().enumerate() {
        let v = value.map_or_else(|| "unavailable".into(), |v| v.to_string());
        let result = if list {
            writeln!(out, "{}\t{name}\t{v}", display.unwrap_or(i + 1))
        } else {
            writeln!(out, "{v}")
        };
        if result.is_err() {
            return 2;
        }
    }
    if !list && rows.iter().any(|r| r.1.is_none()) {
        2
    } else {
        0
    }
}

/// Sends the arguments to the running instance, which parses and makes the change.
pub fn send(hwnd: HWND, args: &[String]) {
    let text = args.join(" ");
    let data = COPYDATASTRUCT {
        dwData: 0,
        cbData: text.len() as u32,
        lpData: text.as_ptr() as *mut _,
    };
    unsafe {
        SendMessageW(
            hwnd,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM(&raw const data as isize)),
        );
    }
}

/// The command in a WM_COPYDATA message's payload, copied out before the call returns.
pub unsafe fn receive(lp: LPARAM) -> Option<Command> {
    let data = unsafe { (lp.0 as *const COPYDATASTRUCT).as_ref()? };
    if data.lpData.is_null() {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize) };
    let text = std::str::from_utf8(bytes).ok()?;
    let args: Vec<String> = text.split(' ').map(str::to_string).collect();
    match parse(&args) {
        Launch::Command(command) => Some(command),
        _ => None,
    }
}

impl App {
    /// Makes a change from the command line, without an overlay.
    pub fn command(&mut self, command: Command) {
        self.pending = Some(Pending {
            command,
            done: Vec::new(),
        });
        self.run_pending();
    }

    /// Applies a waiting command to the rows whose values are known, keeping it for the others.
    pub fn run_pending(&mut self) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        let command = pending.command;
        let groups = match command.display {
            Some(n) => self.groups().into_iter().nth(n - 1).into_iter().collect(),
            None => self.groups(),
        };
        let mut waiting = false;
        for group in groups {
            if group
                .iter()
                .all(|&i| pending.done.contains(&self.entries[i].id))
            {
                continue;
            }
            let row = self.row(&group);
            if !row.ready {
                waiting = true;
                continue;
            }
            let value = if command.relative {
                row.value + command.value
            } else {
                command.value
            };
            pending
                .done
                .extend(group.iter().map(|&i| self.entries[i].id.clone()));
            self.set_manual(&group, value.clamp(0, 100) as u32);
        }
        if waiting {
            self.pending = Some(pending);
        }
        self.update_rows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_arguments() {
        let launch = |s: &str| parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
        assert!(matches!(
            launch("--list"),
            Launch::Query {
                list: true,
                display: None
            }
        ));
        assert!(matches!(
            launch("--display 2 --get"),
            Launch::Query {
                list: false,
                display: Some(2)
            }
        ));
        for invalid in [
            "--get --list",
            "--get --display 0",
            "--set 20 --get",
            "--get --set 5",
            "--set -2147483648",
        ] {
            assert!(matches!(launch(invalid), Launch::Invalid));
        }
    }
}
