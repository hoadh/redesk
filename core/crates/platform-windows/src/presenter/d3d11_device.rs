//! Shared D3D11 device: created once per process (off the UI thread), multithread-protected,
//! BGRA-capable. WARP devices are created on demand for GPU-less CI tests.

use std::sync::{Arc, Mutex, MutexGuard};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_FLAG, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIFactory2};
use windows_core::Interface;

use super::PresenterError;

/// A D3D11 device plus its immediate context and the DXGI factory that owns its adapter.
#[derive(Debug)]
pub struct SharedDevice {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub factory: IDXGIFactory2,
    pub adapter_name: String,
    pub is_warp: bool,
    /// Serializes *sequences* of immediate-context calls (see [`SharedDevice::lock_context`]).
    context_lock: Mutex<()>,
}

// No manual Send/Sync: windows-rs already marks these interfaces Send + Sync.
// `SetMultithreadProtected(TRUE)` (set in `create`) only makes each single call atomic. The
// pipeline state (bound render target, shaders, constant buffers, SRVs) lives in the context,
// not in the calling thread, so a render pass (bind -> draw -> unbind) from one view must not
// interleave with another view's pass on the same device. Every multi-call sequence on
// `context` therefore runs under `lock_context()`.

impl SharedDevice {
    /// Device-scoped lock for sequences of immediate-context calls: a whole render pass (bind ->
    /// draw -> unbind), canvas uploads, readbacks, `Flush`. Hold it as briefly as possible and
    /// never across `Present` (a vsync-blocked Present would stall every other view). Not
    /// reentrant: do not call a function that takes it while holding the guard.
    pub fn lock_context(&self) -> MutexGuard<'_, ()> {
        self.context_lock.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Returns the process-wide hardware device (shared pool), creating it on first use.
/// Call once from a background thread at startup (`prewarm`) so the UI thread never pays for it.
pub fn shared_hardware_device() -> Result<Arc<SharedDevice>, PresenterError> {
    super::DevicePool::global_hardware().current()
}

/// Creates a new WARP (software) device. Used by tests and as a no-GPU fallback.
pub fn create_warp_device() -> Result<Arc<SharedDevice>, PresenterError> {
    Ok(Arc::new(create(D3D_DRIVER_TYPE_WARP)?))
}

pub(super) fn create_hardware() -> Result<SharedDevice, PresenterError> {
    create(D3D_DRIVER_TYPE_HARDWARE)
}

pub(super) fn create_warp() -> Result<SharedDevice, PresenterError> {
    create(D3D_DRIVER_TYPE_WARP)
}

fn create(driver: D3D_DRIVER_TYPE) -> Result<SharedDevice, PresenterError> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device = None;
    let mut context = None;
    // SAFETY: out-pointers reference live locals; no adapter => default adapter for `driver`.
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    let device: ID3D11Device = device.ok_or(PresenterError::NoDevice)?;
    let context: ID3D11DeviceContext = context.ok_or(PresenterError::NoDevice)?;

    // SAFETY: plain COM calls on a valid device; QI results are checked.
    unsafe {
        let mt: ID3D11Multithread = context.cast()?;
        let _previous = mt.SetMultithreadProtected(true);
        let dxgi: IDXGIDevice = device.cast()?;
        let adapter = dxgi.GetAdapter()?;
        let factory: IDXGIFactory2 = adapter.GetParent()?;
        let desc = adapter.GetDesc()?;
        let len = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let adapter_name = String::from_utf16_lossy(&desc.Description[..len]);
        tracing::info!(adapter = %adapter_name, warp = driver == D3D_DRIVER_TYPE_WARP, "d3d11 device created");
        Ok(SharedDevice {
            device,
            context,
            factory,
            adapter_name,
            is_warp: driver == D3D_DRIVER_TYPE_WARP,
            context_lock: Mutex::new(()),
        })
    }
}

/// Copies a BGRA texture to CPU memory (tightly packed, `width * height` u32 pixels).
pub fn read_back_bgra(
    dev: &SharedDevice,
    texture: &ID3D11Texture2D,
) -> Result<Vec<u32>, PresenterError> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    let _ctx = dev.lock_context();
    // SAFETY: `desc` is a valid out-pointer; staging texture lives for this scope only.
    unsafe {
        texture.GetDesc(&mut desc);
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: D3D11_BIND_FLAG(0).0 as u32,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
            MipLevels: 1,
            ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..desc
        };
        let mut staging = None;
        dev.device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
        let staging: ID3D11Texture2D = staging.ok_or(PresenterError::NoDevice)?;
        dev.context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        dev.context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let (w, h) = (desc.Width as usize, desc.Height as usize);
        let mut out = Vec::with_capacity(w * h);
        for row in 0..h {
            let src = (mapped.pData as *const u8).add(row * mapped.RowPitch as usize) as *const u32;
            out.extend_from_slice(std::slice::from_raw_parts(src, w));
        }
        dev.context.Unmap(&staging, 0);
        Ok(out)
    }
}
