//! Precompiled quad shaders (built by `build.rs` with fxc) and the fixed pipeline state around
//! them: constant buffer, point/linear samplers, rasterizer (no cull, scissor) and the
//! premultiplied-alpha blend state used by the software cursor.

use windows::Win32::Foundation::FALSE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE,
    D3D11_BLEND_OP_ADD, D3D11_BUFFER_DESC, D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER,
    D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, ID3D11BlendState, ID3D11Buffer, ID3D11Device,
    ID3D11PixelShader, ID3D11RasterizerState, ID3D11SamplerState, ID3D11VertexShader,
};

use super::PresenterError;
use super::scaling::Sampling;

static VS_BYTECODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quad_vs.cso"));
static PS_BYTECODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/quad_ps.cso"));

/// Mirrors `cbuffer Params` in `quad.hlsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct QuadParams {
    pub dest_ndc: [f32; 4],
    pub uv: [f32; 4],
}

#[derive(Debug)]
pub(crate) struct Pipeline {
    pub vs: ID3D11VertexShader,
    pub ps: ID3D11PixelShader,
    pub params: ID3D11Buffer,
    pub point: ID3D11SamplerState,
    pub linear: ID3D11SamplerState,
    pub raster: ID3D11RasterizerState,
    pub blend_premultiplied: ID3D11BlendState,
}

impl Pipeline {
    pub fn new(device: &ID3D11Device) -> Result<Self, PresenterError> {
        let sampler = |filter| -> Result<ID3D11SamplerState, PresenterError> {
            let desc = D3D11_SAMPLER_DESC {
                Filter: filter,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut out = None;
            // SAFETY: valid descriptor and out-pointer.
            unsafe { device.CreateSamplerState(&desc, Some(&mut out))? };
            out.ok_or(PresenterError::NoDevice)
        };
        // SAFETY: bytecode is valid fxc output embedded at build time; out-pointers are locals.
        unsafe {
            let mut vs = None;
            device.CreateVertexShader(VS_BYTECODE, None, Some(&mut vs))?;
            let mut ps = None;
            device.CreatePixelShader(PS_BYTECODE, None, Some(&mut ps))?;
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<QuadParams>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut params = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut params))?;
            let raster_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ScissorEnable: true.into(),
                ..Default::default()
            };
            let mut raster = None;
            device.CreateRasterizerState(&raster_desc, Some(&mut raster))?;
            let mut blend_desc = D3D11_BLEND_DESC::default();
            blend_desc.RenderTarget[0].BlendEnable = true.into();
            blend_desc.RenderTarget[0].SrcBlend = D3D11_BLEND_ONE;
            blend_desc.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
            blend_desc.RenderTarget[0].BlendOp = D3D11_BLEND_OP_ADD;
            blend_desc.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
            blend_desc.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
            blend_desc.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
            blend_desc.RenderTarget[0].RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
            blend_desc.AlphaToCoverageEnable = FALSE;
            let mut blend = None;
            device.CreateBlendState(&blend_desc, Some(&mut blend))?;
            Ok(Self {
                vs: vs.ok_or(PresenterError::NoDevice)?,
                ps: ps.ok_or(PresenterError::NoDevice)?,
                params: params.ok_or(PresenterError::NoDevice)?,
                point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT)?,
                linear: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR)?,
                raster: raster.ok_or(PresenterError::NoDevice)?,
                blend_premultiplied: blend.ok_or(PresenterError::NoDevice)?,
            })
        }
    }

    pub fn sampler(&self, s: Sampling) -> &ID3D11SamplerState {
        match s {
            Sampling::Point => &self.point,
            Sampling::Linear => &self.linear,
        }
    }
}
