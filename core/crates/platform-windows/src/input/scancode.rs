//! Virtual key <-> set-1 scancode table shared by the windowed and the grab keyboard path.
//!
//! "Wire" convention (what `InputEvent::Key` carries, what RDP/VNC expect): the hardware set-1
//! make code plus an `extended` (E0 prefix) flag.
//!
//! Windows deviates from the hardware for exactly one pair, so [`os_to_wire`] swaps it:
//! * NumLock: hardware `0x45` without E0; Windows reports `0x45` *with* the extended bit.
//! * Pause: hardware `E1 1D 45`; Windows reports `0x45` *without* the extended bit.
//!
//! On the wire Pause is therefore `(0x45, extended = true)` (a marker: E0 45 is not a real
//! hardware code) and the protocol layer expands it to the `E1 1D 45` sequence.
//!
//! "Fake" shift events Windows injects around numpad/arrow keys (scancode `0x22A`, `0x236`, ...)
//! carry a non-zero high byte other than `0xE0` and are dropped by [`os_to_wire`].

const NUMLOCK_SC: u16 = 0x45;

/// One physical key: virtual key, wire scancode, extended flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDef {
    pub vk: u16,
    pub scancode: u16,
    pub extended: bool,
}

const fn k(vk: u16, scancode: u16, extended: bool) -> KeyDef {
    KeyDef {
        vk,
        scancode,
        extended,
    }
}

/// All keys with a fixed layout-independent position. VK values per `winuser.h`.
#[rustfmt::skip]
pub static KEYS: &[KeyDef] = &[
    k(0x1B, 0x01, false), // Esc
    k(0x31, 0x02, false), k(0x32, 0x03, false), k(0x33, 0x04, false), k(0x34, 0x05, false),
    k(0x35, 0x06, false), k(0x36, 0x07, false), k(0x37, 0x08, false), k(0x38, 0x09, false),
    k(0x39, 0x0A, false), k(0x30, 0x0B, false), k(0xBD, 0x0C, false), k(0xBB, 0x0D, false),
    k(0x08, 0x0E, false), k(0x09, 0x0F, false),
    k(0x51, 0x10, false), k(0x57, 0x11, false), k(0x45, 0x12, false), k(0x52, 0x13, false),
    k(0x54, 0x14, false), k(0x59, 0x15, false), k(0x55, 0x16, false), k(0x49, 0x17, false),
    k(0x4F, 0x18, false), k(0x50, 0x19, false), k(0xDB, 0x1A, false), k(0xDD, 0x1B, false),
    k(0x0D, 0x1C, false), // Enter
    k(0xA2, 0x1D, false), // LCtrl
    k(0x41, 0x1E, false), k(0x53, 0x1F, false), k(0x44, 0x20, false), k(0x46, 0x21, false),
    k(0x47, 0x22, false), k(0x48, 0x23, false), k(0x4A, 0x24, false), k(0x4B, 0x25, false),
    k(0x4C, 0x26, false), k(0xBA, 0x27, false), k(0xDE, 0x28, false), k(0xC0, 0x29, false),
    k(0xA0, 0x2A, false), // LShift
    k(0xDC, 0x2B, false),
    k(0x5A, 0x2C, false), k(0x58, 0x2D, false), k(0x43, 0x2E, false), k(0x56, 0x2F, false),
    k(0x42, 0x30, false), k(0x4E, 0x31, false), k(0x4D, 0x32, false), k(0xBC, 0x33, false),
    k(0xBE, 0x34, false), k(0xBF, 0x35, false),
    k(0xA1, 0x36, false), // RShift
    k(0x6A, 0x37, false), // Numpad *
    k(0xA4, 0x38, false), // LAlt
    k(0x20, 0x39, false), k(0x14, 0x3A, false),
    k(0x70, 0x3B, false), k(0x71, 0x3C, false), k(0x72, 0x3D, false), k(0x73, 0x3E, false),
    k(0x74, 0x3F, false), k(0x75, 0x40, false), k(0x76, 0x41, false), k(0x77, 0x42, false),
    k(0x78, 0x43, false), k(0x79, 0x44, false),
    k(0x90, 0x45, false), // NumLock
    k(0x91, 0x46, false), // ScrollLock
    k(0x67, 0x47, false), k(0x68, 0x48, false), k(0x69, 0x49, false), k(0x6D, 0x4A, false),
    k(0x64, 0x4B, false), k(0x65, 0x4C, false), k(0x66, 0x4D, false), k(0x6B, 0x4E, false),
    k(0x61, 0x4F, false), k(0x62, 0x50, false), k(0x63, 0x51, false), k(0x60, 0x52, false),
    k(0x6E, 0x53, false),
    k(0xE2, 0x56, false), // OEM 102 (ISO extra key)
    k(0x7A, 0x57, false), k(0x7B, 0x58, false), // F11 F12
    k(0x7C, 0x64, false), k(0x7D, 0x65, false), k(0x7E, 0x66, false), k(0x7F, 0x67, false),
    k(0x80, 0x68, false), k(0x81, 0x69, false), k(0x82, 0x6A, false), k(0x83, 0x6B, false),
    k(0x84, 0x6C, false), k(0x85, 0x6D, false), k(0x86, 0x6E, false), k(0x87, 0x76, false),
    k(0x15, 0x70, false), // Kana
    k(0x1C, 0x79, false), k(0x1D, 0x7B, false), // Convert, NonConvert
    // Extended (E0) keys.
    k(0x0D, 0x1C, true),  // Numpad Enter (VK_RETURN too; see `scancode_to_vk`)
    k(0xA3, 0x1D, true),  // RCtrl
    k(0x6F, 0x35, true),  // Numpad /
    k(0x2C, 0x37, true),  // PrintScreen
    k(0xA5, 0x38, true),  // RAlt / AltGr
    k(0x13, 0x45, true),  // Pause (wire marker, see module docs)
    k(0x24, 0x47, true), k(0x26, 0x48, true), k(0x21, 0x49, true), k(0x25, 0x4B, true),
    k(0x27, 0x4D, true), k(0x23, 0x4F, true), k(0x28, 0x50, true), k(0x22, 0x51, true),
    k(0x2D, 0x52, true), k(0x2E, 0x53, true),
    k(0x5B, 0x5B, true), k(0x5C, 0x5C, true), k(0x5D, 0x5D, true), // LWin RWin Apps
    // Browser / media / launch keys.
    k(0xAD, 0x20, true), k(0xAE, 0x2E, true), k(0xAF, 0x30, true), k(0xB0, 0x19, true),
    k(0xB1, 0x10, true), k(0xB2, 0x24, true), k(0xB3, 0x22, true), k(0xB4, 0x6C, true),
    k(0xB5, 0x6D, true), k(0xB6, 0x6B, true), k(0xB7, 0x21, true),
    k(0xA6, 0x6A, true), k(0xA7, 0x69, true), k(0xA8, 0x67, true), k(0xA9, 0x68, true),
    k(0xAA, 0x65, true), k(0xAB, 0x66, true), k(0xAC, 0x32, true),
];

/// Maps a virtual key to its wire `(scancode, extended)`. Generic `VK_SHIFT`/`VK_CONTROL`/
/// `VK_MENU` map to the left key. `VK_RETURN` maps to the main Enter key.
pub fn vk_to_scancode(vk: u16) -> Option<(u16, bool)> {
    let vk = match vk {
        0x10 => 0xA0,
        0x11 => 0xA2,
        0x12 => 0xA4,
        other => other,
    };
    KEYS.iter()
        .find(|d| d.vk == vk)
        .map(|d| (d.scancode, d.extended))
}

/// Maps a wire `(scancode, extended)` to a virtual key. Numpad keys (no E0) resolve to the
/// `VK_NUMPADn` family, the E0 variants to navigation keys; `(0x1C, true)` is `VK_RETURN`.
pub fn scancode_to_vk(scancode: u16, extended: bool) -> Option<u16> {
    KEYS.iter()
        .find(|d| d.scancode == scancode && d.extended == extended)
        .map(|d| d.vk)
}

/// Converts what Windows reports (`KBDLLHOOKSTRUCT`, `lParam` of `WM_KEYDOWN`, WinUI
/// `KeyStatus`) to wire convention. `None` = drop the event (unknown scancode 0 or a fake
/// shift). `os_scancode` may carry an `0xE0` high byte, which sets `extended`.
pub fn os_to_wire(os_scancode: u16, os_extended: bool) -> Option<(u16, bool)> {
    let (sc, ext) = match os_scancode >> 8 {
        0x00 => (os_scancode, os_extended),
        0xE0 => (os_scancode & 0xFF, true),
        _ => return None,
    };
    match sc {
        0 => None,
        NUMLOCK_SC => Some((sc, !ext)),
        _ => Some((sc, ext)),
    }
}

/// Inverse of [`os_to_wire`] for the swapped NumLock/Pause pair: wire to the `(scancode,
/// extended)` pair Windows itself would report (used to inject keys with `SendInput`).
pub fn wire_to_os(scancode: u16, extended: bool) -> (u16, bool) {
    match scancode {
        NUMLOCK_SC => (scancode, !extended),
        _ => (scancode, extended),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_no_duplicate_position_or_vk_except_enter() {
        for (i, a) in KEYS.iter().enumerate() {
            for b in &KEYS[i + 1..] {
                assert!(
                    !(a.scancode == b.scancode && a.extended == b.extended),
                    "dup position {a:?}"
                );
                if a.vk == b.vk {
                    assert_eq!(a.vk, 0x0D, "only Enter has two positions: {a:?}");
                }
            }
        }
    }

    #[test]
    fn round_trip_for_every_key() {
        for d in KEYS {
            assert_eq!(scancode_to_vk(d.scancode, d.extended), Some(d.vk), "{d:?}");
            if d.vk != 0x0D || !d.extended {
                assert_eq!(
                    vk_to_scancode(d.vk),
                    Some((d.scancode, d.extended)),
                    "{d:?}"
                );
            }
        }
    }

    #[test]
    fn special_cases() {
        assert_eq!(
            vk_to_scancode(0x25),
            Some((0x4B, true)),
            "Left arrow is E0 4B"
        );
        assert_eq!(
            vk_to_scancode(0x64),
            Some((0x4B, false)),
            "Numpad4 is plain 4B"
        );
        assert_eq!(
            vk_to_scancode(0x11),
            Some((0x1D, false)),
            "generic Ctrl = LCtrl"
        );
        assert_eq!(scancode_to_vk(0x1C, true), Some(0x0D));
        // Windows: NumLock = 0x45 + E0, Pause = 0x45 plain. Wire is the opposite.
        assert_eq!(os_to_wire(0x45, true), Some((0x45, false)), "NumLock");
        assert_eq!(os_to_wire(0x45, false), Some((0x45, true)), "Pause marker");
        assert_eq!(wire_to_os(0x45, false), (0x45, true));
        assert_eq!(os_to_wire(0xE038, false), Some((0x38, true)), "E0 prefix");
        assert_eq!(os_to_wire(0x22A, true), None, "fake shift dropped");
        assert_eq!(os_to_wire(0, false), None);
    }
}
