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
    /// COM identity (`IUnknown` pointer) of the panel: stable across interface pointers, used to
    /// tell which attachment currently owns the panel's swapchain.
    identity: usize,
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
        let identity = unknown
            .cast::<IUnknown>()
            .map_err(|_| PresenterError::InvalidPanel)?
            .as_raw() as usize; // the temporary AddRef is released right here, on the UI thread
        Ok(Self {
            native: ManuallyDrop::new(native),
            ui_thread: std::thread::current().id(),
            identity,
        })
    }

    /// COM identity of the panel (see the field docs).
    pub fn identity(&self) -> usize {
        self.identity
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

/// A fake `SwapChainPanel` (any COM object with `ISwapChainPanelNative`) for tests: records every
/// `SetSwapChain` call and the thread it ran on. Real panels need a WinUI app.
#[cfg(feature = "test-hooks")]
pub mod fake {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;

    use windows_core::{HRESULT, IUnknown, Interface, implement};

    use super::com::{ISwapChainPanelNative, ISwapChainPanelNative_Impl};

    /// What the fake panel observed.
    #[derive(Debug, Default)]
    pub struct FakePanelState {
        pub set_calls: AtomicU64,
        pub clear_calls: AtomicU64,
        /// A swapchain is currently shown.
        pub shown: AtomicBool,
        pub threads: Mutex<Vec<ThreadId>>,
    }

    #[implement(ISwapChainPanelNative)]
    struct FakePanelImpl {
        state: Arc<FakePanelState>,
    }

    impl ISwapChainPanelNative_Impl for FakePanelImpl_Impl {
        unsafe fn SetSwapChain(&self, swapchain: *mut c_void) -> HRESULT {
            let s = &self.state;
            s.set_calls.fetch_add(1, Ordering::SeqCst);
            if swapchain.is_null() {
                s.clear_calls.fetch_add(1, Ordering::SeqCst);
            }
            s.shown.store(!swapchain.is_null(), Ordering::SeqCst);
            s.threads
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(std::thread::current().id());
            HRESULT(0)
        }
    }

    #[derive(Debug)]
    pub struct FakePanel {
        unknown: IUnknown,
        pub state: Arc<FakePanelState>,
    }

    impl FakePanel {
        pub fn new() -> Self {
            let state = Arc::new(FakePanelState::default());
            let unknown: IUnknown = FakePanelImpl {
                state: state.clone(),
            }
            .into();
            Self { unknown, state }
        }

        /// The raw `IUnknown*` to pass to `attach_panel` (valid while `self` lives).
        pub fn raw(&self) -> u64 {
            self.unknown.as_raw() as usize as u64
        }
    }

    impl Default for FakePanel {
        fn default() -> Self {
            Self::new()
        }
    }
}
