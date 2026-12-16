#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod ddc;
mod display;
mod flyout;
mod settings;
#[cfg(feature = "trace")]
mod trace;
mod tray;
mod ui;
mod wmi;
mod worker;

use config::Config;
use slint::{Model, VecModel};
use std::cell::{Cell, RefCell};
use std::mem::transmute;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tray::{Tray, WM_TRAY};
use ui::{DisplaySettings, Row};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCSTR, PCWSTR, w};
use worker::{WM_BRIGHTNESS, Worker};

/// A tray click pressed this soon after the flyout closed is the click that closed it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
const ID_SETTINGS: usize = 1;
const ID_EXIT: usize = 2;

struct Entry {
    id: String,
    detected: String,
    value: Option<u32>,
    worker: Worker,
}

struct App {
    entries: Vec<Entry>,
    config: Config,
    /// While the flyout is open: its rows, and the entries each row controls.
    rows: Option<Rc<VecModel<Row>>>,
    groups: Vec<Vec<usize>>,
    closed_at: Option<Instant>,
}

impl App {
    fn name(&self, i: usize) -> &str {
        let e = &self.entries[i];
        match self.config.display(&e.id) {
            Some(p) if !p.name.is_empty() => &p.name,
            _ => &e.detected,
        }
    }

    /// The entries behind each flyout row: one per shown display, or all of them when linked.
    fn groups(&self) -> Vec<Vec<usize>> {
        let shown: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                !self
                    .config
                    .display(&self.entries[i].id)
                    .is_some_and(|p| p.hidden)
            })
            .collect();
        if self.config.linked && shown.len() > 1 {
            return vec![shown];
        }
        shown.into_iter().map(|i| vec![i]).collect()
    }

    fn row(&self, group: &[usize]) -> Row {
        let value = group.iter().find_map(|&i| self.entries[i].value);
        Row {
            name: match group {
                [i] => self.name(*i),
                _ => "All displays",
            }
            .into(),
            value: value.unwrap_or(0) as i32,
            ready: value.is_some(),
        }
    }
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    // Kept out of APP: shell calls can dispatch incoming sent messages, so it is only borrowed shared.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static SKIP_CLICK: Cell<bool> = const { Cell::new(false) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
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
    let anchor = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect));
    let rows = with_app(|a| {
        for e in &a.entries {
            e.worker.refresh();
        }
        a.groups = a.groups();
        let rows = Rc::new(VecModel::from_iter(a.groups.iter().map(|g| a.row(g))));
        a.rows = Some(rows.clone());
        rows
    });
    flyout::show(
        rows,
        anchor,
        flyout::Callbacks {
            set: Box::new(|row, v| {
                with_app(|a| {
                    for &i in &a.groups[row] {
                        a.entries[i].worker.set(v);
                        a.entries[i].value = Some(v);
                    }
                })
            }),
            settings: Box::new(open_settings),
            closed: Box::new(|| {
                with_app(|a| {
                    a.rows = None;
                    a.closed_at = Some(Instant::now());
                })
            }),
        },
    );
}

fn open_settings() {
    let (displays, linked) = with_app(|a| {
        let displays = (0..a.entries.len())
            .map(|i| {
                let e = &a.entries[i];
                let prefs = a.config.display(&e.id);
                DisplaySettings {
                    detected: e.detected.as_str().into(),
                    name: prefs.map_or("", |p| &p.name).into(),
                    shown: !prefs.is_some_and(|p| p.hidden),
                }
            })
            .collect();
        (displays, a.config.linked)
    });
    settings::show(
        displays,
        linked,
        |linked| {
            with_app(|a| {
                a.config.linked = linked;
                a.config.save();
            })
        },
        |i, name, shown| {
            with_app(|a| {
                let id = a.entries[i].id.clone();
                let prefs = a.config.display_mut(&id);
                prefs.name = name.replace(['\t', '\r', '\n'], " ").trim().into();
                prefs.hidden = !shown;
                a.config.save();
            })
        },
    );
}

fn on_brightness(i: usize, value: isize) {
    with_app(|a| {
        let Some(e) = a.entries.get_mut(i) else {
            return;
        };
        if value >= 0 {
            e.value = Some(value as u32);
        }
        if let Some(model) = &a.rows {
            for (r, group) in a.groups.iter().enumerate() {
                model.set_row_data(r, a.row(group));
            }
        }
    });
}

/// Runs `f` from Slint's event loop, which windows must be created from.
fn defer(f: fn()) {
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
            ID_EXIT => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }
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
            _ => {}
        },
        WM_BRIGHTNESS => on_brightness(wp.0, lp.0),
        WM_SETTINGCHANGE
            if lp.0 != 0
                && unsafe { PCWSTR(lp.0 as *const u16).to_string() }
                    .is_ok_and(|s| s == "ImmersiveColorSet") =>
        {
            theme_menu(hwnd)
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
        m if m == WM_DPICHANGED || m == WM_SETTINGCHANGE && tray::is_theme_change(lp) => {
            TRAY.with_borrow(|t| t.iter().for_each(Tray::refresh))
        }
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
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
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

        let entries = ddc::enumerate()
            .into_iter()
            .chain(wmi::enumerate())
            .enumerate()
            .map(|(i, d)| Entry {
                id: d.id,
                detected: d.name,
                value: None,
                worker: Worker::spawn(i, d.backend, hwnd),
            })
            .collect();
        TRAY.set(Some(Tray::new(hwnd)));
        APP.set(Some(App {
            entries,
            config: Config::load(),
            rows: None,
            groups: Vec::new(),
            closed_at: None,
        }));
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
        #[cfg(feature = "trace")]
        if std::env::var_os("DIMLY_SETTINGS_SNAPSHOT").is_some() {
            defer(open_settings);
        }
        slint::run_event_loop_until_quit().unwrap();
        drop(TRAY.take());
        APP.set(None);
    }
}
