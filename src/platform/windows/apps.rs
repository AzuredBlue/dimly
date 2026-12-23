//! Windows reports foreground changes and window moves through WinEvent hooks.
use crate::with_app;
use std::cell::Cell;
use std::collections::BTreeSet;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, EnumWindows, GW_OWNER, GetClassNameW,
    GetForegroundWindow, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsWindowVisible, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};
use windows::core::{BOOL, PWSTR};

thread_local! {
    static HOOKS: Cell<Option<[HWINEVENTHOOK; 2]>> = const { Cell::new(None) };
}

/// Why apps cannot have their own brightness: Windows always tells which one is in front.
pub fn error() -> Option<&'static str> {
    None
}

/// Starts or stops reporting the app in front.
pub fn watch(on: bool) {
    if on && HOOKS.get().is_none() {
        let hook = |event| unsafe {
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            SetWinEventHook(event, event, None, Some(changed), 0, 0, flags)
        };
        HOOKS.set(Some([
            hook(EVENT_SYSTEM_FOREGROUND),
            hook(EVENT_SYSTEM_MOVESIZEEND),
        ]));
    } else if !on && let Some(hooks) = HOOKS.take() {
        for hook in hooks {
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // The hook can run while the app is borrowed.
    if let Some(front) = in_front() {
        crate::defer(move || with_app(|a| a.app_in_front(front)));
    }
}

/// The exe name and monitor of the foreground window, or `None` for Dimly and the taskbar, which
/// leave the hold as it is: clicking the tray icon makes the taskbar the foreground window.
pub fn in_front() -> Option<Option<(String, String)>> {
    let hwnd = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut class = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    let class = String::from_utf16_lossy(&class[..len]);
    if pid == unsafe { GetCurrentProcessId() } || TASKBAR.contains(&class.as_str()) {
        return None;
    }
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    Some(exe(hwnd).zip(super::ddc::gdi_device_name(monitor)))
}

const TASKBAR: [&str; 4] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
];

/// The lowercase file name of the program that owns `hwnd`.
fn exe(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    let read = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    read.ok()?;
    let path = String::from_utf16_lossy(&path[..len as usize]);
    Some(path.rsplit('\\').next()?.to_lowercase())
}

/// The programs with a window on the taskbar, other than Dimly.
pub fn running() -> Vec<String> {
    unsafe extern "system" fn add(hwnd: HWND, list: LPARAM) -> BOOL {
        let mut cloaked = 0u32;
        let shown = unsafe {
            IsWindowVisible(hwnd).as_bool()
                && GetWindow(hwnd, GW_OWNER).is_err()
                && GetWindowTextLengthW(hwnd) > 0
                && DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok()
                && cloaked == 0
        };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if shown
            && pid != unsafe { GetCurrentProcessId() }
            && let Some(exe) = exe(hwnd)
        {
            unsafe { (*(list.0 as *mut BTreeSet<String>)).insert(exe) };
        }
        true.into()
    }
    let mut list = BTreeSet::new();
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut list as isize)) };
    list.into_iter().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "needs a desktop with windows"]
    fn running() {
        let apps = super::running();
        println!("{apps:?}");
        assert!(
            apps.iter()
                .all(|a| a.ends_with(".exe") && *a == a.to_lowercase())
        );
        assert!(!apps.is_empty());
    }
}
