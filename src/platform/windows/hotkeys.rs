//! Hotkeys are registered on the hidden window: no hooks and nothing polled at idle.
use crate::config::Hotkey;
use slint::winit_030::winit::event::WindowEvent;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// Fails when another app already owns the combination.
pub fn register(id: i32, hotkey: &Hotkey) -> bool {
    let modifiers = HOT_KEY_MODIFIERS(hotkey.modifiers);
    unsafe { RegisterHotKey(Some(super::WINDOW.get()), id, modifiers, hotkey.vk) }.is_ok()
}

pub fn unregister(id: i32) {
    unsafe {
        let _ = UnregisterHotKey(Some(super::WINDOW.get()), id);
    }
}

/// Windows tells which keys are held at any time.
pub fn seen(_: &WindowEvent) {}

fn held(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0.into()) < 0 }
}

/// Adds the modifiers Windows reports as held: Slint takes Ctrl+Alt for AltGr, and drops them,
/// when the two change the character.
pub fn with_held(modifiers: u32) -> u32 {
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

/// Laptops handle these keys themselves.
pub fn take_brightness_keys(_: bool) {}

/// The numpad key being pressed: they type the same characters as other keys.
pub fn numpad_key() -> Option<u32> {
    (VK_NUMPAD0.0..=VK_DIVIDE.0)
        .find(|&vk| held(VIRTUAL_KEY(vk)))
        .map(u32::from)
}

/// The key that types a punctuation character on the current keyboard layout.
pub fn punctuation_key(c: char) -> Option<u32> {
    let scan = unsafe { VkKeyScanW(u16::try_from(c).ok()?) };
    (scan != -1).then_some(scan as u32 & 0xff)
}

/// The character a key types.
pub fn key_char(vk: u32) -> Option<char> {
    // The top bit marks a dead key.
    let c = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0xffff;
    char::from_u32(c).filter(|&c| c != '\0')
}
