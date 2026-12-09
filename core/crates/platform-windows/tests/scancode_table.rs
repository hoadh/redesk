//! Exhaustive scancode table check against the OS (`MapVirtualKeyExW`, en-US layout).
#![cfg(windows)]

use platform_windows::input::scancode::{KEYS, os_to_wire, scancode_to_vk, vk_to_scancode};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HKL, KLF_NOTELLSHELL, LoadKeyboardLayoutW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyExW,
};
use windows::core::w;

fn us_layout() -> HKL {
    // SAFETY: valid NUL-terminated KLID string; NOTELLSHELL avoids shell notifications.
    unsafe { LoadKeyboardLayoutW(w!("00000409"), KLF_NOTELLSHELL) }.expect("load en-US layout")
}

/// What `MapVirtualKeyExW` is known to report differently from the hardware/wire convention.
fn known_os_deviation(vk: u16) -> Option<&'static str> {
    Some(match vk {
        0x13 => "Pause: wire marker (0x45,E0), Windows (0x45)",
        0x90 => "NumLock: Windows reports E0 45",
        0x2C => "PrintScreen: Windows may report the SysRq code 0x54",
        0x15 | 0x1C | 0x1D => "Japanese keys: not mapped on en-US",
        0x87 => "F24: not reported consistently",
        0xE2 => "OEM 102: not mapped on en-US",
        _ => return None,
    })
}

#[test]
fn table_matches_os_scancodes() {
    let hkl = us_layout();
    let mut checked = 0;
    let mut mismatches = Vec::new();
    for d in KEYS {
        if known_os_deviation(d.vk).is_some() || (d.vk == 0x0D && d.extended) {
            continue;
        }
        // SAFETY: plain value arguments.
        let os = unsafe { MapVirtualKeyExW(u32::from(d.vk), MAPVK_VK_TO_VSC_EX, Some(hkl)) };
        let (os_sc, os_ext) = ((os & 0xFF) as u16, os >> 8 == 0xE0);
        if os == 0 {
            mismatches.push(format!("vk {:#04x}: OS has no scancode", d.vk));
            continue;
        }
        checked += 1;
        // The OS maps the navigation block (shared with the numpad) to the plain scancode and
        // cannot report the E0 prefix there; compare only the code for those keys.
        let nav_block = matches!(d.vk, 0x21..=0x28 | 0x2D | 0x2E);
        let ext_ok = nav_block || os_ext == d.extended;
        if os_sc != d.scancode || !ext_ok {
            mismatches.push(format!(
                "vk {:#04x}: table ({:#04x},{}) OS ({os_sc:#04x},{os_ext})",
                d.vk, d.scancode, d.extended
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "mismatches:\n{}",
        mismatches.join("\n")
    );
    assert!(checked > 100, "only {checked} keys compared");
}

#[test]
fn every_key_has_a_stable_round_trip_and_the_special_cases_hold() {
    for d in KEYS {
        assert_eq!(scancode_to_vk(d.scancode, d.extended), Some(d.vk));
    }
    // Coverage of the keys the plan names explicitly.
    for (vk, expect) in [
        (0x25u16, (0x4Bu16, true)), // Left
        (0x26, (0x48, true)),       // Up
        (0x27, (0x4D, true)),       // Right
        (0x28, (0x50, true)),       // Down
        (0x2D, (0x52, true)),       // Insert
        (0x2E, (0x53, true)),       // Delete
        (0x24, (0x47, true)),       // Home
        (0x23, (0x4F, true)),       // End
        (0x21, (0x49, true)),       // PgUp
        (0x22, (0x51, true)),       // PgDn
        (0xA3, (0x1D, true)),       // RCtrl
        (0xA5, (0x38, true)),       // RAlt / AltGr
        (0x6F, (0x35, true)),       // Numpad /
        (0x2C, (0x37, true)),       // PrintScreen
        (0x5B, (0x5B, true)),       // LWin
        (0x5C, (0x5C, true)),       // RWin
        (0x5D, (0x5D, true)),       // Apps
        (0x13, (0x45, true)),       // Pause marker
        (0x90, (0x45, false)),      // NumLock
    ] {
        assert_eq!(vk_to_scancode(vk), Some(expect), "vk {vk:#x}");
    }
    assert_eq!(scancode_to_vk(0x1C, true), Some(0x0D), "Numpad Enter");
    // Windows' NumLock/Pause quirk is normalised on the way in.
    assert_eq!(os_to_wire(0x45, true), Some((0x45, false)));
    assert_eq!(os_to_wire(0x45, false), Some((0x45, true)));
}

// ---------------------------------------------------------------------------------------------
// Key coverage matrix: scancode (key position) + modifiers -> text, for loaded layouts.
// ---------------------------------------------------------------------------------------------

mod matrix {
    use platform_windows::input::text_resolution::{Modifiers, TextResolver};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HKL, KLF_NOTELLSHELL, LoadKeyboardLayoutW, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW,
        UnloadKeyboardLayout,
    };
    use windows::core::PCWSTR;

    const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
        altgr: false,
        caps_lock: false,
        win: false,
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..NONE
    };
    const ALTGR: Modifiers = Modifiers {
        altgr: true,
        ..NONE
    };
    const CTRL: Modifiers = Modifiers { ctrl: true, ..NONE };

    /// A sequence of key presses `(scancode, modifiers)` and the text the last one yields.
    type Case = (&'static [(u16, Modifiers)], Option<&'static str>);

    struct Layout {
        name: &'static str,
        klid: &'static str,
        /// Informational layouts are reported but do not fail the test (needs a JIS keyboard).
        strict: bool,
        cases: &'static [Case],
    }

    const LAYOUTS: &[Layout] = &[
        Layout {
            name: "en-US",
            klid: "00000409",
            strict: true,
            cases: &[
                (&[(0x1E, NONE)], Some("a")),
                (&[(0x1E, SHIFT)], Some("A")),
                (&[(0x02, NONE)], Some("1")),
                (&[(0x02, SHIFT)], Some("!")),
                (&[(0x27, SHIFT)], Some(":")),
                (&[(0x29, NONE)], Some("`")),
                (&[(0x35, NONE)], Some("/")),
                (&[(0x39, NONE)], Some(" ")),
                (&[(0x4E, NONE)], Some("+")), // numpad +
                (&[(0x1E, CTRL)], None),      // Ctrl+A is a control character
                (&[(0x1C, NONE)], None),      // Enter
                (&[(0x0E, NONE)], None),      // Backspace
                (&[(0x2A, NONE)], None),      // Shift itself
            ],
        },
        Layout {
            name: "de-DE",
            klid: "00000407",
            strict: true,
            cases: &[
                (&[(0x15, NONE)], Some("z")),
                (&[(0x2C, NONE)], Some("y")),
                (&[(0x03, SHIFT)], Some("\"")),
                (&[(0x10, ALTGR)], Some("@")),
                (&[(0x12, ALTGR)], Some("\u{20AC}")),
                (&[(0x08, ALTGR)], Some("{")),
                (&[(0x1A, NONE)], Some("\u{FC}")),
                (&[(0x1A, SHIFT)], Some("\u{DC}")),
                (&[(0x0C, NONE)], Some("\u{DF}")),
                (&[(0x56, NONE)], Some("<")),
                (&[(0x56, ALTGR)], Some("|")),
                (&[(0x0D, NONE), (0x12, NONE)], Some("\u{E9}")), // dead acute + e
                (&[(0x29, NONE), (0x18, NONE)], Some("\u{F4}")), // dead circumflex + o
                (&[(0x0D, NONE), (0x39, NONE)], Some("\u{B4}")), // dead acute + space
                (&[(0x0D, NONE), (0x2D, NONE)], Some("\u{B4}x")), // no composition: both
            ],
        },
        Layout {
            name: "fr-FR",
            klid: "0000040C",
            strict: true,
            cases: &[
                (&[(0x10, NONE)], Some("a")),
                (&[(0x11, NONE)], Some("z")),
                (&[(0x1E, NONE)], Some("q")),
                (&[(0x27, NONE)], Some("m")),
                (&[(0x02, NONE)], Some("&")),
                (&[(0x02, SHIFT)], Some("1")),
                (&[(0x03, NONE)], Some("\u{E9}")),
                (&[(0x03, ALTGR), (0x39, NONE)], Some("~")), // AltGr+2 is a dead tilde
                (&[(0x04, ALTGR)], Some("#")),
                (&[(0x0B, ALTGR)], Some("@")),
                (&[(0x34, SHIFT)], Some("/")),
                (&[(0x35, SHIFT)], Some("\u{A7}")),
                (&[(0x1B, NONE)], Some("$")),
                (&[(0x12, ALTGR)], Some("\u{20AC}")),
                (&[(0x1A, NONE), (0x12, NONE)], Some("\u{EA}")), // dead circumflex + e
                (&[(0x1A, SHIFT), (0x16, NONE)], Some("\u{FC}")), // dead diaeresis + u
            ],
        },
        Layout {
            name: "ja-JP (layout only; IME composition is manual)",
            klid: "00000411",
            strict: false,
            cases: &[(&[(0x1E, NONE)], Some("a")), (&[(0x03, SHIFT)], Some("\""))],
        },
    ];

    fn load(klid: &str) -> Option<HKL> {
        let wide: Vec<u16> = klid.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is a NUL-terminated KLID string that outlives the call.
        unsafe { LoadKeyboardLayoutW(PCWSTR(wide.as_ptr()), KLF_NOTELLSHELL) }.ok()
    }

    /// The windowed path tracks modifiers itself: Shift, Caps Lock and AltGr must change the
    /// text (regression: Shift+a reached macOS as `a`, so passwords with capitals failed).
    #[test]
    fn windowed_path_applies_modifiers() {
        use platform_windows::input::windowed_text::WindowedText;
        let Some(us) = load("00000409") else {
            eprintln!("en-US layout not loadable, skipped");
            return;
        };
        let mut w = WindowedText::new();
        let press = |w: &mut WindowedText, sc: u16, ext: bool, down: bool, caps: bool| {
            w.key_with_layout(us, sc, ext, (sc, ext), down, caps)
        };
        assert_eq!(
            press(&mut w, 0x1E, false, true, false).as_deref(),
            Some("a")
        );
        press(&mut w, 0x1E, false, false, false);
        assert_eq!(
            press(&mut w, 0x2A, false, true, false),
            None,
            "Shift has no text"
        );
        assert_eq!(
            press(&mut w, 0x1E, false, true, false).as_deref(),
            Some("A")
        );
        press(&mut w, 0x1E, false, false, false);
        assert_eq!(
            press(&mut w, 0x03, false, true, false).as_deref(),
            Some("@")
        );
        press(&mut w, 0x03, false, false, false);
        assert_eq!(
            press(&mut w, 0x02, false, true, false).as_deref(),
            Some("!")
        );
        press(&mut w, 0x02, false, false, false);
        press(&mut w, 0x2A, false, false, false);
        assert_eq!(
            press(&mut w, 0x02, false, true, false).as_deref(),
            Some("1")
        );
        press(&mut w, 0x02, false, false, false);
        assert_eq!(
            press(&mut w, 0x1E, false, true, true).as_deref(),
            Some("A"),
            "Caps Lock"
        );
        press(&mut w, 0x1E, false, false, true);
        // A key-up whose down was never seen must not leave Shift "down".
        press(&mut w, 0x36, false, false, false);
        assert_eq!(
            press(&mut w, 0x1E, false, true, false).as_deref(),
            Some("a")
        );
        press(&mut w, 0x1E, false, false, false);
        // Focus loss forgets held modifiers.
        press(&mut w, 0x2A, false, true, false);
        w.reset();
        assert_eq!(
            press(&mut w, 0x1E, false, true, false).as_deref(),
            Some("a")
        );

        if let Some(de) = load("00000407") {
            let mut w = WindowedText::new();
            // AltGr arrives as LCtrl + RAlt (extended).
            w.key_with_layout(de, 0x1D, false, (0x1D, false), true, false);
            w.key_with_layout(de, 0x38, true, (0x38, true), true, false);
            let got = w.key_with_layout(de, 0x10, false, (0x10, false), true, false);
            assert_eq!(got.as_deref(), Some("@"), "de-DE AltGr+Q");
        }
        // SAFETY: unloading a layout we loaded; fails harmlessly if the user has it active.
        let _ = unsafe { UnloadKeyboardLayout(us) };
    }

    #[test]
    fn key_coverage_matrix() {
        let (mut total, mut failed, mut skipped) = (0, Vec::new(), Vec::new());
        for layout in LAYOUTS {
            let Some(hkl) = load(layout.klid) else {
                skipped.push(layout.name);
                continue;
            };
            let mut resolver = TextResolver::new();
            for (steps, expected) in layout.cases {
                let mut got = None;
                for (sc, mods) in *steps {
                    // SAFETY: plain value arguments.
                    let vk =
                        unsafe { MapVirtualKeyExW(u32::from(*sc), MAPVK_VSC_TO_VK_EX, Some(hkl)) };
                    got = resolver.resolve(hkl, vk as u16, *sc, *mods);
                }
                total += 1;
                if got.as_deref() != *expected {
                    let msg = format!(
                        "{} {steps:?}: expected {expected:?}, got {got:?}",
                        layout.name
                    );
                    if layout.strict {
                        failed.push(msg);
                    } else {
                        eprintln!("INFO (not enforced): {msg}");
                    }
                }
            }
            // SAFETY: unloading a layout we loaded; fails harmlessly if the user has it active.
            let _ = unsafe { UnloadKeyboardLayout(hkl) };
        }
        eprintln!(
            "key coverage matrix: {total} cases, {} failed, skipped layouts: {skipped:?}",
            failed.len()
        );
        assert!(failed.is_empty(), "matrix failures:\n{}", failed.join("\n"));
    }
}
