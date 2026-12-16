#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ddc;
mod display;
mod flyout;
#[cfg(feature = "trace")]
mod trace;
mod tray;
mod wmi;
mod worker;

use flyout::Row;
use slint::{Model, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};
use tray::{Tray, WM_TRAY};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;
use worker::{WM_BRIGHTNESS, Worker};

/// A tray click pressed this soon after the flyout closed is the click that closed it.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
const ID_EXIT: usize = 1;

struct Entry {
    name: String,
    value: Option<u32>,
    worker: Worker,
}

struct App {
    entries: Vec<Entry>,
    rows: Option<Rc<VecModel<Row>>>,
    closed_at: Option<Instant>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    // Kept out of APP: shell calls can dispatch incoming sent messages, so it is only borrowed shared.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static EXIT: Cell<bool> = const { Cell::new(false) };
    static SKIP_CLICK: Cell<bool> = const { Cell::new(false) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    #[cfg(feature = "trace")]
    static CYCLES_LEFT: Cell<u32> = const { Cell::new(0) };
}

fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> T {
    APP.with_borrow_mut(|a| f(a.as_mut().unwrap()))
}

fn row(e: &Entry) -> Row {
    Row {
        name: e.name.as_str().into(),
        value: e.value.unwrap_or(0) as i32,
        ready: e.value.is_some(),
    }
}

fn open_flyout() {
    let anchor = TRAY.with_borrow(|t| t.as_ref().and_then(Tray::icon_rect));
    let rows = with_app(|a| {
        for e in &a.entries {
            e.worker.refresh();
        }
        let rows = Rc::new(VecModel::from(
            a.entries.iter().map(row).collect::<Vec<_>>(),
        ));
        a.rows = Some(rows.clone());
        rows
    });
    flyout::run(rows, anchor, |i, v| {
        with_app(|a| {
            a.entries[i].worker.set(v);
            a.entries[i].value = Some(v);
        })
    });
    with_app(|a| {
        a.rows = None;
        a.closed_at = Some(Instant::now());
    });
}

fn on_brightness(i: usize, value: isize) {
    with_app(|a| {
        let Some(e) = a.entries.get_mut(i) else {
            return;
        };
        if value >= 0 {
            e.value = Some(value as u32);
        }
        if let Some(rows) = &a.rows {
            rows.set_row_data(i, row(e));
        }
    });
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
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
        EXIT.set(cmd.0 as usize == ID_EXIT);
        // Required after TrackPopupMenu so the menu dismisses properly; also wakes the loop to exit.
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// Tray callbacks arrive as sent messages, which GetMessageW dispatches without returning,
/// so a posted message is needed to wake the main loop.
fn request_open(hwnd: HWND) {
    OPEN.set(true);
    let _ = unsafe { PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp.0 as u32 {
            WM_LBUTTONDOWN => {
                let busy = with_app(|a| {
                    a.rows.is_some() || a.closed_at.is_some_and(|t| t.elapsed() < REOPEN_GUARD)
                });
                SKIP_CLICK.set(busy);
            }
            WM_LBUTTONUP if !SKIP_CLICK.replace(false) => {
                // The shell lets us take the foreground only while handling its click, so the
                // flyout shown afterwards is activated and gets focus-loss events.
                let _ = unsafe { SetForegroundWindow(hwnd) };
                request_open(hwnd);
            }
            WM_RBUTTONUP => show_menu(hwnd),
            _ => {}
        },
        WM_BRIGHTNESS => on_brightness(wp.0, lp.0),
        #[cfg(feature = "trace")]
        WM_TIMER => {
            let left = CYCLES_LEFT.get();
            CYCLES_LEFT.set(left.saturating_sub(1));
            if left == 0 {
                let _ = unsafe { KillTimer(Some(hwnd), 1) };
            } else {
                request_open(hwnd);
            }
        }
        m if m == TASKBAR_CREATED.get() => TRAY.with_borrow(|t| t.iter().for_each(Tray::add)),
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

        let entries = ddc::enumerate()
            .into_iter()
            .chain(wmi::enumerate())
            .enumerate()
            .map(|(i, d)| Entry {
                name: d.name,
                value: None,
                worker: Worker::spawn(i, d.backend, hwnd),
            })
            .collect();
        TRAY.set(Some(Tray::new(hwnd)));
        APP.set(Some(App {
            entries,
            rows: None,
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

        let mut msg = MSG::default();
        while !EXIT.get() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if OPEN.replace(false) {
                open_flyout();
            }
        }
        TRAY.set(None);
        APP.set(None);
    }
}
