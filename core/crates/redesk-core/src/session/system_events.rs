//! Power / network / display notifications. The platform crate implements [`SystemEvents`]
//! (P05); every session subscribes (reconnect trigger, display change) and so will the
//! SSH tunnel pool (P08). [`ManualSystemEvents`] serves tests and non-Windows hosts.

use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SystemEvent {
    Suspend,
    Resume,
    NetworkChanged,
    DisplayChanged,
    /// The GPU adapter changed or was reset: presenters must rebuild their device.
    AdapterChanged,
}

impl SystemEvent {
    /// Events after which an immediate reconnect attempt is worthwhile.
    pub fn triggers_reconnect(self) -> bool {
        matches!(self, Self::Resume | Self::NetworkChanged)
    }
}

pub trait SystemEvents: Send + Sync {
    /// New receiver; sees only events sent after this call. A slow receiver may get `Lagged`.
    fn subscribe(&self) -> broadcast::Receiver<SystemEvent>;
}

/// Capacity of the broadcast channel (events are rare; lag is not a realistic concern).
const CAPACITY: usize = 32;

#[derive(Debug, Clone)]
pub struct ManualSystemEvents {
    tx: broadcast::Sender<SystemEvent>,
}

impl Default for ManualSystemEvents {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualSystemEvents {
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(CAPACITY).0,
        }
    }

    /// Broadcasts `event`; returns the number of receivers that will see it.
    pub fn emit(&self, event: SystemEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }
}

impl SystemEvents for ManualSystemEvents {
    fn subscribe(&self) -> broadcast::Receiver<SystemEvent> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fans_out_to_every_subscriber() {
        let events = ManualSystemEvents::new();
        let (mut a, mut b) = (events.subscribe(), events.subscribe());
        assert_eq!(events.emit(SystemEvent::Resume), 2);
        assert_eq!(a.recv().await.unwrap(), SystemEvent::Resume);
        assert_eq!(b.recv().await.unwrap(), SystemEvent::Resume);
        assert_eq!(ManualSystemEvents::new().emit(SystemEvent::Suspend), 0);
    }

    #[test]
    fn only_resume_and_network_change_trigger_reconnect() {
        assert!(SystemEvent::Resume.triggers_reconnect());
        assert!(SystemEvent::NetworkChanged.triggers_reconnect());
        for e in [
            SystemEvent::Suspend,
            SystemEvent::DisplayChanged,
            SystemEvent::AdapterChanged,
        ] {
            assert!(!e.triggers_reconnect());
        }
    }
}
