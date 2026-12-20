//! Pure-Rust XKB keymap generation and level-zero keysym lookup for the
//! virtual keyboard protocol. Modifiers are explicit key events from the
//! consumer, matching the X11 agent's input contract.
use std::collections::BTreeMap;
use std::io;
use wkb::{NamedKey, WKB};

pub struct Keymap {
    xkb: String,
    keysyms: BTreeMap<u32, u32>,
}

impl Keymap {
    pub fn new() -> io::Result<Self> {
        let wkb = WKB::new_from_string(include_str!("../protocols/us-pc105.xkb"))
            .map_err(|_| io::Error::other("failed to parse embedded XKB keymap"))?;
        let xkb = wkb.as_xkb_string();
        if xkb.is_empty() || xkb.len() > 1024 * 1024 {
            return Err(io::Error::other("invalid XKB keymap"));
        }
        let mut keysyms = BTreeMap::new();
        // Skip keypad codes: WKB collapses keypad variants onto the main
        // NamedKey identities (KP_Left -> ArrowLeft), and the main key is
        // the level-zero keycode the X11-compatible input contract expects.
        for code in (0..=255u32).filter(|code| !is_keypad(*code)) {
            if let Some(character) = wkb.level_char(code, 0, 0) {
                keysyms.entry(char_to_keysym(character)).or_insert(code);
            }
            let named = wkb.level_named_key(code, 0, 0);
            if let Some(keysym) = named_to_keysym(named) {
                keysyms.entry(keysym).or_insert(code);
            }
        }
        Ok(Self { xkb, keysyms })
    }

    pub fn xkb(&self) -> &str {
        &self.xkb
    }

    pub fn keycode(&self, keysym: u32) -> Option<u32> {
        self.keysyms.get(&keysym).copied()
    }
}

fn is_keypad(code: u32) -> bool {
    matches!(code, 55 | 71..=83 | 96 | 98)
}

fn char_to_keysym(character: char) -> u32 {
    let code = character as u32;
    if code <= 0xff {
        code
    } else {
        0x0100_0000 | code
    }
}

fn named_to_keysym(key: NamedKey) -> Option<u32> {
    Some(match key {
        NamedKey::Space => 0x20,
        NamedKey::Enter => 0xff0d,
        NamedKey::Tab => 0xff09,
        NamedKey::Backspace => 0xff08,
        NamedKey::Escape => 0xff1b,
        NamedKey::Delete => 0xffff,
        NamedKey::Insert => 0xff63,
        NamedKey::ArrowLeft => 0xff51,
        NamedKey::ArrowRight => 0xff53,
        NamedKey::ArrowUp => 0xff52,
        NamedKey::ArrowDown => 0xff54,
        NamedKey::Home => 0xff50,
        NamedKey::End => 0xff57,
        NamedKey::PageUp => 0xff55,
        NamedKey::PageDown => 0xff56,
        NamedKey::F1 => 0xffbe,
        NamedKey::F2 => 0xffbf,
        NamedKey::F3 => 0xffc0,
        NamedKey::F4 => 0xffc1,
        NamedKey::F5 => 0xffc2,
        NamedKey::F6 => 0xffc3,
        NamedKey::F7 => 0xffc4,
        NamedKey::F8 => 0xffc5,
        NamedKey::F9 => 0xffc6,
        NamedKey::F10 => 0xffc7,
        NamedKey::F11 => 0xffc8,
        NamedKey::F12 => 0xffc9,
        NamedKey::F13 => 0xffca,
        NamedKey::F14 => 0xffcb,
        NamedKey::F15 => 0xffcc,
        NamedKey::F16 => 0xffcd,
        NamedKey::F17 => 0xffce,
        NamedKey::F18 => 0xffcf,
        NamedKey::F19 => 0xffd0,
        NamedKey::F20 => 0xffd1,
        NamedKey::F21 => 0xffd2,
        NamedKey::F22 => 0xffd3,
        NamedKey::F23 => 0xffd4,
        NamedKey::F24 => 0xffd5,
        NamedKey::F25 => 0xffd6,
        NamedKey::F26 => 0xffd7,
        NamedKey::F27 => 0xffd8,
        NamedKey::F28 => 0xffd9,
        NamedKey::F29 => 0xffda,
        NamedKey::F30 => 0xffdb,
        NamedKey::F31 => 0xffdc,
        NamedKey::F32 => 0xffdd,
        NamedKey::F33 => 0xffde,
        NamedKey::F34 => 0xffdf,
        NamedKey::F35 => 0xffe0,
        NamedKey::LeftShift => 0xffe1,
        NamedKey::RightShift => 0xffe2,
        NamedKey::LeftControl => 0xffe3,
        NamedKey::RightControl => 0xffe4,
        NamedKey::LeftMeta => 0xffe7,
        NamedKey::RightMeta => 0xffe8,
        NamedKey::LeftAlt => 0xffe9,
        NamedKey::RightAlt => 0xffea,
        NamedKey::LeftSuper => 0xffeb,
        NamedKey::RightSuper => 0xffec,
        NamedKey::LeftHyper => 0xffed,
        NamedKey::RightHyper => 0xffee,
        NamedKey::CapsLock => 0xffe5,
        NamedKey::NumLock => 0xff7f,
        NamedKey::ScrollLock => 0xff14,
        NamedKey::PrintScreen => 0xff61,
        NamedKey::Pause => 0xff13,
        NamedKey::SysReq => 0xff15,
        NamedKey::ContextMenu => 0xff67,
        _ => return None,
    })
}

/// XKB modifier masks: Shift=1, Lock=2, Control=4, Mod1=8, Mod2=16,
/// Mod3=32, Mod4=64, Mod5=128.
pub const SHIFT_MASK: u32 = 1;
pub const LOCK_MASK: u32 = 2;
pub const CONTROL_MASK: u32 = 4;
pub const ALT_MASK: u32 = 8;
pub const SUPER_MASK: u32 = 64;

/// Return the XKB modifier bit activated by a level-zero modifier keycode.
/// Non-modifier keys return None. Caps/Num/Scroll Lock toggle a locked bit
/// instead of contributing a depressed bit.
pub fn modifier_for_keysym(keysym: u32) -> Option<Modifier> {
    Some(match keysym {
        0xffe1 | 0xffe2 => Modifier::Depressed(SHIFT_MASK),
        0xffe3 | 0xffe4 => Modifier::Depressed(CONTROL_MASK),
        0xffe9 | 0xffea => Modifier::Depressed(ALT_MASK),
        0xffe7 | 0xffe8 | 0xffeb | 0xffec => Modifier::Depressed(SUPER_MASK),
        0xffed | 0xffee => Modifier::Depressed(0x20),
        0xffe5 => Modifier::Locked(LOCK_MASK),
        0xff7f => Modifier::Locked(16),
        0xff14 => Modifier::Locked(32),
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Depressed(u32),
    Locked(u32),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_level_zero_keysyms() {
        let keymap = Keymap::new().unwrap();
        assert!(!keymap.xkb().is_empty());
        assert_eq!(keymap.keycode(0x61), Some(30)); // a
        assert_eq!(keymap.keycode(0x31), Some(2)); // 1
        assert_eq!(keymap.keycode(0x20), Some(57)); // space
        assert_eq!(keymap.keycode(0xff0d), Some(28)); // Return
        assert_eq!(keymap.keycode(0xffe1), Some(42)); // Shift_L
        assert_eq!(keymap.keycode(0xffe3), Some(29)); // Control_L
        assert_eq!(keymap.keycode(0xff1b), Some(1)); // Escape
        assert_eq!(keymap.keycode(0xff51), Some(105)); // Left
        // Shifted symbols and unknown keysyms are not level-zero.
        assert_eq!(keymap.keycode(0x41), None); // A
        assert_eq!(keymap.keycode(0x21), None); // !
        assert_eq!(keymap.keycode(0), None);
    }
}
