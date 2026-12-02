//! DXGI adapter-list change detection (`IDXGIFactory7::RegisterAdaptersChangedEvent`).
//!
//! Owned and used by the system-events window thread only (COM objects are not shared).
//! The caller owns the event handle and waits on it; this type only registers it.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory7,
};

/// A DXGI factory registered to signal an event whenever the adapter list changes.
#[derive(Debug)]
pub(crate) struct AdapterWatch {
    factory: IDXGIFactory7,
    cookie: u32,
    event: HANDLE,
}

impl AdapterWatch {
    /// Creates a factory and registers `event` (must stay valid for the watch's lifetime).
    pub(crate) fn new(event: HANDLE) -> windows_core::Result<Self> {
        let (factory, cookie) = Self::register(event)?;
        Ok(Self {
            factory,
            cookie,
            event,
        })
    }

    fn register(event: HANDLE) -> windows_core::Result<(IDXGIFactory7, u32)> {
        // SAFETY: plain factory creation; no pointers involved.
        let factory: IDXGIFactory7 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))? };
        // SAFETY: `event` is a valid event handle owned by the caller for the watch's lifetime.
        let cookie = unsafe { factory.RegisterAdaptersChangedEvent(event)? };
        Ok((factory, cookie))
    }

    /// True while the factory still reflects the current adapter list.
    pub(crate) fn is_current(&self) -> bool {
        // SAFETY: valid factory owned by `self`.
        unsafe { self.factory.IsCurrent().as_bool() }
    }

    /// Replaces the (now stale) factory by a fresh one and registers the event again.
    pub(crate) fn rearm(&mut self) -> windows_core::Result<()> {
        let (factory, cookie) = Self::register(self.event)?;
        self.unregister();
        self.factory = factory;
        self.cookie = cookie;
        Ok(())
    }

    fn unregister(&self) {
        // SAFETY: `cookie` came from RegisterAdaptersChangedEvent on this factory.
        let _ = unsafe { self.factory.UnregisterAdaptersChangedEvent(self.cookie) };
    }
}

impl Drop for AdapterWatch {
    fn drop(&mut self) {
        self.unregister();
    }
}
