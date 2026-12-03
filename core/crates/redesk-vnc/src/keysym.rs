//! X11 keysyms for the keyboard path. Values come from the public X11 `keysymdef.h` registry and
//! RFC 6143 §7.5.4 (keysym numbers are a registry, not code).
//!
//! * [`char_to_keysym`]: a typed character. Latin-1 maps directly, everything else uses the
//!   Unicode keysym range `0x0100_0000 | codepoint`.
//! * [`scancode_to_keysym`]: a physical key by its wire scancode (set-1 make code plus the E0
//!   `extended` flag, see `platform-windows` `scancode.rs`). Layout independent: letters and
//!   digits resolve to the US position, used for Ctrl-combinations (where the platform gives no
//!   text) and as fallback.
//! * [`xt_keycode`]: the XT code QEMU's Extended Key Event wants (E0 keys are `0x80 | code`).

/// Keysym of a typed character; `None` for control characters that have no key (the caller maps
/// Enter / Tab / Backspace through scancodes).
pub fn char_to_keysym(c: char) -> Option<u32> {
    let cp = u32::from(c);
    match cp {
        0x0A | 0x0D => Some(0xFF0D), // Return
        0x09 => Some(0xFF09),        // Tab
        0x08 => Some(0xFF08),        // BackSpace
        0x00..=0x1F | 0x7F..=0x9F => None,
        0x20..=0x7E | 0xA0..=0xFF => Some(cp),
        _ => Some(0x0100_0000 | cp),
    }
}

/// US-layout keysym per set-1 make code (non-extended).
#[rustfmt::skip]
const BASE: &[(u16, u32)] = &[
    (0x01, 0xFF1B), // Escape
    (0x02, 0x31), (0x03, 0x32), (0x04, 0x33), (0x05, 0x34), (0x06, 0x35),
    (0x07, 0x36), (0x08, 0x37), (0x09, 0x38), (0x0A, 0x39), (0x0B, 0x30),
    (0x0C, 0x2D), (0x0D, 0x3D), (0x0E, 0xFF08), (0x0F, 0xFF09),
    (0x10, 0x71), (0x11, 0x77), (0x12, 0x65), (0x13, 0x72), (0x14, 0x74),
    (0x15, 0x79), (0x16, 0x75), (0x17, 0x69), (0x18, 0x6F), (0x19, 0x70),
    (0x1A, 0x5B), (0x1B, 0x5D), (0x1C, 0xFF0D), (0x1D, 0xFFE3), // Control_L
    (0x1E, 0x61), (0x1F, 0x73), (0x20, 0x64), (0x21, 0x66), (0x22, 0x67),
    (0x23, 0x68), (0x24, 0x6A), (0x25, 0x6B), (0x26, 0x6C),
    (0x27, 0x3B), (0x28, 0x27), (0x29, 0x60), (0x2A, 0xFFE1), // Shift_L
    (0x2B, 0x5C),
    (0x2C, 0x7A), (0x2D, 0x78), (0x2E, 0x63), (0x2F, 0x76), (0x30, 0x62),
    (0x31, 0x6E), (0x32, 0x6D), (0x33, 0x2C), (0x34, 0x2E), (0x35, 0x2F),
    (0x36, 0xFFE2), // Shift_R
    (0x37, 0xFFAA), // KP_Multiply
    (0x38, 0xFFE9), // Alt_L
    (0x39, 0x20), (0x3A, 0xFFE5), // Caps_Lock
    (0x3B, 0xFFBE), (0x3C, 0xFFBF), (0x3D, 0xFFC0), (0x3E, 0xFFC1), (0x3F, 0xFFC2),
    (0x40, 0xFFC3), (0x41, 0xFFC4), (0x42, 0xFFC5), (0x43, 0xFFC6), (0x44, 0xFFC7), // F1..F10
    (0x45, 0xFF7F), // Num_Lock
    (0x46, 0xFF14), // Scroll_Lock
    // Numpad: KP digit keysyms; the server applies its own NumLock state.
    (0x47, 0xFFB7), (0x48, 0xFFB8), (0x49, 0xFFB9), (0x4A, 0xFFAD),
    (0x4B, 0xFFB4), (0x4C, 0xFFB5), (0x4D, 0xFFB6), (0x4E, 0xFFAB),
    (0x4F, 0xFFB1), (0x50, 0xFFB2), (0x51, 0xFFB3), (0x52, 0xFFB0), (0x53, 0xFFAE),
    (0x56, 0x3C), // ISO extra key: less
    (0x57, 0xFFC8), (0x58, 0xFFC9), // F11 F12
    (0x64, 0xFFCA), (0x65, 0xFFCB), (0x66, 0xFFCC), (0x67, 0xFFCD), (0x68, 0xFFCE),
    (0x69, 0xFFCF), (0x6A, 0xFFD0), (0x6B, 0xFFD1), (0x6C, 0xFFD2), (0x6D, 0xFFD3),
    (0x6E, 0xFFD4), (0x76, 0xFFD5), // F13..F24
    (0x70, 0xFF27), // Hiragana_Katakana
    (0x79, 0xFF23), // Henkan
    (0x7B, 0xFF22), // Muhenkan
];

/// Keysym per E0-prefixed make code.
#[rustfmt::skip]
const EXTENDED: &[(u16, u32)] = &[
    (0x1C, 0xFF8D), // KP_Enter
    (0x1D, 0xFFE4), // Control_R
    (0x35, 0xFFAF), // KP_Divide
    (0x37, 0xFF61), // Print
    (0x38, 0xFFEA), // Alt_R (AltGr on layouts that have one)
    (0x45, 0xFF13), // Pause (the wire marker for E1 1D 45)
    (0x47, 0xFF50), (0x48, 0xFF52), (0x49, 0xFF55), (0x4B, 0xFF51), (0x4D, 0xFF53),
    (0x4F, 0xFF57), (0x50, 0xFF54), (0x51, 0xFF56), (0x52, 0xFF63), (0x53, 0xFFFF),
    (0x5B, 0xFFEB), (0x5C, 0xFFEC), (0x5D, 0xFF67), // Super_L Super_R Menu
    // Multimedia / browser keys (XF86 keysyms).
    (0x20, 0x1008_FF12), (0x2E, 0x1008_FF11), (0x30, 0x1008_FF13), // mute, vol-, vol+
    (0x19, 0x1008_FF17), (0x10, 0x1008_FF16), (0x24, 0x1008_FF15), (0x22, 0x1008_FF14),
    (0x6C, 0x1008_FF19), (0x6D, 0x1008_FF32), (0x6B, 0x1008_FF33), (0x21, 0x1008_FF1D),
    (0x6A, 0x1008_FF26), (0x69, 0x1008_FF27), (0x67, 0x1008_FF73), (0x68, 0x1008_FF28),
    (0x65, 0x1008_FF1B), (0x66, 0x1008_FF30), (0x32, 0x1008_FF18),
];

/// Keysym of the physical key at wire position `(scancode, extended)`.
pub fn scancode_to_keysym(scancode: u16, extended: bool) -> Option<u32> {
    let table = if extended { EXTENDED } else { BASE };
    table
        .iter()
        .find(|(sc, _)| *sc == scancode)
        .map(|(_, k)| *k)
}

/// XT keycode for QEMU's Extended Key Event. E0-prefixed keys are `0x80 | code`; Pause (wire
/// `0x45` extended marker) is QEMU's `0xC6`. `None` for codes that do not fit one byte.
pub fn xt_keycode(scancode: u16, extended: bool) -> Option<u32> {
    if scancode == 0 || scancode > 0x7F {
        return None;
    }
    match (scancode, extended) {
        (0x45, true) => Some(0xC6),
        (sc, true) => Some(0x80 | u32::from(sc)),
        (sc, false) => Some(u32::from(sc)),
    }
}

pub const KEYSYM_CONTROL_L: u32 = 0xFFE3;
pub const KEYSYM_RETURN: u32 = 0xFF0D;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chars_map_latin1_direct_and_others_to_unicode_range() {
        assert_eq!(char_to_keysym('a'), Some(0x61));
        assert_eq!(char_to_keysym('@'), Some(0x40));
        assert_eq!(char_to_keysym('\u{e9}'), Some(0xE9), "e acute is Latin-1");
        assert_eq!(char_to_keysym('\u{20AC}'), Some(0x0100_20AC), "euro sign");
        assert_eq!(char_to_keysym('\u{1F600}'), Some(0x0101_F600));
        assert_eq!(char_to_keysym('\n'), Some(0xFF0D));
        assert_eq!(char_to_keysym('\u{1}'), None);
        assert_eq!(char_to_keysym('\u{85}'), None, "C1 controls have no key");
    }

    #[test]
    fn scancodes_resolve_and_extended_differs() {
        assert_eq!(scancode_to_keysym(0x1E, false), Some(0x61));
        assert_eq!(scancode_to_keysym(0x1C, false), Some(0xFF0D));
        assert_eq!(scancode_to_keysym(0x1C, true), Some(0xFF8D), "numpad enter");
        assert_eq!(scancode_to_keysym(0x4B, true), Some(0xFF51), "left arrow");
        assert_eq!(scancode_to_keysym(0x4B, false), Some(0xFFB4), "numpad 4");
        assert_eq!(scancode_to_keysym(0x45, false), Some(0xFF7F), "NumLock");
        assert_eq!(scancode_to_keysym(0x45, true), Some(0xFF13), "Pause");
        assert_eq!(scancode_to_keysym(0x7F, false), None);
    }

    #[test]
    fn xt_codes() {
        assert_eq!(xt_keycode(0x1E, false), Some(0x1E));
        assert_eq!(xt_keycode(0x48, true), Some(0xC8));
        assert_eq!(xt_keycode(0x45, true), Some(0xC6));
        assert_eq!(xt_keycode(0, false), None);
        assert_eq!(xt_keycode(0x145, false), None);
    }
}
