// Textured quad for the presenter (canvas + software cursor). Compiled at build time by build.rs
// (fxc, shader model 4.0: runs on feature level 10_0 and WARP). No vertex buffer: the quad is a
// 4-vertex triangle strip generated from SV_VertexID.
//
// dest: quad corners in NDC (left, top, right, bottom). uv: texture window (u0, v0, u1, v1).
cbuffer Params : register(b0)
{
    float4 dest;
    float4 uv;
};

Texture2D tex : register(t0);
SamplerState smp : register(s0);

struct VsOut
{
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

VsOut vs_main(uint id : SV_VertexID)
{
    float2 c = float2(id & 1, id >> 1); // (0,0) (1,0) (0,1) (1,1)
    VsOut o;
    o.pos = float4(lerp(dest.x, dest.z, c.x), lerp(dest.y, dest.w, c.y), 0.0, 1.0);
    o.uv = float2(lerp(uv.x, uv.z, c.x), lerp(uv.y, uv.w, c.y));
    return o;
}

float4 ps_main(VsOut i) : SV_Target
{
    return tex.Sample(smp, i.uv);
}
