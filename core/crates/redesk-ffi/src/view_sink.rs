//! Per-session view slot: the frame sink a session writes into, switchable at runtime.
//!
//! `SessionManager::open` needs its `FrameSink` up front, but the UI attaches a view only after
//! the session exists (and may detach and re-attach, e.g. when a tab moves). The session
//! therefore always writes into a [`ViewSlot`], which forwards to whatever sink is attached and
//! discards frames while detached. The real D3D11 presenter-backed factory arrives with P05;
//! until then [`NullFrameSinkFactory`] provides sinks that discard pixels (the slot still counts
//! what passed through, which the stats overlay can use later).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use redesk_core::error::Result;
use redesk_core::ids::SessionId;
use redesk_core::session::{
    FrameSink, FrameSinkFactory, FrameSource, PointerUpdate, Rect, ViewHandle,
};

use crate::shell::{NullFrameSink, ShellView};

/// Counters of what reached an attached view. Monotonic, lock-free.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiViewStats {
    pub attached: bool,
    /// Frame updates forwarded to the attached sink.
    pub frames: u64,
    pub pointer_updates: u64,
    /// Last remote desktop size (0 until known).
    pub width: u32,
    pub height: u32,
}

/// Forwards frames to the attached sink; see the module docs.
#[derive(Default)]
pub struct ViewSlot {
    sink: RwLock<Option<Arc<dyn FrameSink>>>,
    /// The shell view behind `sink` (panel binding, input mapping); set by `attach_view`.
    view: RwLock<Option<Arc<dyn ShellView>>>,
    frames: AtomicU64,
    pointer_updates: AtomicU64,
    width: AtomicU32,
    height: AtomicU32,
    /// The session ended (or was asked to) while a view was still attached; the registry frees
    /// the slot when that view detaches.
    ended: AtomicBool,
    /// Serializes `ensure_view`: the slow part (device creation) runs under it, so concurrent
    /// prepares of one session never create two views.
    prepare: Mutex<()>,
    /// The profile's host and port (app text, set when the session opened): shown by prompts.
    endpoint: Mutex<Option<(String, u16)>>,
}

impl std::fmt::Debug for ViewSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewSlot")
            .field("attached", &self.is_attached())
            .finish_non_exhaustive()
    }
}

impl ViewSlot {
    pub fn is_attached(&self) -> bool {
        self.read().is_some()
    }

    fn read(&self) -> Option<Arc<dyn FrameSink>> {
        self.sink
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attaches `sink` (replacing any previous one) and tells it the current desktop size.
    pub fn attach(&self, sink: Arc<dyn FrameSink>) {
        let (w, h) = (
            self.width.load(Ordering::Relaxed),
            self.height.load(Ordering::Relaxed),
        );
        if w > 0 && h > 0 {
            sink.set_size(w, h);
        }
        *self
            .sink
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sink);
    }

    /// Makes sure a shell view is attached: creates it with `make` only when there is none.
    /// Check and store are one critical section per slot, so a second caller waits for the first
    /// one's view and never replaces a view that may already be bound to a panel.
    pub fn ensure_view(&self, make: impl FnOnce() -> Result<Arc<dyn ShellView>>) -> Result<()> {
        let _prepare = self.prepare.lock().unwrap_or_else(PoisonError::into_inner);
        if self.view().is_none() {
            self.attach_view(make()?);
        }
        Ok(())
    }

    pub fn set_endpoint(&self, host: String, port: u16) {
        *self.endpoint.lock().unwrap_or_else(PoisonError::into_inner) = Some((host, port));
    }

    pub fn endpoint(&self) -> Option<(String, u16)> {
        self.endpoint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Attaches a shell view: its sink receives the frames, and it stays reachable for panel
    /// binding and input mapping until `detach`. Callers go through [`Self::ensure_view`].
    fn attach_view(&self, view: Arc<dyn ShellView>) {
        let sink = view.sink();
        *self
            .view
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(view);
        self.attach(sink);
    }

    /// The attached shell view, if any.
    pub fn view(&self) -> Option<Arc<dyn ShellView>> {
        self.view
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Detaches the view; frames are discarded until the next attach.
    pub fn detach(&self) {
        *self
            .view
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        *self
            .sink
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn stats(&self) -> FfiViewStats {
        FfiViewStats {
            attached: self.is_attached(),
            frames: self.frames.load(Ordering::Relaxed),
            pointer_updates: self.pointer_updates.load(Ordering::Relaxed),
            width: self.width.load(Ordering::Relaxed),
            height: self.height.load(Ordering::Relaxed),
        }
    }
}

impl FrameSink for ViewSlot {
    fn set_size(&self, width: u32, height: u32) {
        self.width.store(width, Ordering::Relaxed);
        self.height.store(height, Ordering::Relaxed);
        if let Some(sink) = self.read() {
            sink.set_size(width, height);
        }
    }

    fn update(&self, rects: &[Rect], source: FrameSource<'_>) {
        if let Some(sink) = self.read() {
            self.frames.fetch_add(1, Ordering::Relaxed);
            sink.update(rects, source);
        }
    }

    fn pointer(&self, update: PointerUpdate) {
        if let Some(sink) = self.read() {
            self.pointer_updates.fetch_add(1, Ordering::Relaxed);
            sink.pointer(update);
        }
    }
}

/// Factory for [`NullFrameSink`]s (tests, and hosts without a presenter).
#[derive(Debug, Default)]
pub struct NullFrameSinkFactory;

impl FrameSinkFactory for NullFrameSinkFactory {
    fn create(&self, _view: ViewHandle) -> Result<Arc<dyn FrameSink>> {
        Ok(Arc::new(NullFrameSink))
    }
}

/// The slot of every open session. One lock guards the map, and every change is a single
/// critical section (no read-then-prune), so concurrent opens and terminal events can never
/// drop the slot of a live session.
///
/// Lifetime of a slot:
/// * inserted by `SessionApi::open` before the session task starts (`open_with_hook`), so no
///   event of the session can precede it;
/// * [`Self::release`] runs on `close` and on the terminal event (`Disconnected` / `Cancelled`):
///   without an attached view the slot is freed at once, with one it is marked ended and freed by
///   the `detach` that follows (the shell detaches when the tab goes away).
#[derive(Debug, Default)]
pub struct ViewRegistry(Mutex<HashMap<SessionId, Arc<ViewSlot>>>);

impl ViewRegistry {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, Arc<ViewSlot>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn insert(&self, id: SessionId, slot: Arc<ViewSlot>) {
        self.map().insert(id, slot);
    }

    pub fn get(&self, id: SessionId) -> Option<Arc<ViewSlot>> {
        self.map().get(&id).cloned()
    }

    /// The session is going away (close requested or terminal event): frees its slot unless a
    /// view is still attached, in which case the slot is freed by `detach`.
    pub fn release(&self, id: SessionId) {
        let mut map = self.map();
        let Some(slot) = map.get(&id) else {
            return;
        };
        if slot.is_attached() {
            slot.ended.store(true, Ordering::Release);
        } else {
            map.remove(&id);
        }
    }

    /// Detaches the view of `id` (idempotent: an unknown session is a no-op) and frees the slot
    /// when its session already ended.
    pub fn detach(&self, id: SessionId) {
        let mut map = self.map();
        if let Some(slot) = map.get(&id) {
            slot.detach();
            if slot.ended.load(Ordering::Acquire) {
                map.remove(&id);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.map().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::NullView;

    #[test]
    fn detached_slot_discards_and_attach_replays_the_size() {
        let slot = ViewSlot::default();
        slot.set_size(800, 600);
        slot.pointer(PointerUpdate::Default);
        assert_eq!(
            slot.stats().pointer_updates,
            0,
            "detached frames are discarded"
        );
        assert_eq!((slot.stats().width, slot.stats().height), (800, 600));

        let sink = NullFrameSinkFactory.create(ViewHandle(1)).unwrap();
        slot.attach(sink);
        assert!(slot.stats().attached);
        slot.pointer(PointerUpdate::Hidden);
        assert_eq!(slot.stats().pointer_updates, 1);

        slot.detach();
        slot.pointer(PointerUpdate::Hidden);
        assert_eq!(slot.stats().pointer_updates, 1);
        assert!(!slot.stats().attached);
    }

    #[test]
    fn concurrent_prepares_create_one_view_and_never_replace_it() {
        use std::sync::atomic::AtomicUsize;
        let slot = Arc::new(ViewSlot::default());
        let made = Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (slot, made) = (Arc::clone(&slot), Arc::clone(&made));
                std::thread::spawn(move || {
                    slot.ensure_view(|| {
                        made.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        Ok(Arc::new(NullView))
                    })
                    .unwrap();
                    slot.view().expect("view present after ensure")
                })
            })
            .collect();
        let views: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(made.load(Ordering::SeqCst), 1, "one view was created");
        assert!(views.iter().all(|v| Arc::ptr_eq(v, &views[0])));
        // A failing maker leaves the slot empty and the next prepare can retry.
        let empty = ViewSlot::default();
        assert!(
            empty
                .ensure_view(|| Err(redesk_core::RedeskError::internal("no device")))
                .is_err()
        );
        assert!(empty.view().is_none());
    }

    fn attached_slot() -> Arc<ViewSlot> {
        let slot = Arc::new(ViewSlot::default());
        slot.attach(NullFrameSinkFactory.create(ViewHandle(1)).unwrap());
        slot
    }

    #[test]
    fn release_frees_unattached_slots_and_defers_attached_ones_to_detach() {
        let registry = ViewRegistry::default();
        let (idle, shown) = (SessionId::from_raw(1), SessionId::from_raw(2));
        registry.insert(idle, Arc::new(ViewSlot::default()));
        registry.insert(shown, attached_slot());

        registry.release(idle);
        registry.release(shown);
        assert!(registry.get(idle).is_none(), "no view: freed at once");
        assert!(registry.get(shown).is_some(), "view attached: kept");

        registry.detach(shown);
        assert!(registry.is_empty(), "detach of an ended session frees it");
        registry.detach(shown); // idempotent
        registry.release(shown);
    }

    #[test]
    fn detach_of_a_live_session_keeps_its_slot() {
        let registry = ViewRegistry::default();
        let id = SessionId::from_raw(3);
        registry.insert(id, attached_slot());
        registry.detach(id);
        let slot = registry.get(id).expect("session still live");
        assert!(!slot.is_attached());
    }

    #[test]
    fn concurrent_inserts_and_releases_never_lose_other_slots() {
        let registry = Arc::new(ViewRegistry::default());
        let keep: Vec<_> = (0..4)
            .map(|t| {
                let registry = Arc::clone(&registry);
                std::thread::spawn(move || {
                    let mut kept = Vec::new();
                    for i in 0..500u64 {
                        let id = SessionId::from_raw(t * 10_000 + i + 1);
                        registry.insert(id, Arc::new(ViewSlot::default()));
                        if i % 2 == 0 {
                            registry.release(id);
                        } else {
                            kept.push(id);
                        }
                    }
                    kept
                })
            })
            .collect();
        for handle in keep {
            for id in handle.join().unwrap() {
                assert!(registry.get(id).is_some(), "slot of live session {id} lost");
            }
        }
    }
}
