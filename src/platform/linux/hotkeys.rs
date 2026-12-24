//! Hotkeys are KDE's global shortcuts: KWin matches the keys, and Dimly only hears of its own.
use super::bus;
use crate::config::{Action, Hotkey};
use crate::hotkeys::{
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_DIVIDE, VK_F1, VK_F24, VK_NUMPAD0, run, title,
};
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::platform::scancode::PhysicalKeyExtScancode;
use std::cell::Cell;
use std::ffi::CString;
use std::fs::File;
use std::os::unix::fs::FileExt;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use xkbcommon_dl::{
    xkb_context_flags, xkb_keymap_compile_flags, xkb_keymap_format, xkbcommon_option,
};

const SERVICE: &str = "org.kde.kglobalaccel";
const ACCEL: bus::Object = (SERVICE, "/kglobalaccel", "org.kde.KGlobalAccel");
/// Trace builds have their own shortcuts, as tests can run next to the user's copy.
const COMPONENT: &str = if cfg!(feature = "trace") {
    "dimly_trace"
} else {
    "dimly"
};
const COMPONENT_OBJECT: bus::Object = (
    SERVICE,
    if cfg!(feature = "trace") {
        "/component/dimly_trace"
    } else {
        "/component/dimly"
    },
    "org.kde.kglobalaccel.Component",
);
/// Makes the shortcut work, with the given keys instead of those KDE remembers.
const SET_PRESENT_NO_AUTOLOADING: u32 = 2 | 4;
/// Only notes the keys as the shortcut's default ones.
const IS_DEFAULT: u32 = 8;

/// Qt's codes for the keyboard's brightness keys.
const BRIGHTNESS_KEYS: [(Action, i32); 2] =
    [(Action::Up, 0x0100_00B2), (Action::Down, 0x0100_00B3)];
/// Plasma's power manager.
const POWER: &str = "org_kde_powerdevil";

/// A shortcut's key.
type Key = (Vec<i32>,);
/// A shortcut of KDE's: its id and name, those of its component and context, its keys and its
/// default ones.
type Info = (
    String,
    String,
    String,
    String,
    String,
    String,
    Vec<i32>,
    Vec<i32>,
);

/// Qt's codes for the modifiers.
const SHIFT: i32 = 0x0200_0000;
const KEYPAD: i32 = 0x2000_0000;
const MODIFIERS: [(u32, i32); 4] = [
    (MOD_SHIFT, SHIFT),
    (MOD_CONTROL, 0x0400_0000),
    (MOD_ALT, 0x0800_0000),
    (MOD_WIN, 0x1000_0000),
];
/// Qt's codes for the keys that type nothing.
const F1: i32 = 0x0100_0030;
const KEYS: [(u32, i32); 11] = [
    (0x08, 0x0100_0003), // Backspace
    (0x2D, 0x0100_0006), // Insert
    (0x2E, 0x0100_0007), // Delete
    (0x24, 0x0100_0010), // Home
    (0x23, 0x0100_0011), // End
    (0x25, 0x0100_0012), // Left
    (0x26, 0x0100_0013), // Up
    (0x27, 0x0100_0014), // Right
    (0x28, 0x0100_0015), // Down
    (0x21, 0x0100_0016), // PageUp
    (0x22, 0x0100_0017), // PageDown
];
/// Runs of keys, with Linux's code for the first one and Windows' codes for all. Windows' depend on
/// the layout for punctuation; these are those of US keyboards.
const POSITIONS: [(u32, &[u8]); 9] = [
    (2, b"1234567890\xBD\xBB"),
    (16, b"QWERTYUIOP\xDB\xDD"),
    (30, b"ASDFGHJKL\xBA\xDE\xC0"),
    (43, b"\xDCZXCVBNM\xBC\xBE\xBF"),
    (55, b"\x6A"),
    (71, b"\x67\x68\x69\x6D\x64\x65\x66\x6B\x61\x62\x63\x60\x6E"),
    (86, b"\xE2"),
    (98, b"\x6F"),
    (121, b"\x6C"),
];
const NUMPAD: &[u8; 16] = b"0123456789*+,-./";

thread_local! {
    /// Linux's code for the last key pressed in the settings window.
    static PRESSED: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Runs the hotkeys, again and again while one is held down as on Windows.
pub fn watch() {
    bus::listen(bus::signal(COMPONENT_OBJECT, ""), |message| {
        let header = message.header();
        let member = header.member().map(|m| m.as_str());
        if let Some("globalShortcutPressed" | "globalShortcutRepeated") = member
            && let Ok((_, id, _)) = bus::read::<(String, String, i64)>(&message)
        {
            if let Ok(id) = id.parse() {
                crate::hotkeys::pressed(id);
            } else if let Some((action, _)) = BRIGHTNESS_KEYS.iter().find(|k| k.0.name() == id) {
                run(*action);
            }
        }
    });
}

/// Has the keyboard's brightness keys run Dimly's steps instead of the power manager's, or no longer.
/// Both have shortcuts for them, of which KDE runs the oldest; the lock screen only runs the power
/// manager's.
pub fn take_brightness_keys(on: bool) {
    for (action, code) in BRIGHTNESS_KEYS {
        let (id, key) = (action.name(), key(code));
        let drop = |component: &str, id: &str| bus::call(ACCEL, "unregister", &(component, id));
        if !on {
            let _ = drop(COMPONENT, &id);
            continue;
        }
        let theirs = owners(&key).into_iter().find(|info| info.2 == POWER);
        let Some((name, title, _, power, _, _, keys, defaults)) = theirs else {
            bind(&id, action, vec![key]);
            continue;
        };
        let theirs = [POWER, &name, &power, &title];
        let [keys, defaults] = [keys, defaults].map(|k| k.into_iter().map(self::key).collect());
        let _ = drop(POWER, &name);
        bind(&id, action, vec![key.clone()]);
        let _ = set(&theirs, &defaults, IS_DEFAULT);
        // Before Plasma 6.7, a key can only have one shortcut, which then stays the power manager's.
        if !set(&theirs, &keys, SET_PRESENT_NO_AUTOLOADING).is_ok_and(|set| set.contains(&key)) {
            let _ = drop(COMPONENT, &id);
            let _ = set(&theirs, &keys, SET_PRESENT_NO_AUTOLOADING);
        }
    }
}

/// Fails when another app already owns the combination.
pub fn register(id: i32, hotkey: &Hotkey) -> bool {
    let codes = codes(hotkey.modifiers, hotkey.vk);
    let keys = codes.into_iter().map(key).collect();
    bind(&id.to_string(), hotkey.action, keys)
}

fn bind(id: &str, action: Action, keys: Vec<Key>) -> bool {
    // KDE accepts combinations that are taken, so ask first.
    let taken = |key| owners(key).iter().any(|info| info.2 != COMPONENT);
    if keys.is_empty() || keys.iter().any(taken) {
        return false;
    }
    let action = [COMPONENT, id, "Dimly", &title(action)];
    set(&action, &keys, SET_PRESENT_NO_AUTOLOADING).is_ok()
}

/// Gives a shortcut, which may be new, its keys, and returns those it got. `action` has the ids and
/// names of its component and itself, in KDE's order.
fn set(action: &[&str], keys: &Vec<Key>, flags: u32) -> zbus::Result<Vec<Key>> {
    bus::call(ACCEL, "doRegister", &action)?;
    bus::read(&bus::call(
        ACCEL,
        "setShortcutKeys",
        &(action, keys, flags),
    )?)
}

fn key(code: i32) -> Key {
    (vec![code, 0, 0, 0],)
}

/// The shortcuts that have a key.
fn owners(key: &Key) -> Vec<Info> {
    const EQUAL: (i32,) = (0,);
    bus::call(ACCEL, "globalShortcutsByKey", &(key, EQUAL))
        .and_then(|reply| bus::read(&reply))
        .unwrap_or_default()
}

pub fn unregister(id: i32) {
    let _ = bus::call(ACCEL, "unregister", &(COMPONENT, id.to_string()));
}

/// Notes which key an event of the settings window is for.
pub fn seen(event: &WindowEvent) {
    if let WindowEvent::KeyboardInput { event, .. } = event
        && event.state.is_pressed()
    {
        PRESSED.set(event.physical_key.to_scancode());
    }
}

/// Slint's modifiers are complete here.
pub fn with_held(modifiers: u32) -> u32 {
    modifiers
}

/// The numpad key being pressed: they type the same characters as other keys.
pub fn numpad_key() -> Option<u32> {
    pressed_key().filter(|vk| (VK_NUMPAD0..=VK_DIVIDE).contains(vk))
}

/// The key that types a punctuation character: the one being pressed.
pub fn punctuation_key(_: char) -> Option<u32> {
    pressed_key()
}

fn pressed_key() -> Option<u32> {
    let code = PRESSED.get()?;
    POSITIONS.iter().find_map(|&(first, keys)| {
        let vk = keys.get(code.checked_sub(first)? as usize)?;
        Some(u32::from(*vk))
    })
}

/// The character a key types.
pub fn key_char(vk: u32) -> Option<char> {
    match vk {
        0x30..=0x5A => char::from_u32(vk),
        VK_NUMPAD0..=VK_DIVIDE => Some(NUMPAD[(vk - VK_NUMPAD0) as usize].into()),
        _ => typed(vk).first()?[0].map(upper),
    }
}

/// Qt's codes for a combination, as KWin makes them from what the key types: without Shift if that
/// changes the character, except for letters. There is one for each of the user's layouts.
fn codes(modifiers: u32, vk: u32) -> Vec<i32> {
    let held = MODIFIERS.iter().filter(|m| modifiers & m.0 != 0);
    let held = held.fold(0, |all, m| all | m.1);
    let key = match vk {
        0x20 | 0x41..=0x5A => Some(vk as i32),
        VK_F1..=VK_F24 => Some(F1 + (vk - VK_F1) as i32),
        VK_NUMPAD0..=VK_DIVIDE => key_char(vk).map(|c| KEYPAD | c as i32),
        _ => KEYS.iter().find(|k| k.0 == vk).map(|k| k.1),
    };
    if let Some(key) = key {
        return vec![held | key];
    }
    let code = |[plain, shifted]: [Option<char>; 2]| match shifted {
        Some(c) if held & SHIFT != 0 && c.is_alphabetic() => Some(held | upper(c) as i32),
        Some(c) if held & SHIFT != 0 => Some(held & !SHIFT | c as i32),
        _ => plain.map(|c| held | upper(c) as i32),
    };
    let mut codes: Vec<i32> = typed(vk).into_iter().filter_map(code).collect();
    codes.sort();
    codes.dedup();
    codes
}

fn upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match upper.len() {
        1 => upper.next().unwrap_or(c),
        _ => c,
    }
}

/// What a key types without and with Shift, in each of the user's layouts.
fn typed(vk: u32) -> Vec<[Option<char>; 2]> {
    let position = POSITIONS.iter().find_map(|&(first, keys)| {
        let i = keys.iter().position(|&k| u32::from(k) == vk)?;
        Some(first + i as u32)
    });
    let (Some(position), Some(text), Some(xkb)) = (position, keymap(), xkbcommon_option()) else {
        return Vec::new();
    };
    // XKB counts keys from 8.
    let key = position + 8;
    // SAFETY: the keymap is checked, and used only until it is released.
    unsafe {
        let context = (xkb.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
        if context.is_null() {
            return Vec::new();
        }
        let keymap = (xkb.xkb_keymap_new_from_string)(
            context,
            text.as_ptr(),
            xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
            xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
        );
        let mut typed = Vec::new();
        if !keymap.is_null() {
            for layout in 0..(xkb.xkb_keymap_num_layouts_for_key)(keymap, key) {
                typed.push([0, 1].map(|level| {
                    let mut symbols = std::ptr::null();
                    let count = (xkb.xkb_keymap_key_get_syms_by_level)(
                        keymap,
                        key,
                        layout,
                        level,
                        &mut symbols,
                    );
                    let symbol = (count > 0).then(|| (xkb.xkb_keysym_to_utf32)(*symbols));
                    symbol.and_then(char::from_u32).filter(|&c| c != '\0')
                }));
            }
            (xkb.xkb_keymap_unref)(keymap);
        }
        (xkb.xkb_context_unref)(context);
        typed
    }
}

/// The keymap KWin tells every app about.
fn keymap() -> Option<CString> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Keymap>(&connection).ok()?;
    let seat: WlSeat = globals.bind(&queue.handle(), 1..=5, ()).ok()?;
    seat.get_keyboard(&queue.handle(), ());
    let mut keymap = Keymap(None);
    queue.roundtrip(&mut keymap).ok()?;
    keymap.0
}

struct Keymap(Option<CString>);

impl Dispatch<WlKeyboard, ()> for Keymap {
    fn event(
        keymap: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { fd, size, .. } = event {
            let mut text = vec![0; size as usize];
            let read = File::from(fd).read_exact_at(&mut text, 0);
            keymap.0 = read.ok().and_then(|()| {
                text.truncate(text.iter().position(|&b| b == 0)?);
                CString::new(text).ok()
            });
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Keymap {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Keymap: ignore WlSeat);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qt_codes() {
        assert_eq!(codes(MOD_CONTROL | MOD_ALT, 0x26), [0x0D00_0013]);
        assert_eq!(codes(MOD_CONTROL | MOD_SHIFT, 0x41), [0x0600_0041]);
        assert_eq!(codes(MOD_WIN, VK_F24), [0x1100_0047]);
        assert_eq!(codes(MOD_ALT, 0x6B), [0x2800_002B]);
    }

    #[test]
    fn pressed_keys() {
        for (code, vk) in [(2, 0x31), (12, 0xBD), (39, 0xBA), (52, 0xBE), (83, 0x6E)] {
            PRESSED.set(Some(code));
            assert_eq!(pressed_key(), Some(vk));
        }
        assert_eq!(numpad_key(), Some(0x6E));
        for code in [1, 14, 28, 42, 119] {
            PRESSED.set(Some(code));
            assert_eq!(pressed_key(), None);
        }
    }
}
