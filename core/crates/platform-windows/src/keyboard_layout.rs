//! Keyboard layout identifiers for the RDP client info (`keyboardLayout`).
//!
//! RDP wants the KLID as a number (`0x0409` en-US, `0x0407` de-DE, `0x0000040C` fr-FR,
//! `0x00010407` de-DE (IBM)). [`current_thread_klid`] is exact (`GetKeyboardLayoutNameW`, the
//! calling thread's active layout); [`klid_from_hkl`] derives it from an `HKL` of another thread
//! and is exact for default layouts (high word = language), best effort for variant layouts.

use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, GetKeyboardLayoutNameW};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// KLID used when nothing better is known: en-US.
pub const FALLBACK_KLID: u32 = 0x0409;

/// Primary language id (low word of the KLID / `HKL`).
pub fn langid_from_hkl(hkl: isize) -> u16 {
    (hkl & 0xFFFF) as u16
}

/// Derives the KLID from an `HKL` value.
/// * `0xF00n_LLLL`: layout variant `n` of language `LLLL` -> `0x000n_LLLL`.
/// * Otherwise (default layout `LLLL_LLLL`, IME `0xE0nn_LLLL`): the language id.
pub fn klid_from_hkl(hkl: isize) -> u32 {
    let hi = ((hkl >> 16) & 0xFFFF) as u32;
    let lang = u32::from(langid_from_hkl(hkl));
    if hi & 0xF000 == 0xF000 {
        ((hi & 0x0FFF) << 16) | lang
    } else {
        lang
    }
}

/// Exact KLID of the calling thread's active layout, e.g. `0x0409`.
pub fn current_thread_klid() -> Option<u32> {
    let mut name = [0u16; 9]; // KL_NAMELENGTH: 8 hex digits + NUL
    // SAFETY: `name` is the required writable 9-unit buffer.
    unsafe { GetKeyboardLayoutNameW(&mut name) }.ok()?;
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    u32::from_str_radix(&String::from_utf16_lossy(&name[..end]), 16).ok()
}

/// KLID of the foreground window's thread (the layout the user is typing with), falling back
/// to [`FALLBACK_KLID`].
pub fn foreground_klid() -> u32 {
    // SAFETY: no pointer arguments; thread 0 (no foreground window) means the current layout.
    let hkl = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) };
    match klid_from_hkl(hkl.0 as isize) {
        0 => FALLBACK_KLID,
        klid => klid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn klid_derivation() {
        assert_eq!(klid_from_hkl(0x0409_0409), 0x0409);
        assert_eq!(klid_from_hkl(0x0407_0407), 0x0407);
        assert_eq!(klid_from_hkl(0xF001_0407u32 as isize), 0x0001_0407);
        assert_eq!(klid_from_hkl(0xE001_0411u32 as isize), 0x0411, "ja-JP IME");
        assert_eq!(langid_from_hkl(0x0000_040C), 0x040C);
    }

    #[test]
    fn current_layout_matches_hkl_of_this_thread() {
        let klid = current_thread_klid().expect("GetKeyboardLayoutNameW");
        // SAFETY: thread id 0 = the calling thread.
        let hkl = unsafe { GetKeyboardLayout(0) }.0 as isize;
        assert_eq!(
            klid & 0xFFFF,
            u32::from(langid_from_hkl(hkl)),
            "klid {klid:#x}"
        );
        assert_ne!(foreground_klid(), 0);
    }
}
