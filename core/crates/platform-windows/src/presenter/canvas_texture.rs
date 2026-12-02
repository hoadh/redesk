//! GPU side of the canvas: one BGRA texture the size of the remote desktop, updated by
//! bounds-checked partial uploads (`UpdateSubresource` with a box).

use redesk_core::session::Rect;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE, ID3D11ShaderResourceView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::PresenterError;
use super::d3d11_device::SharedDevice;

fn texture_desc(
    width: u32,
    height: u32,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

/// Remote framebuffer on the GPU.
#[derive(Debug)]
pub struct CanvasTexture {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    width: u32,
    height: u32,
}

impl CanvasTexture {
    pub fn new(dev: &SharedDevice, width: u32, height: u32) -> Result<Self, PresenterError> {
        let desc = texture_desc(width, height, D3D11_USAGE_DEFAULT);
        let mut tex = None;
        // SAFETY: valid descriptor and out-pointer; D3D11 zero-initializes default textures.
        unsafe { dev.device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        let texture: ID3D11Texture2D = tex.ok_or(PresenterError::NoDevice)?;
        Ok(Self {
            srv: shader_view(dev, &texture)?,
            texture,
            width,
            height,
        })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn srv(&self) -> &ID3D11ShaderResourceView {
        &self.srv
    }

    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    /// Uploads `rect` from `data` (tight rows of `rect.width * 4` bytes). Rejects rects outside
    /// the texture and data that is too short, so a bad caller cannot cause an over-read.
    pub fn upload(
        &self,
        dev: &SharedDevice,
        rect: &Rect,
        data: &[u8],
    ) -> Result<(), PresenterError> {
        let x1 = u64::from(rect.x) + u64::from(rect.width);
        let y1 = u64::from(rect.y) + u64::from(rect.height);
        let row = u64::from(rect.width) * 4;
        if rect.width == 0
            || rect.height == 0
            || x1 > u64::from(self.width)
            || y1 > u64::from(self.height)
            || (data.len() as u64) < row * u64::from(rect.height)
        {
            return Err(PresenterError::Thread(format!(
                "bad canvas upload {rect:?}"
            )));
        }
        let dst = D3D11_BOX {
            left: rect.x,
            top: rect.y,
            front: 0,
            right: x1 as u32,
            bottom: y1 as u32,
            back: 1,
        };
        let _ctx = dev.lock_context();
        // SAFETY: `data` holds `rect.height` rows of `row` bytes (checked above) and the box lies
        // inside the texture; UpdateSubresource copies synchronously, so `data` need not outlive it.
        unsafe {
            dev.context.UpdateSubresource(
                &self.texture,
                0,
                Some(&dst),
                data.as_ptr().cast(),
                row as u32,
                0,
            );
        }
        Ok(())
    }
}

pub(crate) fn shader_view(
    dev: &SharedDevice,
    texture: &ID3D11Texture2D,
) -> Result<ID3D11ShaderResourceView, PresenterError> {
    let mut srv = None;
    // SAFETY: valid texture created with SHADER_RESOURCE; default view description.
    unsafe {
        dev.device
            .CreateShaderResourceView(texture, None, Some(&mut srv))?
    };
    srv.ok_or(PresenterError::NoDevice)
}

/// Immutable BGRA texture from tight pixel data (cursor shapes).
pub fn immutable_texture(
    dev: &SharedDevice,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<ID3D11ShaderResourceView, PresenterError> {
    if bgra.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(PresenterError::Thread("cursor bitmap size mismatch".into()));
    }
    let desc = texture_desc(width, height, D3D11_USAGE_IMMUTABLE);
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: bgra.as_ptr().cast(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    // SAFETY: `bgra` holds exactly `height` rows of `width * 4` bytes (checked above).
    unsafe {
        dev.device
            .CreateTexture2D(&desc, Some(&init), Some(&mut tex))?
    };
    shader_view(dev, &tex.ok_or(PresenterError::NoDevice)?)
}
