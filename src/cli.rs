//! The command line: `dimly.exe --set <value> [--display <n>]`, handled by the running instance
//! through WM_COPYDATA, or by this one at startup when none is running.
use crate::App;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_COPYDATA};

/// What the process does: run the app, make a change, or do nothing because the arguments are
/// not a valid command.
#[derive(Clone, Copy)]
pub enum Launch {
    App,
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
    let mut display = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--set" => match args.next().and_then(|v| value(v)) {
                Some(v) => set = Some(v),
                None => return Launch::Invalid,
            },
            "--display" => match args.next().and_then(|n| n.parse().ok()).filter(|&n| n > 0) {
                Some(n) => display = Some(n),
                None => return Launch::Invalid,
            },
            _ => return Launch::Invalid,
        }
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
    (value.abs() <= 100 && (relative || value >= 0)).then_some((value, relative))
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
