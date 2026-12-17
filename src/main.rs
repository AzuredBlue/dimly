#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod cli;
mod config;
mod ddc;
mod display;
mod flyout;
mod hotkeys;
mod hotplug;
mod idle;
mod osd;
mod schedule;
mod settings;
mod solar;
mod sun;
#[cfg(feature = "trace")]
mod trace;
mod tray;
mod ui;
mod wmi;
mod worker;

use config::{Config, DisplayPrefs};
use slint::{Model, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::transmute;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tray::{Tray, WM_TRAY};
use ui::{DisplaySettings, MonitorControls, Quick, QuickAction, Row};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::PtInRect;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCSTR, w};
use worker::{WM_BRIGHTNESS, WM_CONTROLS, Worker};

/// A tray click pressed this soon after the flyout closed is the click that closed it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// Displays are enumerated again this long after the last of a burst of display changes.
const REENUMERATE_DELAY: Duration = Duration::from_millis(1500);
/// After a rebuild, the levels are sent again once more: many monitors ignore DDC/CI for a few
/// seconds after waking.
const RESTORE_AGAIN: Duration = Duration::from_secs(5);
/// A display whose call has not returned after this long is shown as not ready until it does.
const HUNG_AFTER: Duration = Duration::from_millis(2500);
/// Displays are enumerated again after these delays while one is missing or failing, then not until
/// the next display change, newly failing display or flyout open.
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// Opening the flyout enumerates again for a missing or failing display, unless the last
/// enumeration started this recently.
const RETRY_ON_OPEN_AFTER: Duration = Duration::from_secs(5);
/// Posted by a second instance, which then exits, to open the flyout of the running one.
const WM_OPEN: u32 = WM_APP + 3;
/// Posted by the mouse hook with the wheel delta in wparam.
const WM_WHEEL: u32 = WM_APP + 4;
/// Trace-only: feeds the mouse hook a cursor outside the tray icon, which no hidden desktop does.
#[cfg(feature = "trace")]
const WM_HOOK_TEST: u32 = WM_APP + 5;
const ID_SETTINGS: usize = 1;
const ID_EXIT: usize = 2;
const ID_OFF: usize = 3;

struct Entry {
    /// Tags this entry's worker messages. Never reused, unlike indices, so a message from a
    /// removed display cannot reach the wrong entry.
    key: usize,
    id: String,
    detected: String,
    /// Slider value; `None` until the monitor has been read.
    value: Option<u32>,
    /// When the user last set this display, which holds the schedule off.
    held_at: Option<i64>,
    /// Whether its last call failed, after the worker's own retries.
    failed: bool,
    /// Whether it may have contrast, volume and input controls.
    controls: bool,
    /// The GDI name of the monitor it shows.
    monitor: String,
    worker: Worker,
}

/// The monitor controls shown under a flyout row.
struct Panel {
    row: usize,
    /// The row's monitors with controls; the first one's levels are shown, and changes go to all.
    keys: Vec<usize>,
    /// The MCCS codes of the inputs shown.
    inputs: Vec<u32>,
    shown: MonitorControls,
}

struct App {
    entries: Vec<Entry>,
    unsent: HashMap<String, u32>,
    config: Config,
    /// The linked slider, which each linked display follows shifted by its offset.
    linked_value: Option<u32>,
    /// While the flyout is open: its rows, and the entries each row controls.
    rows: Option<Rc<VecModel<Row>>>,
    groups: Vec<Vec<usize>>,
    panel: Option<Panel>,
    /// The monitor of the app in the foreground and its level, which displays there are held at.
    app_hold: Option<(String, u32)>,
    closed_at: Option<Instant>,
    schedule: schedule::Scheduler,
    idle: idle::Idle,
    /// A command line change waiting for the first reads.
    pending: Option<cli::Pending>,
}

impl App {
    fn prefs(&self, i: usize) -> &DisplayPrefs {
        self.config.display(&self.entries[i].id)
    }

    fn hung(&self, i: usize) -> bool {
        let busy = self.entries[i].worker.busy_for();
        busy.is_some_and(|d| d >= HUNG_AFTER)
    }

    fn name(&self, i: usize) -> &str {
        match &self.prefs(i).name {
            n if n.is_empty() => &self.entries[i].detected,
            n => n,
        }
    }

    /// The entries behind each flyout row: one per shown display, or all of them when linked.
    fn groups(&self) -> Vec<Vec<usize>> {
        let shown: Vec<usize> = (0..self.entries.len())
            .filter(|&i| !self.prefs(i).hidden)
            .collect();
        if self.config.linked && shown.len() > 1 {
            return vec![shown];
        }
        shown.into_iter().map(|i| vec![i]).collect()
    }

    fn row(&self, group: &[usize]) -> Row {
        let dead = |i: usize| self.entries[i].failed && gave_up();
        let value = match group {
            [i] => self.held(*i).or(self.entries[*i].value),
            _ => self.linked_value.or_else(|| {
                group.iter().find_map(|&i| {
                    let v = self.entries[i].value?;
                    Some(shift(v, -self.prefs(i).offset))
                })
            }),
        };
        Row {
            name: match group {
                [i] => self.name(*i),
                _ => "All displays",
            }
            .into(),
            value: value.unwrap_or(0) as i32,
            ready: value.is_some() && group.iter().any(|&i| !self.hung(i) && !dead(i)),
            failed: group.iter().all(|&i| dead(i)),
            controls: group.iter().any(|&i| self.entries[i].controls),
        }
    }

    fn update_rows(&self) {
        if let Some(model) = &self.rows {
            for (r, group) in self.groups.iter().enumerate() {
                model.set_row_data(r, self.row(group));
            }
            self.show_quick();
            #[cfg(feature = "trace")]
            trace::event(&format!(
                "ready {:?} failed {:?}",
                model.iter().map(|r| r.ready).collect::<Vec<_>>(),
                model.iter().map(|r| r.failed).collect::<Vec<_>>()
            ));
        }
    }

    fn show_quick(&self) {
        if self.rows.is_some() {
            let shown = (0..self.entries.len()).filter(|&i| !self.prefs(i).hidden);
            flyout::set_quick(Quick {
                link: shown.count() > 1,
                linked: self.config.linked,
                refreshing: COMPLETE.get().is_none(),
                resume: self.off_schedule(),
            });
        }
    }

    /// While the flyout is open, updates its rows when the next unfinished call reaches HUNG_AFTER.
    fn watch_hung(&self) {
        let busiest = self.rows.as_ref().and_then(|_| {
            let busy = self.entries.iter().filter_map(|e| e.worker.busy_for());
            busy.filter(|&d| d < HUNG_AFTER).max()
        });
        HUNG_CHECK.with(|t| match busiest {
            Some(busy) => t.start(TimerMode::SingleShot, HUNG_AFTER - busy, || {
                with_app(|a| {
                    a.update_rows();
                    a.watch_hung();
                })
            }),
            None => t.stop(),
        });
    }

    fn set(&mut self, i: usize, value: u32) {
        let monitor = self.output(i, value);
        let e = &mut self.entries[i];
        e.value = Some(value);
        self.unsent.insert(e.id.clone(), value);
        e.worker.set(monitor);
        self.watch_hung();
    }

    /// Sets a flyout row: one display, or every linked display shifted by its offset.
    fn set_group(&mut self, group: &[usize], value: u32) {
        if let [i] = group {
            return self.set(*i, value);
        }
        self.linked_value = Some(value);
        for &i in group {
            self.set(i, shift(value, self.prefs(i).offset));
        }
    }

    /// Sends every known level again: a monitor can come back from sleep, a lock or a power cycle
    /// at its own level.
    fn restore(&mut self) {
        for i in 0..self.entries.len() {
            let e = &self.entries[i];
            if let Some(v) = self.unsent.get(&e.id).copied().or(e.value) {
                self.set(i, v);
            }
        }
    }

    /// Sends display `i` its current value again, after its range or offset changed.
    fn reapply(&mut self, i: usize) {
        let group = self.groups().into_iter().find(|g| g.contains(&i));
        match (group, self.linked_value) {
            (Some(g), Some(linked)) if g.len() > 1 => {
                self.set(i, shift(linked, self.prefs(i).offset))
            }
            _ => {
                if let Some(v) = self.entries[i].value {
                    self.set(i, v);
                }
            }
        }
    }
}

fn shift(value: u32, offset: i32) -> u32 {
    (value as i32 + offset).clamp(0, 100) as u32
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    // Kept out of APP: shell calls can dispatch incoming sent messages, so it is only borrowed shared.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static SKIP_CLICK: Cell<bool> = const { Cell::new(false) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static NEXT_KEY: Cell<usize> = const { Cell::new(0) };
    /// The wheel hook, and the tray icon rect it was installed for.
    static HOOK: Cell<Option<(HHOOK, RECT)>> = const { Cell::new(None) };
    static REENUMERATE: Timer = Timer::default();
    static RESTORE: Timer = Timer::default();
    static HUNG_CHECK: Timer = Timer::default();
    /// Counts enumerations started; only the latest one's result is used.
    static GENERATION: Cell<u32> = const { Cell::new(0) };
    /// When the latest enumeration started, and whether it found every display; `None` while it runs.
    static ENUMERATED_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static COMPLETE: Cell<Option<bool>> = const { Cell::new(None) };
    /// Retries since the last trigger; past the number of delays, they have run out.
    static RETRIES: Cell<usize> = const { Cell::new(0) };
    #[cfg(feature = "trace")]
    static CYCLES_LEFT: Cell<u32> = const { Cell::new(0) };
}

fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> T {
    APP.with_borrow_mut(|a| f(a.as_mut().unwrap()))
}

fn open_flyout() {
    if flyout::is_open() {
        return;
    }
    osd::close();
    let anchor = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect));
    let (rows, presets, step, stuck) = with_app(|a| {
        for e in &a.entries {
            e.worker.refresh();
        }
        a.groups = a.groups();
        let rows = Rc::new(VecModel::from_iter(a.groups.iter().map(|g| a.row(g))));
        a.rows = Some(rows.clone());
        a.watch_hung();
        let stuck = COMPLETE.get() == Some(false) || a.entries.iter().any(|e| e.failed);
        (rows, a.config.presets.clone(), a.config.wheel_step(), stuck)
    });
    flyout::show(
        rows,
        &presets,
        step,
        anchor,
        flyout::Callbacks {
            set: Box::new(|row, v| {
                with_app(|a| {
                    let group = a.groups[row].clone();
                    a.set_manual(&group, v);
                    a.show_quick();
                })
            }),
            preset: Box::new(|v| set_all(|_| v as i32)),
            expand: Box::new(toggle_panel),
            control: Box::new(|row, code, value| {
                with_app(|a| {
                    let Some(p) = a.panel.as_mut().filter(|p| p.row == row) else {
                        return;
                    };
                    match code {
                        display::VCP_CONTRAST => p.shown.contrast = value as i32,
                        _ => p.shown.volume = value as i32,
                    }
                    for e in a.entries.iter().filter(|e| p.keys.contains(&e.key)) {
                        e.worker.set_control(code, value);
                    }
                })
            }),
            input: Box::new(select_input),
            settings: Box::new(open_settings),
            quick: Box::new(|action| match action {
                QuickAction::Link => set_linked(!with_app(|a| a.config.linked)),
                QuickAction::Refresh => {
                    if let Some(hwnd) = TRAY.with_borrow(|t| t.as_ref().map(Tray::hwnd)) {
                        reenumerate(hwnd);
                        with_app(|a| a.show_quick());
                    }
                }
                QuickAction::Resume => with_app(|a| {
                    a.resume_schedule();
                    a.show_quick();
                }),
            }),
            closed: Box::new(|| {
                with_app(|a| {
                    a.rows = None;
                    a.panel = None;
                    a.closed_at = Some(Instant::now());
                    a.watch_hung();
                    #[cfg(feature = "trace")]
                    trace::event("flyout closed");
                })
            }),
        },
    );
    with_app(|a| a.show_quick());
    // A display missing or not answering gets another chance when the user looks for it.
    let recent = ENUMERATED_AT
        .get()
        .is_some_and(|t| t.elapsed() < RETRY_ON_OPEN_AFTER);
    if stuck
        && COMPLETE.get().is_some()
        && !recent
        && let Some(hwnd) = TRAY.with_borrow(|t| t.as_ref().map(Tray::hwnd))
    {
        reenumerate(hwnd);
    }
}

/// Shows or hides the monitor controls under a flyout row; they are read each time.
fn toggle_panel(row: usize) {
    let loading = with_app(|a| {
        let open = a.panel.take().is_some_and(|p| p.row == row);
        let group = a.groups.get(row)?;
        let entries: Vec<&Entry> = group
            .iter()
            .map(|&i| &a.entries[i])
            .filter(|e| e.controls)
            .collect();
        if open || entries.is_empty() {
            return None;
        }
        for e in &entries {
            e.worker.read_controls();
        }
        let mut shown = flyout::loading();
        shown.linked = group.len() > 1;
        a.panel = Some(Panel {
            row,
            keys: entries.iter().map(|e| e.key).collect(),
            inputs: Vec::new(),
            shown: shown.clone(),
        });
        Some(shown)
    });
    match loading {
        Some(shown) => flyout::set_panel(row as i32, shown),
        None => flyout::set_panel(-1, MonitorControls::default()),
    }
}

fn on_controls(key: usize) {
    let shown = with_app(|a| {
        let e = a.entries.iter().find(|e| e.key == key)?;
        let controls = e.worker.take_controls()?;
        settings::set_controls(&e.id, &controls);
        let p = a.panel.as_mut().filter(|p| p.keys[0] == key)?;
        let linked = p.shown.linked;
        p.shown = flyout::panel(&controls);
        p.shown.linked = linked;
        if linked {
            p.shown.inputs = Default::default();
            p.shown.input = -1;
        } else {
            p.inputs = controls.inputs;
        }
        Some((p.row, p.shown.clone()))
    });
    if let Some((row, shown)) = shown {
        flyout::set_panel(row as i32, shown);
    }
}

fn select_input(row: usize, n: usize) {
    let shown = with_app(|a| {
        let p = a.panel.as_mut().filter(|p| p.row == row)?;
        let code = *p.inputs.get(n)?;
        let e = a.entries.iter().find(|e| [e.key] == *p.keys)?;
        e.worker.set_control(display::VCP_INPUT, code);
        p.shown.input = n as i32;
        Some(p.shown.clone())
    });
    if let Some(shown) = shown {
        flyout::set_panel(row as i32, shown);
    }
}

fn open_settings() {
    let (displays, ids, prefs) = with_app(|a| {
        let displays = (0..a.entries.len())
            .map(|i| {
                let p = a.prefs(i);
                DisplaySettings {
                    detected: a.entries[i].detected.as_str().into(),
                    name: p.name.as_str().into(),
                    shown: !p.hidden,
                    offset: p.offset,
                    min: p.min as i32,
                    max: p.max as i32,
                }
            })
            .collect();
        let ids: Vec<String> = a.entries.iter().map(|e| e.id.clone()).collect();
        (
            displays,
            ids,
            settings::Preferences {
                linked: a.config.linked,
                step: a.config.step,
                invert_scroll: a.config.invert_scroll,
                osd_position: a.config.osd_position,
                material: a.config.material,
            },
        )
    });
    settings::show(
        displays,
        prefs,
        |step| {
            with_app(|a| {
                a.config.step = step.clamp(1, 25);
                a.config.save();
            })
        },
        |position| {
            with_app(|a| {
                a.config.osd_position = position;
                a.config.save();
            })
        },
        set_linked,
        // By id: the displays may have been enumerated again since the window opened.
        move |i, d| {
            with_app(|a| {
                let id = &ids[i];
                let p = a.config.display_mut(id);
                let moved = (p.offset, p.min, p.max) != (d.offset, d.min as u32, d.max as u32);
                p.name = d.name.replace(['\t', '\r', '\n'], " ").trim().into();
                p.hidden = !d.shown;
                p.offset = d.offset.clamp(-100, 100);
                p.min = d.min.clamp(0, 99) as u32;
                p.max = (d.max as u32).clamp(p.min + 1, 100);
                a.config.save();
                if moved && let Some(i) = a.entries.iter().position(|e| &e.id == id) {
                    a.reapply(i);
                }
                a.schedule_changed();
            })
        },
    );
}

/// Links or unlinks the displays, from the flyout or the settings.
fn set_linked(linked: bool) {
    let open = with_app(|a| {
        a.config.linked = linked;
        a.linked_value = None;
        a.config.save();
        if let Some(rows) = &a.rows {
            a.panel = None;
            a.groups = a.groups();
            rows.set_vec(a.groups.iter().map(|g| a.row(g)).collect::<Vec<_>>());
        }
        a.schedule_changed();
        a.show_quick();
        a.rows.is_some()
    });
    if open {
        flyout::set_panel(-1, MonitorControls::default());
        flyout::reposition(TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect)));
    }
    settings::set_linked(linked);
}

fn on_brightness(hwnd: HWND, key: usize, monitor: isize) {
    with_app(|a| {
        let Some(i) = a.entries.iter().position(|e| e.key == key) else {
            #[cfg(feature = "trace")]
            trace::event(&format!("stale key {key}"));
            return;
        };
        #[cfg(feature = "trace")]
        trace::event(&format!("brightness key {key} {monitor}"));
        let prefs = a.prefs(i);
        let slider = prefs.slider_value(monitor.max(0) as u32);
        let sent = a.entries[i].value.map(|v| a.output(i, v));
        let unsent = a.unsent.get(&a.entries[i].id).copied();
        let requested = unsent.map(|v| a.output(i, v));
        let e = &mut a.entries[i];
        if monitor < 0 {
            // A display that was answering starts the retries over; one still failing continues them.
            if !std::mem::replace(&mut e.failed, true) {
                RETRIES.set(0);
            }
            retry(hwnd);
        } else if let Some(v) = unsent
            && requested != Some(monitor as u32)
        {
            // The value set was lost, as when its handle went stale or was replaced by a rebuild:
            // sent again, unless a newer call is still to report.
            if e.worker.busy_for().is_none() {
                a.set(i, v);
            }
        } else {
            e.failed = false;
            a.unsent.remove(&e.id);
            // The slider value is kept unless the monitor reports a level it would not produce.
            if sent != Some(monitor as u32) {
                e.value = Some(slider);
                a.linked_value = None;
                let capped = a.idle.dimmed && a.output(i, slider) < monitor as u32;
                let held = a.held(i).is_some() && a.output(i, slider) != monitor as u32;
                if (capped || held) && !a.prefs(i).hidden {
                    a.set(i, slider);
                }
            }
        }
        a.update_rows();
        a.watch_hung();
        a.run_pending();
    });
}

/// Steps every shown row by `notches` wheel notches, clamped to 0-100.
fn scroll(notches: i32) {
    adjust_all(notches * with_app(|a| a.config.wheel_step()));
}

/// Delayed, so the release of the hotkey or click does not wake the displays straight away.
fn turn_off_displays() {
    Timer::single_shot(Duration::from_millis(500), || {
        #[cfg(feature = "trace")]
        trace::event("displays off");
        #[cfg(not(feature = "trace"))]
        unsafe {
            let (command, off) = (WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
            let _ = PostMessageW(Some(HWND_BROADCAST), WM_SYSCOMMAND, command, off);
        }
    });
}

/// Applies a new accent colour to the open windows.
fn restyle() {
    settings::restyle();
    flyout::restyle();
    #[cfg(feature = "trace")]
    trace::event("restyled");
}

fn adjust_all(delta: i32) {
    set_all(|value| value + delta);
}

/// Sets every shown row to `to` of its value, clamped to 0-100.
fn set_all(to: impl Fn(i32) -> i32) {
    with_app(|a| {
        let groups = a.groups();
        for group in &groups {
            let row = a.row(group);
            if row.ready {
                let value = to(row.value);
                a.set_manual(group, value.clamp(0, 100) as u32);
            }
        }
        if let Some(model) = &a.rows {
            for (r, group) in a.groups.iter().enumerate() {
                model.set_row_data(r, a.row(group));
            }
        }
        a.show_quick();
    });
    defer(show_osd);
}

/// Shows every row's brightness, unless the flyout already does.
fn show_osd() {
    if flyout::is_open() {
        return;
    }
    let (rows, position) = with_app(|a| {
        let rows: Vec<Row> = a
            .groups()
            .iter()
            .map(|g| {
                let mut row = a.row(g);
                if g.len() > 1 {
                    row.name = "All".into();
                }
                row
            })
            .filter(|r| r.ready)
            .collect();
        (rows, a.config.osd_position)
    });
    if !rows.is_empty() {
        let anchor = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect));
        osd::show(rows, anchor, position);
    }
}

/// The displays, and whether they are all there: false when a monitor Windows shows could not be
/// opened yet, as right after sign-in or a display change.
fn enumerate() -> (Vec<display::Display>, bool) {
    #[cfg(feature = "trace")]
    if let Some(fake) = trace::fake_displays() {
        return fake;
    }
    let (mut displays, ddc_complete, internal) = ddc::enumerate();
    // WMI only controls built-in panels, and its COM objects keep ~150 KB and seven DLLs loaded.
    let (mut panels, wmi_complete) = if ddc_complete && internal.is_empty() {
        (Vec::new(), true)
    } else {
        wmi::enumerate()
    };
    for (panel, monitor) in panels.iter_mut().zip(&internal) {
        panel.monitor = monitor.clone();
    }
    let complete = ddc_complete
        && wmi_complete
        && panels.len() >= internal.len()
        && !(displays.is_empty() && panels.is_empty());
    displays.extend(panels);
    display::unique_ids(&mut displays);
    (displays, complete)
}

/// One entry per display, with a new worker and key; slider values and holds are kept by id from
/// `old`.
fn entries(displays: Vec<display::Display>, hwnd: HWND, old: &[Entry]) -> Vec<Entry> {
    displays
        .into_iter()
        .map(|d| {
            let key = NEXT_KEY.replace(NEXT_KEY.get() + 1);
            let old = old.iter().find(|e| e.id == d.id);
            Entry {
                key,
                value: old.and_then(|e| e.value),
                held_at: old.and_then(|e| e.held_at),
                failed: old.is_some_and(|e| e.failed),
                controls: d.backend.has_controls(),
                monitor: d.monitor,
                id: d.id,
                detected: d.name,
                worker: Worker::spawn(key, d.backend, hwnd),
            }
        })
        .collect()
}

/// Enumerates on another thread: opening DDC handles can be slow.
fn reenumerate(hwnd: HWND) {
    REENUMERATE.with(Timer::stop);
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    ENUMERATED_AT.set(Some(Instant::now()));
    COMPLETE.set(None);
    #[cfg(feature = "trace")]
    trace::event(&format!("enumerate {generation}"));
    let hwnd = hwnd.0 as isize;
    std::thread::spawn(move || {
        let (displays, complete) = enumerate();
        let _ = slint::invoke_from_event_loop(move || {
            if generation == GENERATION.get() {
                rebuild(displays, complete, HWND(hwnd as _));
            }
        });
    });
}

fn rebuild(displays: Vec<display::Display>, complete: bool, hwnd: HWND) {
    COMPLETE.set(Some(complete));
    let (size_changed, panel) = with_app(|a| {
        let old_groups = std::mem::take(&mut a.groups);
        let old = std::mem::take(&mut a.entries);
        a.entries = entries(displays, hwnd, &old);
        a.restore();
        let mut size_changed = false;
        if let Some(rows) = &a.rows {
            a.groups = a.groups();
            size_changed = a.groups.len().max(1) != old_groups.len().max(1);
            let same_rows = a.groups.len() == old_groups.len()
                && a.groups.iter().zip(&old_groups).all(|(new, previous)| {
                    new.iter()
                        .map(|&i| &a.entries[i].id)
                        .eq(previous.iter().map(|&i| &old[i].id))
                });
            if same_rows {
                a.update_rows();
            } else {
                rows.set_vec(a.groups.iter().map(|g| a.row(g)).collect::<Vec<_>>());
            }
        }
        // Its displays have new workers, which the open panel does not hear from.
        let panel = a.panel.take().is_some();
        a.watch_hung();
        a.schedule_changed();
        #[cfg(feature = "trace")]
        trace::event(&format!(
            "rebuild complete={complete} flyout={} {:?}",
            a.rows.is_some(),
            a.entries
                .iter()
                .map(|e| (e.key, e.id.as_str(), e.value, e.failed))
                .collect::<Vec<_>>()
        ));
        a.show_quick();
        (size_changed, panel)
    });
    if panel {
        flyout::set_panel(-1, MonitorControls::default());
    }
    RESTORE.with(|t| {
        t.start(TimerMode::SingleShot, RESTORE_AGAIN, || {
            with_app(App::restore)
        })
    });
    if size_changed {
        let anchor = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect));
        flyout::reposition(anchor);
    }
    if !complete {
        retry(hwnd);
    }
}

/// Enumerates again after the next delay, unless an enumeration is already due or running.
fn retry(hwnd: HWND) {
    let n = RETRIES.get();
    if gave_up() || COMPLETE.get().is_none() || REENUMERATE.with(Timer::running) {
        return;
    }
    RETRIES.set(n + 1);
    if let Some(&delay) = RETRY_DELAYS.get(n) {
        #[cfg(feature = "trace")]
        trace::event(&format!("retry {} in {delay:?}", n + 1));
        REENUMERATE.with(|t| t.start(TimerMode::SingleShot, delay, move || reenumerate(hwnd)));
    } else {
        #[cfg(feature = "trace")]
        trace::event("retries exhausted");
    }
}

/// Whether the retries have run out, after which failing displays are shown as such.
fn gave_up() -> bool {
    RETRIES.get() > RETRY_DELAYS.len()
}

/// Runs `f` from Slint's event loop, which windows must be created from.
fn defer(f: impl FnOnce() + Send + 'static) {
    let _ = slint::invoke_from_event_loop(f);
}

/// Makes the tray menu follow the app theme, through uxtheme's unnamed exports.
fn theme_menu(hwnd: HWND) {
    unsafe {
        let Ok(uxtheme) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
        else {
            return;
        };
        let ordinal = |n: usize| GetProcAddress(uxtheme, PCSTR(n as *const u8));
        let (Some(set_app_mode), Some(allow_window), Some(flush)) =
            (ordinal(135), ordinal(133), ordinal(136))
        else {
            return;
        };
        let set_app_mode: extern "system" fn(i32) -> i32 = transmute(set_app_mode);
        let allow_window: extern "system" fn(HWND, BOOL) -> BOOL = transmute(allow_window);
        let flush: extern "system" fn() = transmute(flush);
        set_app_mode(1); // AllowDark: dark only when apps are
        let _ = allow_window(hwnd, true.into());
        flush();
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_OFF, w!("Turn off displays"));
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("Settings"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Exit"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        // Required after TrackPopupMenu so the menu dismisses properly.
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        match cmd.0 as usize {
            ID_SETTINGS => defer(open_settings),
            ID_OFF => turn_off_displays(),
            ID_EXIT => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }
}

/// Installs the wheel hook while the cursor is over the tray icon: the shell does not forward
/// wheel events to tray icons.
fn ensure_hook() {
    if HOOK.get().is_some() {
        return;
    }
    // Read once: a slow call inside a low-level hook gets the hook removed by Windows.
    let Some(rect) = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect)) else {
        return;
    };
    if let Ok(hook) = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) } {
        HOOK.set(Some((hook, rect)));
        #[cfg(feature = "trace")]
        trace::log("hook install");
    }
}

fn remove_hook() {
    if let Some((hook, _)) = HOOK.take() {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
        #[cfg(feature = "trace")]
        trace::log("hook uninstall");
    }
}

/// Swallows wheel events over the tray icon and uninstalls itself once the cursor leaves it.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let over = HOOK
            .get()
            .is_some_and(|(_, r)| unsafe { PtInRect(&r, info.pt) }.as_bool());
        if !over {
            remove_hook();
        } else if wp.0 as u32 == WM_MOUSEWHEEL {
            if let Some(hwnd) = TRAY.with_borrow(|t| t.as_ref().map(Tray::hwnd)) {
                let delta = (info.mouseData >> 16) as u16;
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_WHEEL, WPARAM(delta as usize), LPARAM(0));
                }
            }
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp.0 as u32 {
            // The second press of a double-click arrives as WM_LBUTTONDBLCLK.
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let recent = with_app(|a| a.closed_at.is_some_and(|t| t.elapsed() < REOPEN_GUARD));
                SKIP_CLICK.set(recent || flyout::is_open());
            }
            WM_LBUTTONUP if !SKIP_CLICK.replace(false) => {
                // The shell lets us take the foreground only while handling its click; this
                // is what later allows the flyout to be activated.
                let _ = unsafe { SetForegroundWindow(hwnd) };
                defer(open_flyout);
            }
            WM_RBUTTONUP => show_menu(hwnd),
            WM_MOUSEMOVE => ensure_hook(),
            _ => {}
        },
        WM_INPUT => {
            if with_app(|a| a.idle.dimmed) {
                with_app(App::reset_idle);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_BRIGHTNESS => on_brightness(hwnd, wp.0, lp.0),
        WM_CONTROLS => {
            let key = wp.0;
            defer(move || on_controls(key));
        }
        WM_OPEN => defer(open_flyout),
        WM_WHEEL => scroll(wp.0 as u16 as i16 as i32 / WHEEL_DELTA as i32),
        // Both deferred: they can arrive while the app is borrowed.
        WM_COPYDATA => {
            if let Some(command) = unsafe { cli::receive(lp) } {
                defer(move || with_app(|a| a.command(command)));
            }
            return LRESULT(1);
        }
        WM_HOTKEY => {
            let id = wp.0;
            defer(move || hotkeys::pressed(id));
        }
        #[cfg(feature = "trace")]
        WM_HOOK_TEST => {
            let info = MSLLHOOKSTRUCT {
                pt: POINT { x: -1, y: -1 },
                mouseData: 0,
                flags: 0,
                time: 0,
                dwExtraInfo: 0,
            };
            let lp = LPARAM((&raw const info) as isize);
            unsafe { mouse_hook(HC_ACTION as i32, WPARAM(WM_MOUSEMOVE as usize), lp) };
        }
        WM_DISPLAYCHANGE | WM_DEVICECHANGE | WM_POWERBROADCAST if hotplug::changed(msg, wp, lp) => {
            #[cfg(feature = "trace")]
            trace::event(&format!("display change {msg:#x}"));
            RETRIES.set(0);
            let reenumerate = move || reenumerate(hwnd);
            REENUMERATE.with(|t| t.start(TimerMode::SingleShot, REENUMERATE_DELAY, reenumerate));
        }
        // Deferred: it can arrive while the app is borrowed.
        WM_TIMECHANGE => defer(|| with_app(App::reschedule)),
        WM_DWMCOLORIZATIONCOLORCHANGED => defer(restyle),
        WM_SETTINGCHANGE if tray::is_theme_change(lp) => {
            defer(restyle);
            theme_menu(hwnd);
            TRAY.with_borrow(|t| t.iter().for_each(Tray::refresh));
        }
        #[cfg(feature = "trace")]
        WM_TIMER => {
            let left = CYCLES_LEFT.get();
            CYCLES_LEFT.set(left.saturating_sub(1));
            if left == 0 {
                let _ = unsafe { KillTimer(Some(hwnd), 1) };
            } else {
                defer(open_flyout);
            }
        }
        WM_DPICHANGED => TRAY.with_borrow(|t| t.iter().for_each(Tray::refresh)),
        // Also sent when the primary display's DPI changes, while the icon still exists.
        m if m == TASKBAR_CREATED.get() => TRAY.with_borrow(|t| {
            t.iter().for_each(|t| {
                t.refresh();
                t.add();
            })
        }),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let launch = cli::parse(&args);
    if let cli::Launch::Query { list, display } = launch {
        std::process::exit(cli::query(list, display));
    }
    if let cli::Launch::Invalid = launch {
        std::process::exit(1);
    }
    unsafe {
        // Trace builds use their own name so tests can run next to the user's copy.
        let name = if cfg!(feature = "trace") {
            w!("Local\\Dimly-trace")
        } else {
            w!("Local\\Dimly")
        };
        let _instance = CreateMutexW(None, false, name);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(running) = FindWindowW(w!("Dimly"), w!("Dimly")) {
                if let cli::Launch::Command(_) = launch {
                    // The running instance makes the change and does not open the flyout.
                    cli::send(running, &args);
                } else {
                    let mut pid = 0;
                    GetWindowThreadProcessId(running, Some(&mut pid));
                    let _ = AllowSetForegroundWindow(pid);
                    let _ = PostMessageW(Some(running), WM_OPEN, WPARAM(0), LPARAM(0));
                }
            }
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        ui::disable_input_methods();
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let instance = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("Dimly"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // Hidden top-level window rather than HWND_MESSAGE: it must receive broadcasts like TaskbarCreated.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("Dimly"),
            w!("Dimly"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .unwrap();
        theme_menu(hwnd);
        hotplug::register(hwnd);

        ENUMERATED_AT.set(Some(Instant::now()));
        let (displays, complete) = enumerate();
        COMPLETE.set(Some(complete));
        let entries = entries(displays, hwnd, &[]);
        let config = Config::load();
        ui::set_material(config.material);
        hotkeys::init(hwnd);
        hotkeys::register(&config.hotkeys);
        TRAY.set(Some(Tray::new(hwnd)));
        APP.set(Some(App {
            entries,
            unsent: HashMap::new(),
            config,
            linked_value: None,
            rows: None,
            groups: Vec::new(),
            panel: None,
            app_hold: None,
            closed_at: None,
            schedule: Default::default(),
            idle: Default::default(),
            pending: None,
        }));
        if let cli::Launch::Command(command) = launch {
            with_app(|a| a.command(command));
        }
        #[cfg(feature = "trace")]
        if let Some(v) = std::env::var("DIMLY_SET").ok().and_then(|v| v.parse().ok()) {
            with_app(|a| {
                let groups = a.groups();
                a.set_group(&groups[0], v);
            });
        }
        #[cfg(feature = "trace")]
        if trace::cycles() > 0 {
            CYCLES_LEFT.set(trace::cycles());
            SetTimer(
                Some(hwnd),
                1,
                trace::cycle_interval().as_millis() as u32,
                None,
            );
        }

        // Slint's loop also dispatches the tray window's messages, and idles without polling.
        ui::init();
        with_app(App::reset_idle);

        with_app(App::reschedule);
        with_app(App::watch_apps);
        #[cfg(feature = "trace")]
        if let Some((exe, ms)) = std::env::var("DIMLY_FRONT").ok().and_then(|v| {
            let (exe, ms) = v.split_once('=')?;
            Some((exe.to_owned(), ms.parse::<u64>().ok()?))
        }) {
            let front = Some((exe, "fake0".to_owned()));
            let again = front.clone();
            Timer::single_shot(Duration::from_millis(300), move || {
                with_app(|a| a.app_in_front(front))
            });
            // A change by the user, then the same app in front again, which keeps the change.
            Timer::single_shot(Duration::from_millis(300 + ms / 2), move || {
                adjust_all(5);
                defer(move || with_app(|a| a.app_in_front(again)));
            });
            Timer::single_shot(Duration::from_millis(300 + ms), || {
                with_app(|a| a.app_in_front(None))
            });
        }
        #[cfg(feature = "trace")]
        trace::event(&format!("startup complete={complete}"));
        if !complete {
            retry(hwnd);
        }
        #[cfg(feature = "trace")]
        trace::hooks(hwnd);
        #[cfg(feature = "trace")]
        if let Some(notches) = trace::scroll() {
            // Runs once the first reads have reported, so every shown row is ready.
            slint::Timer::single_shot(Duration::from_millis(500), move || scroll(notches));
        }
        #[cfg(feature = "trace")]
        if std::env::var_os("DIMLY_SETTINGS_SNAPSHOT").is_some() {
            defer(open_settings);
        }
        ui::trim_soon();
        slint::run_event_loop_until_quit().unwrap();
        with_app(|a| {
            if a.idle.dimmed {
                a.reset_idle();
                let until = Instant::now() + Duration::from_secs(1);
                while Instant::now() < until
                    && a.entries.iter().any(|e| e.worker.busy_for().is_some())
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        });
        hotkeys::unregister();
        drop(TRAY.take());
        APP.set(None);
    }
}
