//! Global hotkeys, registered on the hidden window: no hooks and nothing polled at idle.
use crate::config::{Action, Hotkey};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
};

thread_local! {
    /// The window hotkeys are registered on.
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    /// The hotkeys that are registered, with their ids.
    static ACTIVE: RefCell<Vec<(i32, Action)>> = const { RefCell::new(Vec::new()) };
}

/// Sets the window the hotkeys are registered on.
pub fn init(hwnd: HWND) {
    WINDOW.set(hwnd.0 as isize);
}

/// Replaces the registered hotkeys with `hotkeys`, returning the actions that could not be
/// registered, such as when another app already owns the combination.
pub fn register(hotkeys: &[Hotkey]) -> Vec<Action> {
    unregister();
    let hwnd = HWND(WINDOW.get() as _);
    let mut failed = Vec::new();
    for (i, hotkey) in hotkeys.iter().enumerate() {
        let id = i as i32 + 1;
        let ok = unsafe {
            RegisterHotKey(
                Some(hwnd),
                id,
                HOT_KEY_MODIFIERS(hotkey.modifiers),
                hotkey.vk,
            )
        }
        .is_ok();
        #[cfg(feature = "trace")]
        crate::trace::log(&format!(
            "hotkey {} {:#x} {:#x} {}",
            hotkey.action.name(),
            hotkey.modifiers,
            hotkey.vk,
            if ok { "registered" } else { "failed" }
        ));
        if ok {
            ACTIVE.with_borrow_mut(|active| active.push((id, hotkey.action)));
        } else {
            failed.push(hotkey.action);
        }
    }
    failed
}

pub fn unregister() {
    ACTIVE.with_borrow_mut(|active| {
        for (id, _) in active.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(Some(HWND(WINDOW.get() as _)), id);
            }
        }
    });
}

/// Runs the hotkey with the given id, as the system reports it in WM_HOTKEY.
pub fn pressed(id: usize) {
    let action = ACTIVE.with_borrow(|active| {
        active
            .iter()
            .find(|(i, _)| *i == id as i32)
            .map(|&(_, action)| action)
    });
    match action {
        Some(Action::Up) => crate::adjust_all(crate::with_app(|a| a.config.step as i32)),
        Some(Action::Down) => crate::adjust_all(-crate::with_app(|a| a.config.step as i32)),
        None => {}
    }
}
