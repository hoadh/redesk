//! Key -> text resolution for protocols that need characters (VNC keysyms, RDP Unicode events).
//!
//! `ToUnicodeEx` is called with flag `0x4` (Windows 10 1607+): the kernel keyboard state and its
//! dead-key buffer are left untouched, so resolving text never corrupts what the focused app
//! sees. The price is that dead keys are not composed by the OS; [`TextResolver`] keeps the
//! pending dead key itself and composes with `NormalizeString(NFC)`.
//!
//! The resolved text is never logged.

use windows::Win32::Globalization::{NormalizationC, NormalizeString};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardLayout, HKL, ToUnicodeEx};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use super::key_state_tracker::KeyStateTracker;

/// `wFlags` bit 2: do not change the keyboard state (Windows 10 1607+).
const TOUNICODE_NO_STATE_CHANGE: u32 = 0x4;

const VK_SHIFT: usize = 0x10;
const VK_CONTROL: usize = 0x11;
const VK_MENU: usize = 0x12;
const VK_CAPITAL: usize = 0x14;
const VK_LSHIFT: usize = 0xA0;
const VK_LCONTROL: usize = 0xA2;
const VK_LMENU: usize = 0xA4;
const VK_RMENU: usize = 0xA5;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;

/// Modifier state at the time of the key press. Built by the caller from the pressed-key set
/// (the OS keyboard state is not updated for keys the LL hook swallowed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    /// Left Ctrl held as a real key (not the fake Ctrl of AltGr).
    pub ctrl: bool,
    /// Left Alt held.
    pub alt: bool,
    /// Right Alt / AltGr held (layouts report it as Ctrl+Alt).
    pub altgr: bool,
    pub caps_lock: bool,
    pub win: bool,
}

impl Modifiers {
    /// Modifier state from the keys the tracker holds down (wire scancodes).
    pub fn from_tracker(t: &KeyStateTracker, caps_lock: bool) -> Self {
        Self {
            shift: t.is_down(0x2A, false) || t.is_down(0x36, false),
            ctrl: t.is_down(0x1D, false) || t.is_down(0x1D, true),
            alt: t.is_down(0x38, false),
            altgr: t.is_down(0x38, true),
            caps_lock,
            win: t.is_down(0x5B, true) || t.is_down(0x5C, true),
        }
    }

    fn key_state(&self) -> [u8; 256] {
        let mut s = [0u8; 256];
        let down = |s: &mut [u8; 256], vks: &[usize]| vks.iter().for_each(|&v| s[v] = 0x80);
        if self.shift {
            down(&mut s, &[VK_SHIFT, VK_LSHIFT]);
        }
        if self.ctrl || self.altgr {
            down(&mut s, &[VK_CONTROL, VK_LCONTROL]);
        }
        if self.alt {
            down(&mut s, &[VK_MENU, VK_LMENU]);
        }
        if self.altgr {
            down(&mut s, &[VK_MENU, VK_RMENU]);
        }
        if self.caps_lock {
            s[VK_CAPITAL] = 0x01;
        }
        s
    }
}

/// Keyboard layout of the thread that owns `hwnd` (what the user is typing into).
pub fn layout_of_window(hwnd: isize) -> HKL {
    let hwnd = windows::Win32::Foundation::HWND(hwnd as *mut _);
    // SAFETY: both calls accept any window handle and report failure with 0 (= current layout).
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, None);
        GetKeyboardLayout(tid)
    }
}

/// Keyboard layout of the foreground window's thread.
pub fn foreground_layout() -> HKL {
    // SAFETY: no pointer arguments; a null foreground window yields thread 0 = current layout.
    unsafe {
        let tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
        GetKeyboardLayout(tid)
    }
}

/// Raw `ToUnicodeEx` result: `Text` (>= 1 UTF-16 unit), `Dead` (spacing accent), `None`.
enum Raw {
    Text(Vec<u16>),
    Dead(u16),
    None,
}

fn to_unicode(hkl: HKL, vk: u16, scancode: u16, mods: &Modifiers) -> Raw {
    let state = mods.key_state();
    let mut buf = [0u16; 8];
    // SAFETY: `state` is the required 256-byte array, `buf` a valid writable slice; flag 0x4
    // keeps the process-wide keyboard state unchanged.
    let n = unsafe {
        ToUnicodeEx(
            u32::from(vk),
            u32::from(scancode),
            &state,
            &mut buf,
            TOUNICODE_NO_STATE_CHANGE,
            Some(hkl),
        )
    };
    match n {
        n if n > 0 => Raw::Text(buf[..(n as usize).min(buf.len())].to_vec()),
        n if n < 0 => Raw::Dead(buf[0]),
        _ => Raw::None,
    }
}

/// Spacing accent (what a dead key yields) -> combining mark.
fn combining_for(dead: u16) -> Option<u16> {
    Some(match dead {
        0x0300..=0x036F => dead,
        0x60 => 0x0300,
        0xB4 => 0x0301,
        0x5E => 0x0302,
        0x7E => 0x0303,
        0xAF => 0x0304,
        0x02D8 => 0x0306,
        0x02D9 => 0x0307,
        0xA8 => 0x0308,
        0x02DA => 0x030A,
        0x02DD => 0x030B,
        0x02C7 => 0x030C,
        0xB8 => 0x0327,
        0x02DB => 0x0328,
        _ => return None,
    })
}

/// Composes a pending dead key with the next character. Space yields the accent itself; an
/// uncomposable pair yields both characters (Windows behaviour).
pub fn compose_dead(dead: u16, base: &[u16]) -> String {
    let fallback = || String::from_utf16_lossy(&[&[dead], base].concat());
    if base == [0x20] {
        return String::from_utf16_lossy(&[dead]);
    }
    let (Some(mark), [first]) = (combining_for(dead), base) else {
        return fallback();
    };
    let src = [*first, mark];
    let mut out = [0u16; 8];
    // SAFETY: source and destination are valid slices; lengths are passed implicitly.
    let n = unsafe { NormalizeString(NormalizationC, &src, Some(&mut out)) };
    match usize::try_from(n) {
        Ok(1) => String::from_utf16_lossy(&out[..1]),
        _ => fallback(),
    }
}

/// Stateful resolver: remembers a pending dead key between key presses.
#[derive(Debug, Default)]
pub struct TextResolver {
    pending_dead: Option<u16>,
    last_layout: isize,
}

impl TextResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Text produced by pressing `vk`/`scancode` (key-down only) under `hkl`. `None` for keys
    /// that produce no printable text: modifiers, control characters (Ctrl combos, Enter, Tab,
    /// Backspace, Esc), Alt/Win combinations and a dead key (it becomes part of the next text).
    pub fn resolve(&mut self, hkl: HKL, vk: u16, scancode: u16, mods: Modifiers) -> Option<String> {
        if self.last_layout != hkl.0 as isize {
            self.last_layout = hkl.0 as isize;
            self.pending_dead = None;
        }
        if mods.win || (mods.alt && !mods.altgr) || vk == VK_LWIN || vk == VK_RWIN {
            self.pending_dead = None;
            return None;
        }
        match to_unicode(hkl, vk, scancode, &mods) {
            Raw::Dead(c) => {
                self.pending_dead = Some(c);
                None
            }
            Raw::None => None, // modifier or non-text key: keep a pending dead key
            Raw::Text(units) => {
                let pending = self.pending_dead.take();
                if units.iter().any(|&u| u < 0x20 || u == 0x7F) {
                    return None;
                }
                Some(match pending {
                    Some(dead) => compose_dead(dead, &units),
                    None => String::from_utf16_lossy(&units),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_accents() {
        assert_eq!(compose_dead(0xB4, &[u16::from(b'e')]), "\u{e9}");
        assert_eq!(compose_dead(0x5E, &[u16::from(b'o')]), "\u{f4}");
        assert_eq!(compose_dead(0xA8, &[u16::from(b'u')]), "\u{fc}");
        assert_eq!(compose_dead(0x7E, &[u16::from(b'n')]), "\u{f1}");
    }

    #[test]
    fn uncomposable_pairs_keep_both_characters() {
        assert_eq!(compose_dead(0x5E, &[u16::from(b'x')]), "^x");
        assert_eq!(compose_dead(0xB4, &[u16::from(b' ')]), "\u{b4}");
        assert_eq!(compose_dead(0x1234, &[u16::from(b'a')]), "\u{1234}a");
    }

    #[test]
    fn modifier_state_layout() {
        let s = Modifiers {
            altgr: true,
            ..Modifiers::default()
        }
        .key_state();
        assert_eq!((s[VK_CONTROL], s[VK_MENU], s[VK_RMENU]), (0x80, 0x80, 0x80));
        assert_eq!(s[VK_LMENU], 0);
    }
}
