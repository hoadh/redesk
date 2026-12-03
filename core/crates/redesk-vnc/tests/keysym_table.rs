//! Keysym rules from the outside: characters, scancodes, XT codes and the AltGr path through
//! `InputMapper`, using scancodes exactly as `platform-windows` produces them.

use redesk_core::session::InputEvent;
use redesk_vnc::input_mapper::InputMapper;
use redesk_vnc::keysym::{char_to_keysym, scancode_to_keysym, xt_keycode};

#[test]
fn german_altgr_characters_and_latin1() {
    for (c, sym) in [
        ('@', 0x40),
        ('{', 0x7B),
        ('}', 0x7D),
        ('\\', 0x5C),
        ('\u{e4}', 0xE4),
        ('\u{df}', 0xDF),
        ('\u{20AC}', 0x0100_20AC),
    ] {
        assert_eq!(char_to_keysym(c), Some(sym), "{c:?}");
    }
}

#[test]
fn every_common_key_has_a_keysym() {
    // Set-1 positions of the main block, function keys, arrows, editing keys, modifiers.
    let plain = (0x01..=0x58u16).filter(|sc| ![0x54, 0x55].contains(sc));
    let mut missing = Vec::new();
    for sc in plain {
        if scancode_to_keysym(sc, false).is_none() {
            missing.push(sc);
        }
    }
    assert!(missing.is_empty(), "unmapped: {missing:x?}");
    for sc in [
        0x47, 0x48, 0x49, 0x4B, 0x4D, 0x4F, 0x50, 0x51, 0x52, 0x53, 0x1C, 0x1D, 0x38, 0x35, 0x37,
        0x5B, 0x5C, 0x5D,
    ] {
        assert!(scancode_to_keysym(sc, true).is_some(), "extended {sc:x}");
    }
}

#[test]
fn nav_cluster_and_numpad_do_not_collide() {
    assert_eq!(scancode_to_keysym(0x47, true), Some(0xFF50), "Home");
    assert_eq!(scancode_to_keysym(0x47, false), Some(0xFFB7), "KP 7");
    assert_eq!(scancode_to_keysym(0x53, true), Some(0xFFFF), "Delete");
    assert_eq!(scancode_to_keysym(0x53, false), Some(0xFFAE), "KP decimal");
    assert_eq!(scancode_to_keysym(0x45, false), Some(0xFF7F), "NumLock");
    assert_eq!(scancode_to_keysym(0x45, true), Some(0xFF13), "Pause marker");
}

#[test]
fn xt_codes_for_qemu_extended_key() {
    assert_eq!(xt_keycode(0x1E, false), Some(0x1E));
    assert_eq!(xt_keycode(0x53, true), Some(0xD3));
    assert_eq!(xt_keycode(0x45, true), Some(0xC6), "Pause");
    assert_eq!(xt_keycode(0x45, false), Some(0x45), "NumLock");
}

fn key(sc: u16, ext: bool, down: bool, text: Option<&str>) -> InputEvent {
    InputEvent::Key {
        scancode: sc,
        extended: ext,
        down,
        text: text.map(str::to_owned),
    }
}

fn sent(m: &mut InputMapper, events: Vec<InputEvent>) -> Vec<(bool, u32)> {
    let mut out = Vec::new();
    for e in events {
        m.handle(e, &mut out);
    }
    out.chunks(8)
        .map(|c| (c[1] == 1, u32::from_be_bytes([c[4], c[5], c[6], c[7]])))
        .collect()
}

#[test]
fn de_de_altgr_q_types_at_without_ctrl_alt() {
    // Windows: LCtrl down, RAlt (extended 0x38) down, Q with text "@".
    let mut m = InputMapper::new();
    let out = sent(
        &mut m,
        vec![
            key(0x1D, false, true, None),
            key(0x38, true, true, None),
            key(0x10, false, true, Some("@")),
            key(0x10, false, false, None),
            key(0x38, true, false, None),
            key(0x1D, false, false, None),
        ],
    );
    let at = out
        .iter()
        .position(|e| *e == (true, 0x40))
        .expect("@ pressed");
    // Ctrl and Alt_R were released before '@' and are not pressed again afterwards.
    assert!(out[..at].contains(&(false, 0xFFE3)) && out[..at].contains(&(false, 0xFFEA)));
    assert!(
        out[at..].iter().all(|e| e.1 == 0x40),
        "only @ after the press: {out:x?}"
    );
    assert_eq!(m.held_keys(), 0);
}

#[test]
fn fr_fr_dead_key_composition_arrives_as_text() {
    // The platform composes dead key + base into one character (NFC): the key sends it.
    let mut m = InputMapper::new();
    let out = sent(
        &mut m,
        vec![
            key(0x12, false, true, Some("\u{ea}")),
            key(0x12, false, false, None),
        ],
    );
    assert_eq!(out, vec![(true, 0xEA), (false, 0xEA)]);
}

#[test]
fn ctrl_c_uses_the_scancode_keysym() {
    let mut m = InputMapper::new();
    let out = sent(
        &mut m,
        vec![key(0x1D, false, true, None), key(0x2E, false, true, None)],
    );
    assert_eq!(out, vec![(true, 0xFFE3), (true, 0x63)]);
}
