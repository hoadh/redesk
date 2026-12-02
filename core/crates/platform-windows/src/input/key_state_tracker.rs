//! Pressed-key tracker: remembers which keys the remote side believes are down so they can be
//! released on focus loss, grab release or session switch (no stuck Ctrl/Alt/Shift remotely).

use std::collections::BTreeSet;

use redesk_core::session::InputEvent;

/// Wire key identity: `(scancode, extended)`.
type KeyId = (u16, bool);

#[derive(Debug, Default)]
pub struct KeyStateTracker {
    down: BTreeSet<KeyId>,
}

impl KeyStateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a key transition. Returns `true` when the remote-visible state changed, i.e. a
    /// key-up for a key that is not down returns `false` (callers drop such events).
    /// A repeated key-down (auto-repeat) returns `true`: it must still reach the remote.
    pub fn observe_key(&mut self, scancode: u16, extended: bool, down: bool) -> bool {
        if down {
            self.down.insert((scancode, extended));
            true
        } else {
            self.down.remove(&(scancode, extended))
        }
    }

    /// Updates from an outgoing event; non-key events are ignored except [`InputEvent::FocusLost`],
    /// which clears the set (the core releases the keys itself on that event).
    pub fn observe(&mut self, event: &InputEvent) {
        match event {
            InputEvent::Key {
                scancode,
                extended,
                down,
                ..
            } => {
                self.observe_key(*scancode, *extended, *down);
            }
            InputEvent::FocusLost => self.down.clear(),
            _ => {}
        }
    }

    pub fn is_down(&self, scancode: u16, extended: bool) -> bool {
        self.down.contains(&(scancode, extended))
    }

    pub fn is_empty(&self) -> bool {
        self.down.is_empty()
    }

    /// Key-up events for every key still down, (sorted by scancode), and clears the tracker. Call on FocusLost, grab release and session switch.
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        std::mem::take(&mut self.down)
            .into_iter()
            .map(|(scancode, extended)| InputEvent::Key {
                scancode,
                extended,
                down: false,
                text: None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(sc: u16, ext: bool, down: bool) -> InputEvent {
        InputEvent::Key {
            scancode: sc,
            extended: ext,
            down,
            text: None,
        }
    }

    #[test]
    fn release_all_emits_up_for_held_keys_only() {
        let mut t = KeyStateTracker::new();
        t.observe(&key(0x1D, false, true)); // Ctrl
        t.observe(&key(0x38, true, true)); // AltGr
        t.observe(&key(0x1E, false, true));
        t.observe(&key(0x1E, false, false)); // A released normally
        let ups = t.release_all();
        assert_eq!(ups, vec![key(0x1D, false, false), key(0x38, true, false)]);
        assert!(t.is_empty());
        assert!(t.release_all().is_empty(), "second call is a no-op");
    }

    #[test]
    fn extended_and_plain_are_different_keys() {
        let mut t = KeyStateTracker::new();
        assert!(t.observe_key(0x1D, true, true));
        assert!(!t.is_down(0x1D, false));
        assert!(!t.observe_key(0x1D, false, false), "up for a key not down");
        assert!(
            t.observe_key(0x1D, true, true),
            "auto-repeat still forwarded"
        );
        assert!(t.observe_key(0x1D, true, false));
    }

    #[test]
    fn focus_lost_clears_state() {
        let mut t = KeyStateTracker::new();
        t.observe(&key(0x2A, false, true));
        t.observe(&InputEvent::FocusLost);
        assert!(t.is_empty());
    }
}
