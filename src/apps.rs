//! Brightness per app: the displays of the monitor showing a chosen app, or all of them, are held
//! at a level while it is in the foreground. Windows reports foreground changes and window moves through WinEvent
//! hooks, installed only while there are rules.
use crate::ui::{AppRule, SettingsWindow};
use crate::{App, with_app};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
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
    /// The exe name and monitor of the last app in front, other than Dimly and the taskbar.
    static FRONT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

impl App {
    /// Watches the foreground while there are rules, and applies the rule of the app in front.
    pub fn watch_apps(&mut self) {
        let on = !self.config.apps.is_empty();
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
        if let Some(front) = in_front() {
            FRONT.set(front);
        }
        self.hold_front();
    }

    /// Holds the displays for `front`, the exe name and monitor of the app now in front. The same
    /// app coming back, as after the flyout, does not undo a change the user made meanwhile.
    pub fn app_in_front(&mut self, front: Option<(String, String)>) {
        if FRONT.with_borrow(|f| *f != front) {
            FRONT.set(front);
            self.hold_front();
        }
    }

    fn hold_front(&mut self) {
        let hold = FRONT.with_borrow(|front| {
            let (exe, monitor) = front.as_ref()?;
            let rule = self.config.apps.iter().find(|r| r.0 == *exe)?;
            Some((monitor.clone(), rule.1))
        });
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("app hold {hold:?}"));
        if self.app_hold != hold {
            self.rehold(|a| a.app_hold = hold);
        }
    }

    /// Makes a change to what is held, then sends the displays whose level it changed.
    fn rehold(&mut self, change: impl FnOnce(&mut Self)) {
        let before: Vec<_> = (0..self.entries.len()).map(|i| self.held(i)).collect();
        change(self);
        for (i, before) in before.into_iter().enumerate() {
            if self.held(i) != before
                && let Some(value) = self.entries[i].value
                && !self.prefs(i).hidden
            {
                self.set(i, value);
            }
        }
        self.update_rows();
    }

    /// The level display `i` is held at by the app in front.
    pub fn held(&self, i: usize) -> Option<u32> {
        let (monitor, level) = self.app_hold.as_ref()?;
        let here = *monitor == self.entries[i].monitor && !monitor.is_empty();
        (here || !self.config.app_monitor_only).then_some(*level)
    }

    /// A change by the user ends an app's hold, starting from its level.
    pub fn end_app_hold(&mut self) {
        for i in 0..self.entries.len() {
            if let Some(level) = self.held(i) {
                self.entries[i].value = Some(level);
            }
        }
        self.app_hold = None;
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
fn in_front() -> Option<Option<(String, String)>> {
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
    Some(exe(hwnd).zip(crate::ddc::gdi_device_name(monitor)))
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
fn running() -> Vec<String> {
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

/// Connects the Apps page of the settings window.
pub fn bind(ui: &SettingsWindow) {
    with_app(|a| {
        ui.set_app_rules(rules(&a.config.apps));
        ui.set_app_monitor_only(a.config.app_monitor_only);
    });
    ui.on_app_monitor_only_toggled(|on| {
        with_app(|a| {
            a.rehold(|a| a.config.app_monitor_only = on);
            a.config.save();
        })
    });
    let weak = ui.as_weak();
    ui.on_apps_requested(move || {
        let Some(ui) = weak.upgrade() else { return };
        let taken = with_app(|a| {
            a.config
                .apps
                .iter()
                .map(|r| r.0.clone())
                .collect::<Vec<_>>()
        });
        let apps = running().into_iter().filter(|exe| !taken.contains(exe));
        let choices = std::iter::once("Add an app…".into()).chain(apps.map(SharedString::from));
        ui.set_running_apps(ModelRc::new(VecModel::from_iter(choices)));
    });
    let weak = ui.as_weak();
    ui.on_app_added(move |exe| edit(&weak, |apps| apps.push((exe.to_string(), 50))));
    ui.on_app_changed(|i, level| {
        with_app(|a| {
            if let Some(rule) = a.config.apps.get_mut(i as usize) {
                rule.1 = level.clamp(0, 100) as u32;
            }
            a.config.save();
        })
    });
    let weak = ui.as_weak();
    ui.on_app_removed(move |i| {
        edit(&weak, |apps| {
            apps.remove(i as usize);
        })
    });
}

fn rules(apps: &[(String, u32)]) -> ModelRc<AppRule> {
    let rules = apps.iter().map(|(exe, level)| AppRule {
        exe: exe.into(),
        level: *level as i32,
    });
    ModelRc::new(VecModel::from_iter(rules))
}

fn edit(ui: &slint::Weak<SettingsWindow>, f: impl FnOnce(&mut Vec<(String, u32)>)) {
    let Some(ui) = ui.upgrade() else { return };
    with_app(|a| {
        f(&mut a.config.apps);
        a.config.save();
        ui.set_app_rules(rules(&a.config.apps));
        a.watch_apps();
    });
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
