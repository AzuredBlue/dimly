//! A hidden window receives the tray's, the shell's and the system's messages, which Slint's loop
//! also dispatches, and calls into the shared code.
pub mod apps;
pub mod config;
mod ddc;
pub mod fonts;
pub mod hotkeys;
mod hotplug;
pub mod idle;
pub mod time;
pub mod tray;
pub mod window;
mod wmi;

use crate::App;
use crate::cli::{self, Launch};
use crate::display::Display;
use crate::{defer, flyout, open_flyout, open_settings, restyle, scroll, with_app};
use std::cell::Cell;
use std::mem::transmute;
use tray::{TRAY, Tray, WM_TRAY};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::PtInRect;
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Memory::{
    SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::Ime::ImmDisableIME;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCSTR, w};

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

thread_local! {
    /// The hidden window.
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static SKIP_CLICK: Cell<bool> = const { Cell::new(false) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    /// The wheel hook, and the tray icon rect it was installed for.
    static HOOK: Cell<Option<(HHOOK, RECT)>> = const { Cell::new(None) };
    /// Less than a wheel notch over the tray icon.
    static SCROLLED: Cell<i32> = const { Cell::new(0) };
}

/// Prepares the process and its hidden window. Returns false if Dimly is already running, after
/// passing the launch on to it.
pub fn start(launch: &Launch, args: &[String]) -> bool {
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
                if let Launch::Command(_) = launch {
                    // The running instance makes the change and does not open the flyout.
                    send(running, args);
                } else {
                    let mut pid = 0;
                    GetWindowThreadProcessId(running, Some(&mut pid));
                    let _ = AllowSetForegroundWindow(pid);
                    let _ = PostMessageW(Some(running), WM_OPEN, WPARAM(0), LPARAM(0));
                }
            }
            return false;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        disable_input_methods();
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
        WINDOW.set(hwnd);
        theme_menu(hwnd);
        hotplug::register(hwnd);
    }
    true
}

/// Nothing to do: the hidden window already listens.
pub fn listen() {}

/// Before the first window: input methods load Windows' text-input stack (~3 MB that stays) the
/// first time a window takes focus, as the flyout does. City search is in Latin script; display
/// names can be pasted.
fn disable_input_methods() {
    let _ = unsafe { ImmDisableIME(0) };
}

/// The displays, and whether they are all there: false when a monitor Windows shows could not be
/// opened yet, as right after sign-in or a display change.
pub fn enumerate() -> (Vec<Display>, bool) {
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
    (displays, complete)
}

pub fn turn_off_displays() {
    let (command, off) = (WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
    let _ = unsafe { PostMessageW(Some(HWND_BROADCAST), WM_SYSCOMMAND, command, off) };
}

pub fn accent() -> slint::Color {
    let (mut abgr, mut len) = (0u32, size_of::<u32>() as u32);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\DWM"),
            w!("AccentColor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut abgr).cast()),
            Some(&mut len),
        )
    };
    if read.is_err() {
        return slint::Color::from_rgb_u8(0, 0x78, 0xd4);
    }
    let [r, g, b, _] = abgr.to_le_bytes();
    slint::Color::from_rgb_u8(r, g, b)
}

/// Gives Dimly's memory pages back to Windows; they return when used.
pub fn trim_memory() {
    let flags = SETPROCESSWORKINGSETSIZEEX_FLAGS(0);
    let _ =
        unsafe { SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, flags) };
}

pub fn open_url(url: &str) {
    let url = HSTRING::from(url);
    unsafe { ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL) };
}

/// A GUI executable has no console unless its caller redirected stdout.
pub fn attach_console() {
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_err() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Sends the arguments to the running instance, which parses and makes the change.
fn send(hwnd: HWND, args: &[String]) {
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
unsafe fn receive(lp: LPARAM) -> Option<cli::Command> {
    let data = unsafe { (lp.0 as *const COPYDATASTRUCT).as_ref()? };
    if data.lpData.is_null() {
        return None;
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(data.lpData as *const u8, data.cbData as usize) };
    cli::receive(std::str::from_utf8(bytes).ok()?)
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
            ID_OFF => crate::turn_off_displays(),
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
        crate::trace::log("hook install");
    }
}

fn remove_hook() {
    if let Some((hook, _)) = HOOK.take() {
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
        #[cfg(feature = "trace")]
        crate::trace::log("hook uninstall");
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
                let recent = with_app(|a| {
                    a.closed_at
                        .is_some_and(|t| t.elapsed() < crate::REOPEN_GUARD)
                });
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
        WM_OPEN => defer(open_flyout),
        WM_WHEEL => {
            let mut rest = SCROLLED.get();
            let notches = crate::notches(&mut rest, wp.0 as u16 as i16 as i32);
            SCROLLED.set(rest);
            if notches != 0 {
                scroll(notches);
            }
        }
        // Both deferred: they can arrive while the app is borrowed.
        WM_COPYDATA => {
            if let Some(command) = unsafe { receive(lp) } {
                defer(move || with_app(|a| a.command(command)));
            }
            return LRESULT(1);
        }
        WM_HOTKEY => {
            let id = wp.0 as i32;
            defer(move || crate::hotkeys::pressed(id));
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
            crate::trace::event(&format!("display change {msg:#x}"));
            crate::display_changed();
        }
        // Signing out or shutting down: Windows can end the process once this returns.
        WM_ENDSESSION if wp.0 != 0 => crate::release(),
        // Deferred: it can arrive while the app is borrowed.
        WM_TIMECHANGE => defer(|| with_app(App::reschedule)),
        WM_DWMCOLORIZATIONCOLORCHANGED => defer(restyle),
        WM_SETTINGCHANGE if tray::is_theme_change(lp) => {
            defer(restyle);
            theme_menu(hwnd);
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
