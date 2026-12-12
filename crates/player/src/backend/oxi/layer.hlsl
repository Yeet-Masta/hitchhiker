// Turns one NV12 or P010 frame into the BGRA back buffer of the video layer
// (layer.rs), where the swap chain cannot be NV12. Same picture size in and
// out: the compositor does the scaling.

cbuffer Conversion : register(b0) {
    // rgb[i] = dot(row[i].xyz, yuv) + row[i].w, for samples on the 8-bit
    // scale (see worker.rs::color_matrix).
    float4 row_r;
    float4 row_g;
    float4 row_b;
    // x: what brings a sample to that scale (1 for NV12; P010 samples are
    // 16 bits with the 10-bit code in the high bits).
    float4 scale;
};

Texture2D<float> luma : register(t0);
Texture2D<float2> chroma : register(t1);
SamplerState linear_clamp : register(s0);

struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

// One triangle that covers the target.
Vertex vs_main(uint id : SV_VertexID) {
    Vertex v;
    v.uv = float2((id << 1) & 2, id & 2);
    v.position = float4(v.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return v;
}

float4 ps_main(Vertex v) : SV_Target {
    float3 yuv = float3(luma.Sample(linear_clamp, v.uv), chroma.Sample(linear_clamp, v.uv)) * scale.x;
    float3 rgb = float3(
        dot(row_r.xyz, yuv) + row_r.w,
        dot(row_g.xyz, yuv) + row_g.w,
        dot(row_b.xyz, yuv) + row_b.w);
    return float4(saturate(rgb), 1.0);
}
