//! Binding a DXGI composition swapchain to a WinUI 3 `SwapChainPanel`.
//!
//! The foreign side passes the panel's raw `IInspectable*` as an integer. We validate it by
//! `QueryInterface` for `ISwapChainPanelNative` (which AddRefs our own reference), and only call
//! it on the thread that attached it (the UI thread): XAML objects are thread-affine.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::thread::ThreadId;

use windows::Win32::Graphics::Dxgi::IDXGISwapChain1;
use windows_core::{IUnknown, Interface};

use super::PresenterError;
use com::ISwapChainPanelNative;

mod com {
    #![allow(non_snake_case)] // COM method names follow the Windows SDK
    use std::ffi::c_void;
    use windows_core::{HRESULT, IUnknown, IUnknown_Vtbl, interface};

    /// `ISwapChainPanelNative` from `microsoft.ui.xaml.media.dxinterop.h` (WinUI 3 / Windows App SDK IID).
    #[interface("63aad0b8-7c24-40ff-85a8-640d944cc325")]
    pub(crate) unsafe trait ISwapChainPanelNative: IUnknown {
        fn SetSwapChain(&self, swapchain: *mut c_void) -> HRESULT;
    }

    /// Calls `SetSwapChain` (generated methods are module-private).
    ///
    /// # Safety
    /// Must run on the panel's UI thread; `swapchain` is null or a live `IDXGISwapChain`.
    pub(crate) unsafe fn set_swap_chain(
        native: &ISwapChainPanelNative,
        swapchain: *mut c_void,
    ) -> HRESULT {
        // SAFETY: forwarded caller contract.
        unsafe { native.SetSwapChain(swapchain) }
    }
}

/// A validated, AddRef'd panel reference pinned to the thread that created it.
///
/// Invariant (enforced here, not by callers): the XAML object is only called and only released
/// on `ui_thread`. Dropped anywhere else, the reference is deliberately leaked instead.
#[derive(Debug)]
pub struct PanelBinding {
    native: ManuallyDrop<ISwapChainPanelNative>,
    ui_thread: ThreadId,
}

// SAFETY: moving the binding between threads is fine because every use of `native`
// (`set_swapchain`, `Drop`) checks `ui_thread` first. Not `Sync`: `Presenter` wraps it in a Mutex.
unsafe impl Send for PanelBinding {}

impl Drop for PanelBinding {
    fn drop(&mut self) {
        if self.is_current_thread() {
            // SAFETY: on the owning UI thread; `native` is dropped (Released) exactly once.
            unsafe { ManuallyDrop::drop(&mut self.native) };
        } else {
            // Releasing a thread-affine XAML object off its thread is undefined: leak one ref.
            tracing::warn!("panel binding dropped off the UI thread; leaking one panel reference");
        }
    }
}

impl PanelBinding {
    /// Validates `raw` (an `IUnknown`/`IInspectable` pointer owned by the caller).
    ///
    /// # Safety
    /// `raw` must be null or point to a live COM object for the duration of this call.
    pub unsafe fn from_raw(raw: u64) -> Result<Self, PresenterError> {
        let ptr = raw as usize as *mut c_void;
        // SAFETY: caller guarantees `ptr` is null or a live COM object; borrowed (no AddRef).
        let unknown =
            unsafe { IUnknown::from_raw_borrowed(&ptr) }.ok_or(PresenterError::InvalidPanel)?;
        let native = unknown
            .cast::<ISwapChainPanelNative>()
            .map_err(|_| PresenterError::InvalidPanel)?;
        Ok(Self {
            native: ManuallyDrop::new(native),
            ui_thread: std::thread::current().id(),
        })
    }

    pub fn is_current_thread(&self) -> bool {
        std::thread::current().id() == self.ui_thread
    }

    /// Sets (or clears with `None`) the panel's swapchain. UI thread only.
    pub fn set_swapchain(&self, swapchain: Option<&IDXGISwapChain1>) -> Result<(), PresenterError> {
        if !self.is_current_thread() {
            return Err(PresenterError::WrongThread);
        }
        let raw = swapchain.map_or(std::ptr::null_mut(), |s| s.as_raw());
        // SAFETY: on the owning UI thread; `raw` is null or a live swapchain kept alive by caller.
        unsafe { com::set_swap_chain(&self.native, raw) }.ok()?;
        Ok(())
    }
}
