//! `InputEvent` -> RFB bytes. Keeps the state needed to never leave a key or button stuck and to
//! handle AltGr.
//!
//! Key rules:
//! * A key with `text` sends the keysym of that text (layout-independent), a key without text
//!   (Ctrl combos, Enter, arrows, F-keys, modifiers) sends the keysym of its scancode.
//! * The keysym used at press is remembered and used at release, so a layout or modifier change
//!   between the two cannot leave the key down.
//! * AltGr: Windows reports AltGr as Ctrl+RAlt. When such a key produces text, the remote must
//!   receive the character alone, so the fake Ctrl and the Alt are released remotely first
//!   ("suppressed"), and re-pressed only if a non-text key follows while they are still held.
//! * With QEMU Extended Key Event the server maps by scancode itself: every key goes out as
//!   (keysym, XT code) and nothing is suppressed.
//! * `FocusLost` (and [`InputMapper::release_all`]) releases every held key and button.
//!
//! Buttons: platform bits LEFT 1, RIGHT 2, MIDDLE 4, X1 8, X2 16 map to RFB button bits
//! left 0, middle 1, right 2, X1 -> bit 7 (button 8). X2 (button 9) does not fit the 8-bit
//! mask and is dropped. Wheel notches become press+release pairs of buttons 4/5 (vertical) and
//! 6/7 (horizontal).

use std::collections::HashMap;

use redesk_core::session::InputEvent;

use crate::client_messages::{key_event, pointer_event, qemu_key_event};
use crate::keysym::{char_to_keysym, scancode_to_keysym, xt_keycode};

type KeyPos = (u16, bool);

const POS_LCTRL: KeyPos = (0x1D, false);
const POS_RALT: KeyPos = (0x38, true);

const WHEEL_UP: u8 = 1 << 3;
const WHEEL_DOWN: u8 = 1 << 4;
const WHEEL_LEFT: u8 = 1 << 5;
const WHEEL_RIGHT: u8 = 1 << 6;
/// Platform notch size (`MouseWheelDelta`); smaller non-zero deltas still count as one notch.
const NOTCH: i32 = 120;
/// Upper bound of press/release pairs per wheel event (a runaway delta must not flood the wire).
const MAX_NOTCHES: i32 = 16;

#[derive(Debug, Clone, Copy)]
struct Held {
    /// Keysym sent at press (0 = QEMU key without a known keysym).
    keysym: u32,
}

#[derive(Debug, Default)]
pub struct InputMapper {
    qemu_key: bool,
    held: HashMap<KeyPos, Held>,
    /// Modifiers released remotely because of an AltGr character, still physically down.
    suppressed: Vec<(KeyPos, Held)>,
    buttons: u8,
    pos: (u16, u16),
    fb: (u32, u32),
    /// Wheel delta not yet worth a notch, per axis (vertical, horizontal).
    wheel_rest: (i32, i32),
}

impl InputMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables QEMU Extended Key Event (the server advertised it).
    pub fn set_qemu_key(&mut self, on: bool) {
        self.qemu_key = on;
    }

    pub fn set_fb_size(&mut self, width: u32, height: u32) {
        self.fb = (width, height);
    }

    pub fn held_keys(&self) -> usize {
        self.held.len()
    }

    pub fn buttons(&self) -> u8 {
        self.buttons
    }

    fn emit_key(&self, out: &mut Vec<u8>, pos: KeyPos, keysym: u32, down: bool) {
        if self.qemu_key
            && let Some(xt) = xt_keycode(pos.0, pos.1)
        {
            out.extend_from_slice(&qemu_key_event(down, keysym, xt));
        } else if keysym != 0 {
            out.extend_from_slice(&key_event(down, keysym));
        }
    }

    /// Tap of a keysym with no physical key (typed text).
    fn tap(&self, out: &mut Vec<u8>, keysym: u32) {
        out.extend_from_slice(&key_event(true, keysym));
        out.extend_from_slice(&key_event(false, keysym));
    }

    fn clamp(&self, v: f32, size: u32) -> u16 {
        let max = size.saturating_sub(1).min(u32::from(u16::MAX)) as f32;
        if v.is_finite() {
            v.clamp(0.0, max) as u16
        } else {
            0
        }
    }

    /// Appends the RFB messages for `event` to `out`.
    pub fn handle(&mut self, event: InputEvent, out: &mut Vec<u8>) {
        match event {
            InputEvent::Key {
                scancode,
                extended,
                down,
                text,
            } => self.key((scancode, extended), down, text.as_deref(), out),
            InputEvent::Pointer { x, y, buttons } => {
                self.pos = (self.clamp(x, self.fb.0), self.clamp(y, self.fb.1));
                self.buttons = map_buttons(buttons);
                out.extend_from_slice(&pointer_event(self.buttons, self.pos.0, self.pos.1));
            }
            InputEvent::Wheel { dx, dy } => {
                let mut rest = self.wheel_rest;
                self.wheel(i32::from(dy), &mut rest.0, WHEEL_UP, WHEEL_DOWN, out);
                self.wheel(i32::from(dx), &mut rest.1, WHEEL_RIGHT, WHEEL_LEFT, out);
                self.wheel_rest = rest;
            }
            InputEvent::Text(text) => {
                for keysym in text.chars().filter_map(char_to_keysym) {
                    self.tap(out, keysym);
                }
            }
            InputEvent::FocusLost => self.release_all(out),
            // An input kind added after this mapper was written: VNC has no way to send it.
            _ => {}
        }
    }

    /// Accumulates `delta` in `rest` (a direction change drops the old remainder) and emits one
    /// press+release pair per whole notch, so many small deltas (precision touchpads) scroll
    /// at the right speed.
    fn wheel(&self, delta: i32, rest: &mut i32, positive: u8, negative: u8, out: &mut Vec<u8>) {
        if delta == 0 {
            return;
        }
        if (*rest > 0) != (delta > 0) {
            *rest = 0;
        }
        *rest = rest.saturating_add(delta);
        let bit = if *rest > 0 { positive } else { negative };
        let notches = (rest.abs() / NOTCH).min(MAX_NOTCHES);
        *rest -= notches * NOTCH * rest.signum();
        // A huge delta beyond MAX_NOTCHES is dropped, not replayed in bursts on later scrolls:
        // only a sub-notch remainder is carried over.
        *rest = (*rest).clamp(-(NOTCH - 1), NOTCH - 1);
        if notches == 0 {
            return;
        }
        for _ in 0..notches {
            out.extend_from_slice(&pointer_event(self.buttons | bit, self.pos.0, self.pos.1));
            out.extend_from_slice(&pointer_event(self.buttons, self.pos.0, self.pos.1));
        }
    }

    fn key(&mut self, pos: KeyPos, down: bool, text: Option<&str>, out: &mut Vec<u8>) {
        if !down {
            self.key_up(pos, out);
            return;
        }
        let text = text.filter(|t| !t.is_empty());
        match text {
            Some(t) => self.text_key_down(pos, t, out),
            None => self.plain_key_down(pos, out),
        }
    }

    /// Records a pressed key. A repeat whose keysym changed (text changed while held) releases the
    /// old keysym first, so it cannot stay down on the remote side.
    fn hold(&mut self, pos: KeyPos, new: Held, out: &mut Vec<u8>) {
        if let Some(old) = self.held.insert(pos, new)
            && old.keysym != new.keysym
        {
            self.emit_key(out, pos, old.keysym, false);
        }
    }

    fn key_up(&mut self, pos: KeyPos, out: &mut Vec<u8>) {
        // A modifier we released for an AltGr character: the remote already saw the release.
        if let Some(i) = self.suppressed.iter().position(|(p, _)| *p == pos) {
            self.suppressed.remove(i);
            self.held.remove(&pos);
            return;
        }
        if let Some(h) = self.held.remove(&pos) {
            self.emit_key(out, pos, h.keysym, false);
        }
    }

    fn plain_key_down(&mut self, pos: KeyPos, out: &mut Vec<u8>) {
        let keysym = scancode_to_keysym(pos.0, pos.1);
        if keysym.is_none() && !(self.qemu_key && xt_keycode(pos.0, pos.1).is_some()) {
            tracing::trace!(
                scancode = pos.0,
                extended = pos.1,
                "key without keysym dropped"
            );
            return;
        }
        self.restore_suppressed(out);
        let h = Held {
            keysym: keysym.unwrap_or(0),
        };
        self.hold(pos, h, out);
        self.emit_key(out, pos, h.keysym, true);
    }

    fn text_key_down(&mut self, pos: KeyPos, text: &str, out: &mut Vec<u8>) {
        let keysyms: Vec<u32> = text.chars().filter_map(char_to_keysym).collect();
        let Some(&first) = keysyms.first() else {
            return self.plain_key_down(pos, out);
        };
        if self.qemu_key && xt_keycode(pos.0, pos.1).is_some() {
            // The server maps the physical key itself.
            let h = Held { keysym: first };
            self.hold(pos, h, out);
            self.emit_key(out, pos, first, true);
            return;
        }
        self.suppress_altgr(out);
        if let [only] = keysyms[..] {
            let h = Held { keysym: only };
            self.hold(pos, h, out);
            out.extend_from_slice(&key_event(true, only));
        } else {
            // A composed sequence (dead key + base): tap each character, hold nothing.
            for k in keysyms {
                self.tap(out, k);
            }
        }
    }

    /// AltGr = LCtrl + RAlt held: release both remotely so the character arrives alone.
    fn suppress_altgr(&mut self, out: &mut Vec<u8>) {
        if !self.held.contains_key(&POS_RALT) {
            return;
        }
        for pos in [POS_LCTRL, POS_RALT] {
            let Some(&h) = self.held.get(&pos) else {
                continue;
            };
            if self.suppressed.iter().any(|(p, _)| *p == pos) {
                continue;
            }
            self.emit_key(out, pos, h.keysym, false);
            self.suppressed.push((pos, h));
        }
    }

    /// A non-text key arrives while AltGr modifiers are still down physically: press them again.
    fn restore_suppressed(&mut self, out: &mut Vec<u8>) {
        for (pos, h) in std::mem::take(&mut self.suppressed) {
            self.emit_key(out, pos, h.keysym, true);
        }
    }

    /// Releases every held key and button (focus lost, session ending).
    pub fn release_all(&mut self, out: &mut Vec<u8>) {
        let suppressed: Vec<KeyPos> = self.suppressed.drain(..).map(|(p, _)| p).collect();
        let mut keys: Vec<(KeyPos, Held)> = self.held.drain().collect();
        keys.sort_by_key(|(p, _)| *p); // deterministic output
        for (pos, h) in keys {
            if !suppressed.contains(&pos) {
                self.emit_key(out, pos, h.keysym, false);
            }
        }
        if self.buttons != 0 {
            self.buttons = 0;
            out.extend_from_slice(&pointer_event(0, self.pos.0, self.pos.1));
        }
    }
}

fn map_buttons(platform: u8) -> u8 {
    let mut mask = 0;
    if platform & 1 != 0 {
        mask |= 1 << 0; // left
    }
    if platform & 4 != 0 {
        mask |= 1 << 1; // middle
    }
    if platform & 2 != 0 {
        mask |= 1 << 2; // right
    }
    if platform & 8 != 0 {
        mask |= 1 << 7; // X1 / back
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(sc: u16, ext: bool, down: bool, text: Option<&str>) -> InputEvent {
        InputEvent::Key {
            scancode: sc,
            extended: ext,
            down,
            text: text.map(str::to_owned),
        }
    }

    fn run(m: &mut InputMapper, evs: Vec<InputEvent>) -> Vec<u8> {
        let mut out = Vec::new();
        for e in evs {
            m.handle(e, &mut out);
        }
        out
    }

    fn keys(bytes: &[u8]) -> Vec<(bool, u32)> {
        bytes
            .chunks(8)
            .map(|c| (c[1] == 1, u32::from_be_bytes([c[4], c[5], c[6], c[7]])))
            .collect()
    }

    #[test]
    fn text_key_press_and_release_use_the_press_keysym() {
        let mut m = InputMapper::new();
        let out = run(
            &mut m,
            vec![
                key(0x1E, false, true, Some("A")),
                key(0x1E, false, false, None),
            ],
        );
        assert_eq!(keys(&out), vec![(true, 0x41), (false, 0x41)]);
        assert_eq!(m.held_keys(), 0);
    }

    #[test]
    fn altgr_character_is_sent_without_modifiers_and_modifiers_stay_released() {
        let mut m = InputMapper::new();
        let out = run(
            &mut m,
            vec![
                key(0x1D, false, true, None),      // fake Ctrl
                key(0x38, true, true, None),       // AltGr
                key(0x10, false, true, Some("@")), // Q key on de-DE
                key(0x10, false, false, None),
                key(0x38, true, false, None),
                key(0x1D, false, false, None),
            ],
        );
        assert_eq!(
            keys(&out),
            vec![
                (true, 0xFFE3),  // Ctrl down
                (true, 0xFFEA),  // Alt_R down
                (false, 0xFFE3), // suppressed
                (false, 0xFFEA),
                (true, 0x40), // @
                (false, 0x40),
            ]
        );
        assert_eq!(m.held_keys(), 0);
    }

    #[test]
    fn non_text_key_after_altgr_restores_the_modifiers() {
        let mut m = InputMapper::new();
        let out = run(
            &mut m,
            vec![
                key(0x1D, false, true, None),
                key(0x38, true, true, None),
                key(0x10, false, true, Some("@")),
                key(0x10, false, false, None),
                key(0x3B, false, true, None), // F1 while AltGr still held
            ],
        );
        let k = keys(&out);
        assert_eq!(
            &k[k.len() - 3..],
            &[(true, 0xFFE3), (true, 0xFFEA), (true, 0xFFBE)]
        );
    }

    #[test]
    fn composed_text_taps_every_character() {
        let mut m = InputMapper::new();
        let out = run(&mut m, vec![key(0x12, false, true, Some("^e"))]);
        assert_eq!(
            keys(&out),
            vec![(true, 0x5E), (false, 0x5E), (true, 0x65), (false, 0x65)]
        );
        assert_eq!(m.held_keys(), 0);
    }

    #[test]
    fn qemu_mode_sends_scancodes_and_keeps_altgr() {
        let mut m = InputMapper::new();
        m.set_qemu_key(true);
        let out = run(&mut m, vec![key(0x48, true, true, None)]);
        assert_eq!(out, qemu_key_event(true, 0xFF52, 0xC8).to_vec());
        let out = run(
            &mut m,
            vec![
                key(0x38, true, true, None),
                key(0x10, false, true, Some("@")),
            ],
        );
        assert_eq!(out.len(), 24, "no suppression releases");
    }

    #[test]
    fn focus_lost_releases_keys_and_buttons_once() {
        let mut m = InputMapper::new();
        m.set_fb_size(100, 100);
        let _ = run(
            &mut m,
            vec![
                key(0x2A, false, true, None),
                InputEvent::Pointer {
                    x: 5.0,
                    y: 6.0,
                    buttons: 1,
                },
            ],
        );
        let out = run(&mut m, vec![InputEvent::FocusLost]);
        assert_eq!(&out[..8], &key_event(false, 0xFFE1));
        assert_eq!(&out[8..], &pointer_event(0, 5, 6));
        assert!(run(&mut m, vec![InputEvent::FocusLost]).is_empty());
    }

    #[test]
    fn pointer_is_clamped_and_buttons_mapped() {
        let mut m = InputMapper::new();
        m.set_fb_size(100, 50);
        let out = run(
            &mut m,
            vec![InputEvent::Pointer {
                x: 500.0,
                y: -3.0,
                buttons: 1 | 2 | 4 | 8 | 16,
            }],
        );
        assert_eq!(out, pointer_event(1 | 2 | 4 | 0x80, 99, 0).to_vec());
    }

    #[test]
    fn wheel_notches_are_press_release_pairs() {
        let mut m = InputMapper::new();
        m.set_fb_size(100, 100);
        let out = run(&mut m, vec![InputEvent::Wheel { dx: 0, dy: 240 }]);
        let mut expect = Vec::new();
        for _ in 0..2 {
            expect.extend_from_slice(&pointer_event(WHEEL_UP, 0, 0));
            expect.extend_from_slice(&pointer_event(0, 0, 0));
        }
        assert_eq!(out, expect);
        let out = run(&mut m, vec![InputEvent::Wheel { dx: -120, dy: -120 }]);
        assert_eq!(out.len(), 24);
        assert_eq!(out[1], WHEEL_DOWN);
        assert_eq!(out[13], WHEEL_LEFT);
    }

    #[test]
    fn small_wheel_deltas_accumulate_per_axis() {
        let mut m = InputMapper::new();
        m.set_fb_size(100, 100);
        assert!(run(&mut m, vec![InputEvent::Wheel { dx: 0, dy: 60 }]).is_empty());
        // A horizontal delta does not complete the vertical notch.
        assert!(run(&mut m, vec![InputEvent::Wheel { dx: 50, dy: 0 }]).is_empty());
        let out = run(&mut m, vec![InputEvent::Wheel { dx: 0, dy: 60 }]);
        assert_eq!(out.len(), 12, "one notch: press and release");
        assert_eq!(out[1], WHEEL_UP);
        // A direction change drops the remainder.
        assert!(run(&mut m, vec![InputEvent::Wheel { dx: 0, dy: 30 }]).is_empty());
        assert!(run(&mut m, vec![InputEvent::Wheel { dx: 0, dy: -60 }]).is_empty());
    }

    #[test]
    fn changed_keysym_of_a_held_key_releases_the_old_one() {
        let mut m = InputMapper::new();
        let out = run(
            &mut m,
            vec![
                key(0x1E, false, true, Some("a")),
                key(0x1E, false, true, Some("A")), // repeat with Shift now held
            ],
        );
        assert_eq!(keys(&out), vec![(true, 0x61), (false, 0x61), (true, 0x41)]);
        let out = run(&mut m, vec![key(0x1E, false, false, None)]);
        assert_eq!(keys(&out), vec![(false, 0x41)]);
    }

    #[test]
    fn typed_text_taps_unicode_keysyms() {
        let mut m = InputMapper::new();
        let out = run(&mut m, vec![InputEvent::Text("a\u{20AC}".into())]);
        assert_eq!(
            keys(&out),
            vec![
                (true, 0x61),
                (false, 0x61),
                (true, 0x0100_20AC),
                (false, 0x0100_20AC)
            ]
        );
    }
}
