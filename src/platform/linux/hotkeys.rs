use crate::config::Hotkey;

/// Fails when another app already owns the combination.
pub fn register(_: i32, _: &Hotkey) -> bool {
    // TODO(linux): KGlobalAccel.
    false
}

pub fn unregister(_: i32) {}

/// Slint's modifiers are complete here.
pub fn with_held(modifiers: u32) -> u32 {
    modifiers
}

/// The numpad key being pressed: they type the same characters as other keys.
pub fn numpad_key() -> Option<u32> {
    None
}

/// The key that types a punctuation character.
pub fn punctuation_key(_: char) -> Option<u32> {
    None
}

/// The character a key types.
pub fn key_char(_: u32) -> Option<char> {
    None
}
