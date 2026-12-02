//! Draws the canvas (and the software cursor) into any BGRA render target: the swapchain back
//! buffer in production, a plain texture in the WARP golden tests.

use std::sync::Arc;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, D3D11_VIEWPORT, ID3D11ShaderResourceView, ID3D11Texture2D,
};

use super::PresenterError;
use super::canvas_texture::CanvasTexture;
use super::d3d11_device::SharedDevice;
use super::scaling::{Layout, rect_to_ndc};
use super::shaders::{Pipeline, QuadParams};

/// Cursor quad to draw after the canvas.
#[derive(Debug)]
pub struct CursorDraw<'a> {
    pub srv: &'a ID3D11ShaderResourceView,
    /// Destination in view pixels: left, top, right, bottom.
    pub rect: [f32; 4],
}

/// One frame's worth of drawing input.
#[derive(Debug)]
pub struct DrawInput<'a> {
    pub canvas: Option<&'a CanvasTexture>,
    pub layout: Option<Layout>,
    /// Letterbox / background color, RGBA 0..1.
    pub letterbox: [f32; 4],
    pub cursor: Option<CursorDraw<'a>>,
}

#[derive(Debug)]
pub struct Renderer {
    dev: Arc<SharedDevice>,
    pipeline: Pipeline,
}

impl Renderer {
    pub fn new(dev: Arc<SharedDevice>) -> Result<Self, PresenterError> {
        let pipeline = Pipeline::new(&dev.device)?;
        Ok(Self { dev, pipeline })
    }

    fn set_params(&self, dest_px: [f32; 4], uv: [f32; 4], view: (u32, u32)) {
        let p = QuadParams {
            dest_ndc: rect_to_ndc(dest_px, view),
            uv,
        };
        // SAFETY: `p` is a plain repr(C) struct matching the cbuffer; UpdateSubresource copies it.
        unsafe {
            self.dev.context.UpdateSubresource(
                &self.pipeline.params,
                0,
                None,
                (&raw const p).cast(),
                0,
                0,
            );
        }
    }

    fn set_scissor(&self, r: [f32; 4], view: (u32, u32)) {
        let clamp = |v: f32, max: u32| (v.floor().max(0.0) as i32).min(max as i32);
        let rect = RECT {
            left: clamp(r[0], view.0),
            top: clamp(r[1], view.1),
            right: clamp(r[2].ceil(), view.0),
            bottom: clamp(r[3].ceil(), view.1),
        };
        // SAFETY: plain state call with a valid rect.
        unsafe { self.dev.context.RSSetScissorRects(Some(&[rect])) };
    }

    /// Clears `target` to the letterbox color, draws the canvas per `layout`, then the cursor.
    /// Does not present.
    pub fn draw(
        &self,
        target: &ID3D11Texture2D,
        input: &DrawInput<'_>,
    ) -> Result<(), PresenterError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid texture; `desc` is a valid out-pointer.
        unsafe { target.GetDesc(&mut desc) };
        let view = (desc.Width, desc.Height);
        let ctx = &self.dev.context;
        let p = &self.pipeline;
        let mut rtv = None;
        // One whole pass is one critical section on the shared context: another view's pass must
        // not rebind the target / constant buffer between our bind and Draw. Released on return,
        // i.e. before the caller presents.
        let _ctx = self.dev.lock_context();
        // SAFETY: `target` is a render-target-capable texture of this device; every state call
        // below passes live objects owned by `self`/`input`, and the targets are unbound at the
        // end so a later ResizeBuffers sees no outstanding references.
        unsafe {
            self.dev
                .device
                .CreateRenderTargetView(target, None, Some(&mut rtv))?;
            let rtv = rtv.ok_or(PresenterError::NoDevice)?;
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: view.0 as f32,
                Height: view.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.RSSetState(&p.raster);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&p.vs, None);
            ctx.PSSetShader(&p.ps, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(p.params.clone())]));
            ctx.ClearRenderTargetView(&rtv, &input.letterbox);

            if let (Some(canvas), Some(layout)) = (input.canvas, input.layout.as_ref()) {
                self.set_scissor([0.0, 0.0, view.0 as f32, view.1 as f32], view);
                self.set_params(layout.dest, layout.uv, view);
                ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
                ctx.PSSetSamplers(0, Some(&[Some(p.sampler(layout.sampling).clone())]));
                ctx.PSSetShaderResources(0, Some(&[Some(canvas.srv().clone())]));
                ctx.Draw(4, 0);
                if let Some(c) = &input.cursor {
                    self.set_scissor(layout.dest, view);
                    self.set_params(c.rect, [0.0, 0.0, 1.0, 1.0], view);
                    ctx.OMSetBlendState(Some(&p.blend_premultiplied), None, 0xFFFF_FFFF);
                    ctx.PSSetShaderResources(0, Some(&[Some(c.srv.clone())]));
                    ctx.Draw(4, 0);
                }
            }
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}
