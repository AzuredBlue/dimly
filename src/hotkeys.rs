//! Global hotkeys, registered on the hidden window: no hooks and nothing polled at idle.
use crate::config::{Action, Config, Hotkey};
use crate::ui::{SettingsWindow, Shortcut};
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// The actions on the Hotkeys page, in order, with their icon and title.
fn actions(config: &Config) -> Vec<(Action, &'static str, String)> {
    let mut actions = vec![
        (Action::Up, "\u{E706}", "Increase brightness".into()),
        (Action::Down, "\u{EC8A}", "Decrease brightness".into()),
        (Action::Off, "\u{E7F4}", "Turn off displays".into()),
    ];
    let presets = config.presets.iter().map(|&v| {
        (
            Action::Preset(v),
            "\u{E734}",
            format!("Set brightness to {v}%"),
        )
    });
    actions.extend(presets);
    actions
}

const IN_USE: &str = "In use by another app";
const USED_BY_OTHER: &str = "Used by the other shortcut";

/// The keys, besides letters, digits, punctuation and F1-F24, with their Slint and display names.
const KEYS: [(Key, VIRTUAL_KEY, &str); 12] = [
    (Key::UpArrow, VK_UP, "Up"),
    (Key::DownArrow, VK_DOWN, "Down"),
    (Key::LeftArrow, VK_LEFT, "Left"),
    (Key::RightArrow, VK_RIGHT, "Right"),
    (Key::Home, VK_HOME, "Home"),
    (Key::End, VK_END, "End"),
    (Key::PageUp, VK_PRIOR, "PageUp"),
    (Key::PageDown, VK_NEXT, "PageDown"),
    (Key::Insert, VK_INSERT, "Insert"),
    (Key::Delete, VK_DELETE, "Delete"),
    (Key::Backspace, VK_BACK, "Backspace"),
    (Key::Space, VK_SPACE, "Space"),
];

thread_local! {
    /// The window hotkeys are registered on.
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    /// The hotkeys that are registered, with their ids.
    static ACTIVE: RefCell<Vec<(i32, Action)>> = const { RefCell::new(Vec::new()) };
    /// The actions the last `register` could not register.
    static FAILED: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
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
    FAILED.with_borrow_mut(|f| f.clone_from(&failed));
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
        Some(Action::Off) => crate::turn_off_displays(),
        Some(Action::Preset(v)) => crate::set_all(|_| v as i32),
        None => {}
    }
}

/// Connects the Hotkeys page of the settings window.
pub fn bind(ui: &SettingsWindow) {
    let weak = ui.as_weak();
    ui.on_record_requested(move |row| {
        if let Some(ui) = weak.upgrade() {
            record(&ui, row);
        }
    });
    let weak = ui.as_weak();
    ui.on_shortcut_pressed(move |text, modifiers| {
        if let Some(ui) = weak.upgrade() {
            key_pressed(&ui, &text, modifiers as u32);
        }
    });
    let weak = ui.as_weak();
    ui.on_shortcut_cleared(move |row| {
        if let Some(ui) = weak.upgrade() {
            assign(&ui, action(row), None);
        }
    });
    crate::with_app(|a| refresh(ui, &a.config, None));
}

fn action(row: i32) -> Action {
    crate::with_app(|a| actions(&a.config)[row as usize].0)
}

/// Drops the hotkeys of removed presets and lists the presets' rows.
pub fn presets_changed(ui: &SettingsWindow, config: &mut Config) {
    let presets = &config.presets;
    let removed = |h: &Hotkey| matches!(h.action, Action::Preset(v) if !presets.contains(&v));
    config.hotkeys.retain(|h| !removed(h));
    register(&config.hotkeys);
    refresh(ui, config, None);
}

/// Starts recording the shortcut in `row`, or stops recording if -1. Hotkeys are off while
/// recording, so that pressing one captures it.
pub fn record(ui: &SettingsWindow, row: i32) {
    if row < 0 && ui.get_recording() < 0 {
        return;
    }
    crate::with_app(|a| {
        if row < 0 {
            register(&a.config.hotkeys);
        } else {
            unregister();
        }
        ui.set_recording(row);
        refresh(ui, &a.config, None);
    });
}

fn key_pressed(ui: &SettingsWindow, text: &str, modifiers: u32) {
    let Some(c) = text.chars().next() else { return };
    let action = action(ui.get_recording());
    let modifiers = with_held(modifiers);
    if c == char::from(Key::Escape) {
        return record(ui, -1);
    }
    if modifiers == 0 && (c == char::from(Key::Backspace) || c == char::from(Key::Delete)) {
        return assign(ui, action, None);
    }
    let Some(vk) = virtual_key(c) else { return };
    if modifiers == 0 && !function_key(vk) {
        let error = (action, "Add Ctrl, Alt, Shift or Win");
        return crate::with_app(|a| refresh(ui, &a.config, Some(error)));
    }
    assign(ui, action, Some((modifiers, vk)));
}

/// Gives `action` a shortcut, or none, and ends recording. One that cannot be used is not kept.
fn assign(ui: &SettingsWindow, action: Action, shortcut: Option<(u32, u32)>) {
    crate::with_app(|a| {
        let mut error = None;
        if shortcut.is_some_and(|s| used_by_other(&a.config, action, s)) {
            register(&a.config.hotkeys);
            error = Some((action, USED_BY_OTHER));
        } else {
            let (old, mut hotkeys): (Vec<_>, Vec<_>) = std::mem::take(&mut a.config.hotkeys)
                .into_iter()
                .partition(|h| h.action == action);
            hotkeys.extend(shortcut.map(|(modifiers, vk)| Hotkey {
                action,
                modifiers,
                vk,
            }));
            a.config.hotkeys = hotkeys;
            if register(&a.config.hotkeys).contains(&action) {
                a.config.hotkeys.retain(|h| h.action != action);
                a.config.hotkeys.extend(old);
                register(&a.config.hotkeys);
                error = Some((action, IN_USE));
            } else {
                a.config.save();
            }
        }
        ui.set_recording(-1);
        refresh(ui, &a.config, error);
    });
}

fn used_by_other(config: &Config, action: Action, shortcut: (u32, u32)) -> bool {
    config
        .hotkeys
        .iter()
        .any(|h| h.action != action && (h.modifiers, h.vk) == shortcut)
}

/// Shows each action's shortcut, with `error` or why it is not registered.
fn refresh(ui: &SettingsWindow, config: &Config, error: Option<(Action, &str)>) {
    let rows = actions(config).into_iter().map(|(action, icon, title)| {
        let hotkey = config.hotkeys.iter().find(|h| h.action == action);
        let failed = FAILED.with_borrow(|f| f.contains(&action));
        let message = match (error, hotkey) {
            (Some((a, message)), _) if a == action => message,
            (_, Some(h)) if failed && used_by_other(config, action, (h.modifiers, h.vk)) => {
                USED_BY_OTHER
            }
            (_, Some(_)) if failed => IN_USE,
            _ => "",
        };
        Shortcut {
            icon: icon.into(),
            title: title.into(),
            keys: hotkey.map_or_else(Default::default, |h| label(h.modifiers, h.vk).into()),
            error: message.into(),
        }
    });
    ui.set_shortcuts(ModelRc::new(VecModel::from_iter(rows)));
}

fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0.into()) < 0 }
}

/// Adds the modifiers Windows reports as held: Slint takes Ctrl+Alt for AltGr, and drops them,
/// when the two change the character.
fn with_held(modifiers: u32) -> u32 {
    [
        (VK_CONTROL, MOD_CONTROL),
        (VK_MENU, MOD_ALT),
        (VK_SHIFT, MOD_SHIFT),
        (VK_LWIN, MOD_WIN),
        (VK_RWIN, MOD_WIN),
    ]
    .iter()
    .filter(|m| held(m.0))
    .fold(modifiers, |all, m| all | m.1.0)
}

fn function_key(vk: u32) -> bool {
    (VK_F1.0.into()..=VK_F24.0.into()).contains(&vk)
}

/// The virtual-key code for a key's Slint text, if it can be a shortcut.
fn virtual_key(c: char) -> Option<u32> {
    let f1 = char::from(Key::F1);
    if (f1..=char::from(Key::F24)).contains(&c) {
        return Some(u32::from(VK_F1.0) + (c as u32 - f1 as u32));
    }
    if let Some(key) = KEYS.iter().find(|k| char::from(k.0) == c) {
        return Some(key.1.0.into());
    }
    if c.is_control() {
        return None;
    }
    // The numpad types the same characters as other keys.
    if let Some(vk) = (VK_NUMPAD0.0..=VK_DIVIDE.0).find(|&vk| held(VIRTUAL_KEY(vk))) {
        return Some(vk.into());
    }
    if c.is_ascii_alphanumeric() {
        return Some(c.to_ascii_uppercase() as u32);
    }
    // Punctuation, on the current keyboard layout.
    let scan = unsafe { VkKeyScanW(u16::try_from(c).ok()?) };
    (scan != -1).then_some(scan as u32 & 0xff)
}

/// A shortcut as shown, such as "Ctrl + Alt + F12".
fn label(modifiers: u32, vk: u32) -> String {
    let prefix: String = [
        (MOD_CONTROL, "Ctrl + "),
        (MOD_ALT, "Alt + "),
        (MOD_SHIFT, "Shift + "),
        (MOD_WIN, "Win + "),
    ]
    .iter()
    .filter(|m| modifiers & m.0.0 != 0)
    .map(|m| m.1)
    .collect();
    let key = if function_key(vk) {
        format!("F{}", vk - u32::from(VK_F1.0) + 1)
    } else if let Some(key) = KEYS.iter().find(|k| u32::from(k.1.0) == vk) {
        key.2.into()
    } else {
        // The top bit marks a dead key.
        let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0xffff;
        let numpad = (VK_NUMPAD0.0.into()..=VK_DIVIDE.0.into()).contains(&vk);
        match char::from_u32(c).filter(|&c| c != '\0') {
            Some(c) if numpad => format!("Num {c}"),
            Some(c) => c.into(),
            None => format!("Key {vk:#x}"),
        }
    };
    prefix + &key
}
