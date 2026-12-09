//! Input events, view geometry, session actions and the per-session control queue.
//!
//! `SessionManager::send_input` never blocks: messages go into a [`ControlQueue`] that the
//! session driver drains. Pointer moves are coalesced there (latest position wins) so a slow
//! protocol cannot build an unbounded backlog of mouse moves; button transitions, keys and
//! every other event keep their order and are never merged.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

/// Keyboard, pointer and text input from the view. New variants may be added: a connector
/// ignores the ones it does not know.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InputEvent {
    Key {
        /// Set-1 scancode of the physical key (wire convention, `platform_windows::input::scancode`).
        scancode: u16,
        extended: bool,
        down: bool,
        /// The character the key-down produced with the local layout and modifiers (Shift,
        /// Caps Lock, AltGr, a composed dead key). `None` on key-up, for modifiers, control
        /// keys and dead keys. Both keyboard paths (windowed and grab) fill it. Keysym protocols
        /// (VNC) send it; scancode protocols (RDP) ignore it.
        text: Option<String>,
    },
    /// Position in remote-desktop pixels; `buttons` is the pressed-button bitmask.
    Pointer {
        x: f32,
        y: f32,
        buttons: u8,
    },
    Wheel {
        dx: i16,
        dy: i16,
    },
    Text(String),
    /// The view lost focus: release every held key and button.
    FocusLost,
}

/// Size of the presenting view in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewGeometry {
    pub width: u32,
    pub height: u32,
    /// Display scale in percent (100, 125, 150 ...).
    pub scale_percent: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionAction {
    SendCtrlAltDel,
    /// Keyboard grab on/off (system shortcuts go to the remote side).
    SetGrab(bool),
    /// Ask the server for a full frame (after the view was re-attached).
    RequestRefresh,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ControlMsg {
    Input(InputEvent),
    Resize(ViewGeometry),
    Action(SessionAction),
}

/// Result of [`ControlQueue::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Queued,
    /// Merged into the pending message at the tail.
    Coalesced,
    /// Queue full: the message was discarded.
    Dropped,
}

/// Hard cap on queued messages (a stalled protocol must not grow memory without bound).
pub const MAX_QUEUED: usize = 4096;

#[derive(Debug, Default)]
pub struct ControlQueue {
    items: Mutex<VecDeque<ControlMsg>>,
    wake: Notify,
}

impl ControlQueue {
    pub fn new() -> Self {
        Self::default()
    }

    fn items(&self) -> MutexGuard<'_, VecDeque<ControlMsg>> {
        self.items.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `msg`. Only the message at the tail is ever replaced, so relative order with
    /// keys, buttons and actions is preserved:
    /// * `Pointer` replaces a tail `Pointer` with the **same button mask** (a pure move);
    /// * `Resize` replaces a tail `Resize`.
    pub fn push(&self, msg: ControlMsg) -> PushOutcome {
        let mut items = self.items();
        let merged = match (items.back_mut(), &msg) {
            (
                Some(ControlMsg::Input(InputEvent::Pointer { x, y, buttons })),
                ControlMsg::Input(InputEvent::Pointer {
                    x: nx,
                    y: ny,
                    buttons: nb,
                }),
            ) if buttons == nb => {
                (*x, *y) = (*nx, *ny);
                true
            }
            (Some(ControlMsg::Resize(old)), ControlMsg::Resize(new)) => {
                *old = *new;
                true
            }
            _ => false,
        };
        let outcome = if merged {
            PushOutcome::Coalesced
        } else if items.len() >= MAX_QUEUED {
            PushOutcome::Dropped
        } else {
            items.push_back(msg);
            PushOutcome::Queued
        };
        drop(items);
        if outcome != PushOutcome::Dropped {
            // `notify_one` stores a permit, so a push before the consumer waits is not lost.
            self.wake.notify_one();
        }
        outcome
    }

    pub fn try_pop(&self) -> Option<ControlMsg> {
        self.items().pop_front()
    }

    /// Waits for the next message. Cancel-safe.
    pub async fn next(&self) -> ControlMsg {
        loop {
            if let Some(msg) = self.try_pop() {
                return msg;
            }
            self.wake.notified().await;
        }
    }

    /// Drops input and actions queued while no session was running (keystrokes typed during
    /// connect must not reach the remote machine), keeping only the latest resize.
    pub fn discard_stale(&self) {
        let mut items = self.items();
        let last_resize = items.iter().rev().find_map(|m| match m {
            ControlMsg::Resize(g) => Some(*g),
            _ => None,
        });
        items.clear();
        items.extend(last_resize.map(ControlMsg::Resize));
    }

    pub fn len(&self) -> usize {
        self.items().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ptr(x: f32, buttons: u8) -> ControlMsg {
        ControlMsg::Input(InputEvent::Pointer { x, y: 0.0, buttons })
    }

    #[test]
    fn moves_coalesce_but_button_transitions_never() {
        let q = ControlQueue::new();
        assert_eq!(q.push(ptr(1.0, 0)), PushOutcome::Queued);
        assert_eq!(q.push(ptr(2.0, 0)), PushOutcome::Coalesced);
        assert_eq!(q.push(ptr(2.0, 1)), PushOutcome::Queued, "button down");
        assert_eq!(q.push(ptr(3.0, 1)), PushOutcome::Coalesced, "drag move");
        assert_eq!(q.push(ptr(3.0, 0)), PushOutcome::Queued, "button up");
        assert_eq!(q.len(), 3);
        assert_eq!(q.try_pop(), Some(ptr(2.0, 0)));
        assert_eq!(q.try_pop(), Some(ptr(3.0, 1)));
        assert_eq!(q.try_pop(), Some(ptr(3.0, 0)));
    }

    #[test]
    fn nothing_merges_across_a_key() {
        let q = ControlQueue::new();
        let key = ControlMsg::Input(InputEvent::Key {
            scancode: 0x1E,
            extended: false,
            down: true,
            text: None,
        });
        q.push(ptr(1.0, 0));
        q.push(key.clone());
        assert_eq!(q.push(ptr(2.0, 0)), PushOutcome::Queued);
        assert_eq!(q.len(), 3);
    }

    #[test]
    fn queue_is_bounded_and_discard_keeps_latest_resize() {
        let q = ControlQueue::new();
        for i in 0..MAX_QUEUED {
            q.push(ControlMsg::Input(InputEvent::Wheel {
                dx: 0,
                dy: i as i16,
            }));
        }
        assert_eq!(
            q.push(ControlMsg::Input(InputEvent::FocusLost)),
            PushOutcome::Dropped
        );
        let geo = |w| ViewGeometry {
            width: w,
            height: 100,
            scale_percent: 100,
        };
        q.try_pop();
        q.push(ControlMsg::Resize(geo(1)));
        q.push(ControlMsg::Resize(geo(2)));
        q.discard_stale();
        assert_eq!(q.try_pop(), Some(ControlMsg::Resize(geo(2))));
        assert!(q.is_empty());
    }

    #[tokio::test]
    async fn next_wakes_on_push() {
        let q = std::sync::Arc::new(ControlQueue::new());
        let waiter = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::task::yield_now().await;
        q.push(ControlMsg::Action(SessionAction::SendCtrlAltDel));
        assert_eq!(
            waiter.await.unwrap(),
            ControlMsg::Action(SessionAction::SendCtrlAltDel)
        );
    }
}
