//! Global hotkeys.
use crate::config::{Action, Config, Hotkey};
use crate::platform;
use crate::platform::hotkeys::{key_char, numpad_key, punctuation_key, with_held};
use crate::ui::{SettingsWindow, Shortcut};
use slint::platform::Key;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;

/// The MOD_* flags of RegisterHotKey, which settings.txt has on every system.
pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;
/// Windows' virtual-key codes, likewise.
pub const VK_NUMPAD0: u32 = 0x60;
pub const VK_DIVIDE: u32 = 0x6F;
pub const VK_F1: u32 = 0x70;
pub const VK_F24: u32 = 0x87;

/// The actions on the Hotkeys page, in order, with their icon.
fn actions(config: &Config) -> Vec<(Action, &'static str)> {
    let mut actions = vec![
        (Action::Up, "\u{E706}"),
        (Action::Down, "\u{EC8A}"),
        (Action::Off, "\u{E7F4}"),
    ];
    let presets = config.presets.iter();
    actions.extend(presets.map(|&v| (Action::Preset(v), "\u{E734}")));
    actions
}

pub fn title(action: Action) -> String {
    match action {
        Action::Up => "Increase brightness".into(),
        Action::Down => "Decrease brightness".into(),
        Action::Off => "Turn off displays".into(),
        Action::Preset(v) => format!("Set brightness to {v}%"),
    }
}

const IN_USE: &str = "In use by another app";
const USED_BY_OTHER: &str = "Used by the other shortcut";
const ADD_MODIFIER: &str = if cfg!(windows) {
    "Add Ctrl, Alt, Shift or Win"
} else {
    "Add Ctrl, Alt, Shift or Meta"
};
const WIN: &str = if cfg!(windows) { "Win + " } else { "Meta + " };

/// The keys, besides letters, digits, punctuation and F1-F24, with their Slint and display names.
const KEYS: [(Key, u32, &str); 12] = [
    (Key::UpArrow, 0x26, "Up"),
    (Key::DownArrow, 0x28, "Down"),
    (Key::LeftArrow, 0x25, "Left"),
    (Key::RightArrow, 0x27, "Right"),
    (Key::Home, 0x24, "Home"),
    (Key::End, 0x23, "End"),
    (Key::PageUp, 0x21, "PageUp"),
    (Key::PageDown, 0x22, "PageDown"),
    (Key::Insert, 0x2D, "Insert"),
    (Key::Delete, 0x2E, "Delete"),
    (Key::Backspace, 0x08, "Backspace"),
    (Key::Space, 0x20, "Space"),
];

thread_local! {
    /// The hotkeys that are registered, with their ids.
    static ACTIVE: RefCell<Vec<(i32, Action)>> = const { RefCell::new(Vec::new()) };
    /// The actions the last `register` could not register.
    static FAILED: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

/// Replaces the registered hotkeys with `hotkeys`, returning the actions that could not be
/// registered, such as when another app already owns the combination.
pub fn register(hotkeys: &[Hotkey]) -> Vec<Action> {
    unregister();
    let mut failed = Vec::new();
    for (i, hotkey) in hotkeys.iter().enumerate() {
        let id = i as i32 + 1;
        let ok = platform::hotkeys::register(id, hotkey);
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
            platform::hotkeys::unregister(id);
        }
    });
}

/// Runs the hotkey registered with the given id.
pub fn pressed(id: i32) {
    let action = ACTIVE.with_borrow(|active| {
        active
            .iter()
            .find(|(i, _)| *i == id)
            .map(|&(_, action)| action)
    });
    if let Some(action) = action {
        run(action);
    }
}

pub fn run(action: Action) {
    match action {
        Action::Up => crate::adjust_all(crate::with_app(|a| a.config.step as i32)),
        Action::Down => crate::adjust_all(-crate::with_app(|a| a.config.step as i32)),
        Action::Off => crate::turn_off_displays(),
        Action::Preset(v) => crate::set_all(|_| v as i32),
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
    platform::window::capture_shortcuts(ui.window(), row >= 0);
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
        let error = (action, ADD_MODIFIER);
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
    platform::window::capture_shortcuts(ui.window(), false);
}

fn used_by_other(config: &Config, action: Action, shortcut: (u32, u32)) -> bool {
    config
        .hotkeys
        .iter()
        .any(|h| h.action != action && (h.modifiers, h.vk) == shortcut)
}

/// Shows each action's shortcut, with `error` or why it is not registered.
fn refresh(ui: &SettingsWindow, config: &Config, error: Option<(Action, &str)>) {
    let rows = actions(config).into_iter().map(|(action, icon)| {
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
            title: title(action).into(),
            keys: hotkey.map_or_else(Default::default, |h| label(h.modifiers, h.vk).into()),
            error: message.into(),
        }
    });
    ui.set_shortcuts(ModelRc::new(VecModel::from_iter(rows)));
}

fn function_key(vk: u32) -> bool {
    (VK_F1..=VK_F24).contains(&vk)
}

/// The virtual-key code for a key's Slint text, if it can be a shortcut.
fn virtual_key(c: char) -> Option<u32> {
    let f1 = char::from(Key::F1);
    if (f1..=char::from(Key::F24)).contains(&c) {
        return Some(VK_F1 + (c as u32 - f1 as u32));
    }
    if let Some(key) = KEYS.iter().find(|k| char::from(k.0) == c) {
        return Some(key.1);
    }
    if c.is_control() {
        return None;
    }
    if let Some(vk) = numpad_key() {
        return Some(vk);
    }
    if c.is_ascii_alphanumeric() {
        return Some(c.to_ascii_uppercase() as u32);
    }
    punctuation_key(c)
}

/// A shortcut as shown, such as "Ctrl + Alt + F12".
fn label(modifiers: u32, vk: u32) -> String {
    let prefix: String = [
        (MOD_CONTROL, "Ctrl + "),
        (MOD_ALT, "Alt + "),
        (MOD_SHIFT, "Shift + "),
        (MOD_WIN, WIN),
    ]
    .iter()
    .filter(|m| modifiers & m.0 != 0)
    .map(|m| m.1)
    .collect();
    let key = if function_key(vk) {
        format!("F{}", vk - VK_F1 + 1)
    } else if let Some(key) = KEYS.iter().find(|k| k.1 == vk) {
        key.2.into()
    } else {
        let numpad = (VK_NUMPAD0..=VK_DIVIDE).contains(&vk);
        match key_char(vk) {
            Some(c) if numpad => format!("Num {c}"),
            Some(c) => c.into(),
            None => format!("Key {vk:#x}"),
        }
    };
    prefix + &key
}
