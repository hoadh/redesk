//! Refcounted shared D3D11 device. All views of one pool share one device (`Arc<SharedDevice>`);
//! the device lives as long as any view or the pool holds it.
//!
//! * Created lazily and **off the UI thread** when the shell calls [`DevicePool::prewarm`] at
//!   startup (device creation costs 50-200 ms; `attach` on the UI thread only creates it if the
//!   shell forgot).
//! * Replaced on device loss ([`DevicePool::invalidate`]) and on adapter changes
//!   ([`DevicePool::on_adapter_changed`], wired to `SystemEvents`): the generation counter
//!   bumps, registered views are woken, notice the new generation and rebuild.
//! * Adapter choice: the default adapter of the pool's [`DeviceKind`]. Picking the adapter that
//!   drives a window's monitor (hybrid GPUs, ADR 0003 fallback table) is not implemented yet.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use super::PresenterError;
use super::d3d11_device::{self, SharedDevice};
use super::frame_wake::WakeSignal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Hardware,
    /// Software rasterizer: GPU-less CI and tests.
    Warp,
}

#[derive(Debug, Default)]
struct Slot {
    device: Option<Arc<SharedDevice>>,
    listeners: Vec<Weak<WakeSignal>>,
}

#[derive(Debug)]
pub struct DevicePool {
    kind: DeviceKind,
    slot: Mutex<Slot>,
    generation: AtomicU64,
}

impl DevicePool {
    pub fn new(kind: DeviceKind) -> Arc<Self> {
        Arc::new(Self {
            kind,
            slot: Mutex::new(Slot::default()),
            generation: AtomicU64::new(1),
        })
    }

    /// Process-wide hardware pool.
    pub fn global_hardware() -> Arc<Self> {
        static POOL: OnceLock<Arc<DevicePool>> = OnceLock::new();
        POOL.get_or_init(|| DevicePool::new(DeviceKind::Hardware))
            .clone()
    }

    /// Process-wide WARP pool (GPU-less CI and loopback test cores).
    pub fn global_warp() -> Arc<Self> {
        static POOL: OnceLock<Arc<DevicePool>> = OnceLock::new();
        POOL.get_or_init(|| DevicePool::new(DeviceKind::Warp))
            .clone()
    }

    fn lock(&self) -> MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// Bumps on every device replacement; views compare it against the one they built with.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// The current device, created on first use. A cached device that reports removal is
    /// replaced here, so a view that missed the notification still gets a working one.
    pub fn current(&self) -> Result<Arc<SharedDevice>, PresenterError> {
        let mut slot = self.lock();
        if let Some(dev) = slot.device.as_ref() {
            // SAFETY: plain COM query on a live device.
            if unsafe { dev.device.GetDeviceRemovedReason() }.is_ok() {
                return Ok(dev.clone());
            }
            tracing::warn!("cached d3d11 device reports removal; recreating");
            slot.device = None;
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        let dev = Arc::new(match self.kind {
            DeviceKind::Hardware => d3d11_device::create_hardware()?,
            DeviceKind::Warp => d3d11_device::create_warp()?,
        });
        slot.device = Some(dev.clone());
        Ok(dev)
    }

    /// Creates the device now (call from a background thread at startup).
    pub fn prewarm(&self) -> Result<String, PresenterError> {
        self.current().map(|d| d.adapter_name.clone())
    }

    /// Drops `lost` if it is still the pooled device. Idempotent across views that hit the same loss.
    /// Wakes every view when it did replace the device, so idle siblings rebuild right away
    /// (not at their next 1 s idle timeout).
    pub fn invalidate(&self, lost: &Arc<SharedDevice>) {
        let listeners = {
            let mut slot = self.lock();
            if !slot.device.as_ref().is_some_and(|d| Arc::ptr_eq(d, lost)) {
                return;
            }
            slot.device = None;
            self.generation.fetch_add(1, Ordering::AcqRel);
            slot.listeners.retain(|w| w.strong_count() > 0);
            slot.listeners.clone()
        };
        for w in listeners.iter().filter_map(Weak::upgrade) {
            w.notify();
        }
    }

    /// The set of adapters / the primary adapter changed (display hot-plug, GPU switch, driver
    /// update): forget the device and wake every view so it rebuilds on the new one.
    pub fn on_adapter_changed(&self) {
        let listeners: Vec<_> = {
            let mut slot = self.lock();
            slot.device = None;
            self.generation.fetch_add(1, Ordering::AcqRel);
            slot.listeners.retain(|w| w.strong_count() > 0);
            slot.listeners.clone()
        };
        for w in listeners.iter().filter_map(Weak::upgrade) {
            w.notify();
        }
    }

    /// Views register their wake signal so adapter changes reach idle views.
    pub(crate) fn subscribe(&self, wake: &Arc<WakeSignal>) {
        let mut slot = self.lock();
        slot.listeners.retain(|w| w.strong_count() > 0);
        slot.listeners.push(Arc::downgrade(wake));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_one_device_and_replaces_it_on_adapter_change() {
        let pool = DevicePool::new(DeviceKind::Warp);
        let a = pool.current().unwrap();
        let b = pool.current().unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let g = pool.generation();
        pool.invalidate(&a);
        assert!(pool.generation() > g);
        let c = pool.current().unwrap();
        assert!(!Arc::ptr_eq(&a, &c));
        pool.invalidate(&a); // stale: no effect
        assert!(Arc::ptr_eq(&c, &pool.current().unwrap()));
        let g = pool.generation();
        pool.on_adapter_changed();
        assert!(pool.generation() > g);
        assert!(!Arc::ptr_eq(&c, &pool.current().unwrap()));
    }
}
