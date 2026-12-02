//! Grab policy and the consumer side of the LL hook: when to grab, release hotkey, key events.
//!
//! The grab is wanted when the user toggled it explicitly or the view is fullscreen (if the
//! policy says so). The hook itself only swallows while the session window is foreground (checked
//! in the hook callback); the hook is installed only while grab is wanted. The release hotkey
//! (default Ctrl+Alt+Home) is detected here, on the consumer side, never inside the callback.

use std::collections::BTreeSet;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use redesk_core::session::InputEvent;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

use super::key_state_tracker::KeyStateTracker;
use super::keyboard_hook::{HookError, HookEvent, KeyboardHook, drain};
use super::text_resolution::{Modifiers, TextResolver, layout_of_window};

/// Modifier bits of [`ReleaseHotkey::modifiers`].
pub mod hotkey_mods {
    pub const CTRL: u8 = 1;
    pub const ALT: u8 = 2;
    pub const SHIFT: u8 = 4;
    pub const WIN: u8 = 8;
}

/// Key combination that releases the grab. Matched on virtual keys (left or right modifier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseHotkey {
    pub modifiers: u8,
    pub vk: u16,
}

impl Default for ReleaseHotkey {
    /// Ctrl+Alt+Home.
    fn default() -> Self {
        Self {
            modifiers: hotkey_mods::CTRL | hotkey_mods::ALT,
            vk: 0x24,
        }
    }
}

fn modifier_bit(vk: u16) -> u8 {
    match vk {
        0x10 | 0xA0 | 0xA1 => hotkey_mods::SHIFT,
        0x11 | 0xA2 | 0xA3 => hotkey_mods::CTRL,
        0x12 | 0xA4 | 0xA5 => hotkey_mods::ALT,
        0x5B | 0x5C => hotkey_mods::WIN,
        _ => 0,
    }
}

/// Tracks held modifiers and reports when the hotkey key goes down with them held.
#[derive(Debug)]
pub struct HotkeyDetector {
    hotkey: ReleaseHotkey,
    held: BTreeSet<u16>,
}

impl HotkeyDetector {
    pub fn new(hotkey: ReleaseHotkey) -> Self {
        Self {
            hotkey,
            held: BTreeSet::new(),
        }
    }

    pub fn set_hotkey(&mut self, hotkey: ReleaseHotkey) {
        self.hotkey = hotkey;
    }

    fn held_mask(&self) -> u8 {
        self.held.iter().fold(0, |m, &vk| m | modifier_bit(vk))
    }

    /// Feeds one transition; `true` when it completes the hotkey.
    pub fn on_key(&mut self, vk: u16, down: bool) -> bool {
        if modifier_bit(vk) != 0 {
            if down {
                self.held.insert(vk);
            } else {
                self.held.remove(&vk);
            }
            return false;
        }
        down && vk == self.hotkey.vk
            && self.held_mask() & self.hotkey.modifiers == self.hotkey.modifiers
    }

    pub fn reset(&mut self) {
        self.held.clear();
    }
}

/// When the keyboard should be grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrabPolicy {
    /// Grab automatically while the view is fullscreen.
    pub grab_in_fullscreen: bool,
}

impl Default for GrabPolicy {
    fn default() -> Self {
        Self {
            grab_in_fullscreen: true,
        }
    }
}

impl GrabPolicy {
    pub fn wants_grab(&self, fullscreen: bool, explicit: bool) -> bool {
        explicit || (fullscreen && self.grab_in_fullscreen)
    }
}

/// `true` when `hwnd` is the foreground window.
pub fn is_foreground(hwnd: isize) -> bool {
    // SAFETY: no arguments; null foreground window compares unequal to a real handle.
    let fg: HWND = unsafe { GetForegroundWindow() };
    hwnd != 0 && fg.0 as isize == hwnd
}

/// Pure consumer logic: hook events -> core events, hotkey, stuck-key bookkeeping, text.
#[derive(Debug)]
pub struct GrabProcessor {
    pub tracker: KeyStateTracker,
    detector: HotkeyDetector,
    resolver: Option<(TextResolver, isize)>,
    caps_lock: bool,
}

impl GrabProcessor {
    /// `text_window`: when `Some(hwnd)`, key-downs get `text` resolved with the keyboard layout
    /// of that window's thread (needed by VNC; RDP sends scancodes and passes `None`).
    pub fn new(hotkey: ReleaseHotkey, text_window: Option<isize>) -> Self {
        Self {
            tracker: KeyStateTracker::new(),
            detector: HotkeyDetector::new(hotkey),
            resolver: text_window.map(|h| (TextResolver::new(), h)),
            caps_lock: false,
        }
    }

    pub fn set_hotkey(&mut self, hotkey: ReleaseHotkey) {
        self.detector.set_hotkey(hotkey);
    }

    pub fn set_caps_lock(&mut self, on: bool) {
        self.caps_lock = on;
    }

    fn modifiers(&self) -> Modifiers {
        let t = &self.tracker;
        Modifiers {
            shift: t.is_down(0x2A, false) || t.is_down(0x36, false),
            ctrl: t.is_down(0x1D, false) || t.is_down(0x1D, true),
            alt: t.is_down(0x38, false),
            altgr: t.is_down(0x38, true),
            caps_lock: self.caps_lock,
            win: t.is_down(0x5B, true) || t.is_down(0x5C, true),
        }
    }

    /// Handles one hook event, appending outgoing events. Returns `true` when the release
    /// hotkey fired: held keys were released into `out` and the caller must drop the grab.
    pub fn process(&mut self, ev: HookEvent, out: &mut Vec<InputEvent>) -> bool {
        if self.detector.on_key(ev.vk, ev.down) {
            out.extend(self.tracker.release_all());
            return true;
        }
        let Some(InputEvent::Key {
            scancode,
            extended,
            down,
            ..
        }) = ev.to_input_event()
        else {
            return false;
        };
        let was_down = self.tracker.is_down(scancode, extended);
        if !self.tracker.observe_key(scancode, extended, down) {
            return false; // up for a key the remote never saw down
        }
        if down && !was_down && scancode == 0x3A && !extended {
            self.caps_lock = !self.caps_lock;
        }
        let mods = self.modifiers();
        let text = match (&mut self.resolver, down) {
            (Some((resolver, hwnd)), true) => {
                resolver.resolve(layout_of_window(*hwnd), ev.vk, ev.scancode & 0xFF, mods)
            }
            _ => None,
        };
        out.push(InputEvent::Key {
            scancode,
            extended,
            down,
            text,
        });
        false
    }

    /// Key-ups for everything still down (focus lost, grab release, session switch).
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        self.detector.reset();
        self.tracker.release_all()
    }
}

/// Result of [`GrabController::poll`].
#[derive(Debug, Default)]
pub struct Polled {
    pub events: Vec<InputEvent>,
    /// The release hotkey fired: the UI should reflect "grab off" (and call `SetGrab(false)`).
    pub grab_released: bool,
}

/// Owns the hook thread plus the consumer state for one session window.
#[derive(Debug)]
pub struct GrabController {
    hook: KeyboardHook,
    rx: Receiver<HookEvent>,
    processor: GrabProcessor,
    policy: GrabPolicy,
    explicit: bool,
    fullscreen: bool,
    /// Set by the release hotkey: no grab until the user asks again or leaves fullscreen.
    suppressed: bool,
    grabbing: bool,
}

impl GrabController {
    pub fn new(
        target_hwnd: isize,
        policy: GrabPolicy,
        hotkey: ReleaseHotkey,
        with_text: bool,
    ) -> Result<Self, HookError> {
        let (hook, rx) = KeyboardHook::install(target_hwnd, 1024)?;
        let mut processor = GrabProcessor::new(hotkey, with_text.then_some(target_hwnd));
        // SAFETY: GetKeyState takes a plain virtual-key code.
        processor.set_caps_lock(unsafe { GetKeyState(0x14) } & 1 != 0);
        Ok(Self {
            hook,
            rx,
            processor,
            policy,
            explicit: false,
            fullscreen: false,
            suppressed: false,
            grabbing: false,
        })
    }

    pub fn is_grabbing(&self) -> bool {
        self.grabbing
    }

    pub fn hook(&self) -> &KeyboardHook {
        &self.hook
    }

    /// Explicit grab toggle. Returns key-ups to send when this ended a grab.
    pub fn set_explicit_grab(&mut self, on: bool) -> Result<Vec<InputEvent>, HookError> {
        self.explicit = on;
        if on {
            self.suppressed = false;
        }
        self.apply()
    }

    pub fn set_fullscreen(&mut self, on: bool) -> Result<Vec<InputEvent>, HookError> {
        self.fullscreen = on;
        if !on {
            self.suppressed = false;
        }
        self.apply()
    }

    fn apply(&mut self) -> Result<Vec<InputEvent>, HookError> {
        let want = !self.suppressed && self.policy.wants_grab(self.fullscreen, self.explicit);
        if want == self.grabbing {
            return Ok(Vec::new());
        }
        self.hook.set_grab(want)?;
        self.grabbing = want;
        Ok(if want {
            Vec::new()
        } else {
            self.processor.release_all()
        })
    }

    /// Drains the hook channel. Call from the session's input pump (e.g. every few ms or on a
    /// wake signal); never from the hook thread.
    pub fn poll(&mut self) -> Polled {
        let mut raw = Vec::new();
        drain(&self.rx, &mut raw);
        self.process_batch(raw)
    }

    /// Like [`Self::poll`], but first waits up to `timeout` for the next hook event, so a pump
    /// thread reacts to a key with no polling delay and still wakes regularly for its own work.
    pub fn poll_wait(&mut self, timeout: Duration) -> Polled {
        let mut raw = Vec::new();
        if let Ok(first) = self.rx.recv_timeout(timeout) {
            raw.push(first);
        }
        drain(&self.rx, &mut raw);
        self.process_batch(raw)
    }

    fn process_batch(&mut self, raw: Vec<HookEvent>) -> Polled {
        let mut polled = Polled::default();
        for ev in raw {
            if self.processor.process(ev, &mut polled.events) && !polled.grab_released {
                polled.grab_released = true;
                self.suppressed = true;
                // Stop swallowing right away; the hook is removed in `apply` below.
                if self.apply().is_err() {
                    tracing::warn!("grab release: hook uninstall failed");
                }
            }
        }
        polled
    }

    /// The view lost focus or the tab was switched away: release every held key.
    pub fn focus_lost(&mut self) -> Vec<InputEvent> {
        self.processor.release_all()
    }

    /// The OS may have removed the hook (callback timeout): install a fresh one.
    pub fn reinstall(&mut self) -> Result<(), HookError> {
        self.hook.reinstall()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(vk: u16, sc: u16, ext: bool, down: bool) -> HookEvent {
        HookEvent {
            vk,
            scancode: sc,
            flags: u32::from(ext),
            time: 0,
            down,
            extra_info: 0,
        }
    }

    #[test]
    fn policy_matrix() {
        let p = GrabPolicy::default();
        assert!(!p.wants_grab(false, false));
        assert!(p.wants_grab(true, false));
        assert!(p.wants_grab(false, true));
        let off = GrabPolicy {
            grab_in_fullscreen: false,
        };
        assert!(!off.wants_grab(true, false));
    }

    #[test]
    fn hotkey_needs_all_modifiers_either_side() {
        let mut d = HotkeyDetector::new(ReleaseHotkey::default());
        assert!(!d.on_key(0xA3, true)); // RCtrl
        assert!(!d.on_key(0x24, true), "Home with Ctrl only");
        assert!(!d.on_key(0xA4, true)); // LAlt
        assert!(d.on_key(0x24, true));
        assert!(!d.on_key(0x24, false), "release is not the hotkey");
        d.on_key(0xA3, false);
        assert!(!d.on_key(0x24, true), "Ctrl released");
    }

    #[test]
    fn hotkey_releases_held_keys_and_swallows_itself() {
        let mut p = GrabProcessor::new(ReleaseHotkey::default(), None);
        let mut out = Vec::new();
        assert!(!p.process(ev(0xA2, 0x1D, false, true), &mut out)); // Ctrl
        assert!(!p.process(ev(0xA4, 0x38, false, true), &mut out)); // Alt
        assert_eq!(out.len(), 2);
        out.clear();
        assert!(
            p.process(ev(0x24, 0x47, true, true), &mut out),
            "Home fires"
        );
        let ups: Vec<_> = out
            .iter()
            .map(|e| matches!(e, InputEvent::Key { down: false, .. }))
            .collect();
        assert_eq!(
            ups,
            vec![true, true],
            "Ctrl and Alt released, Home not forwarded"
        );
        out.clear();
        // Physical releases that arrive later are dropped (remote already released).
        p.process(ev(0x24, 0x47, true, false), &mut out);
        p.process(ev(0xA2, 0x1D, false, false), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn fake_shift_and_unknown_up_are_dropped() {
        let mut p = GrabProcessor::new(ReleaseHotkey::default(), None);
        let mut out = Vec::new();
        p.process(ev(0xA0, 0x22A, true, true), &mut out);
        p.process(ev(0x41, 0x1E, false, false), &mut out);
        assert!(out.is_empty());
        p.process(ev(0x41, 0x1E, false, true), &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn pause_and_numlock_use_wire_convention() {
        let mut p = GrabProcessor::new(ReleaseHotkey::default(), None);
        let mut out = Vec::new();
        p.process(ev(0x13, 0x45, false, true), &mut out); // Pause as Windows reports it
        p.process(ev(0x90, 0x45, true, true), &mut out); // NumLock as Windows reports it
        let keys: Vec<_> = out
            .iter()
            .filter_map(|e| match e {
                InputEvent::Key {
                    scancode, extended, ..
                } => Some((*scancode, *extended)),
                _ => None,
            })
            .collect();
        assert_eq!(keys, vec![(0x45, true), (0x45, false)]);
    }
}
