// Draws one YUV 4:2:0 frame, letterboxed inside the widget's bounds.
// iced sets the viewport to those bounds, so clip space spans the widget.

struct Uniforms {
    // xy: size of the picture as a fraction of the bounds.
    // z: 1.0 when the render target expects linear colour.
    // w: 1.0 when tex_u holds U and V interleaved (NV12) and tex_v is unused;
    // 2.0 for P010 seen as bytes: tex_y's r and g are the low and high
    // bytes of luma, tex_u's rg and ba those of U and V.
    scale: vec4<f32>,
    // rgb[i] = dot(rows[i].xyz, yuv) + rows[i].w
    row_r: vec4<f32>,
    row_g: vec4<f32>,
    row_b: vec4<f32>,
}

@group(0) @binding(0) var tex_y: texture_2d<f32>;
@group(0) @binding(1) var tex_u: texture_2d<f32>;
@group(0) @binding(2) var tex_v: texture_2d<f32>;
@group(0) @binding(3) var tex_sampler: sampler;
@group(0) @binding(4) var<uniform> uniforms: Uniforms;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let corner = corners[index];
    var out: VertexOutput;
    out.uv = corner;
    out.position = vec4<f32>(
        (corner.x * 2.0 - 1.0) * uniforms.scale.x,
        (1.0 - corner.y * 2.0) * uniforms.scale.y,
        0.0,
        1.0,
    );
    return out;
}

// Clears the picture's place to transparent (drawn without blending), so a
// video layer beneath the window shows through. See layer.rs.
@fragment
fn fs_hole(in: VertexOutput) -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let luma = textureSample(tex_y, tex_sampler, in.uv);
    let chroma = textureSample(tex_u, tex_sampler, in.uv);
    let planar_v = textureSample(tex_v, tex_sampler, in.uv).r;
    var yuv = vec3<f32>(
        luma.r,
        chroma.r,
        select(planar_v, chroma.g, uniforms.scale.w > 0.5),
    );
    if uniforms.scale.w > 1.5 {
        // A 10-bit code c sits in a 16-bit sample as c * 64; (lo + 256 hi)
        // / 256 with bytes read as 0..1 gives c / 1020, the scale 8-bit
        // samples have (c / 4 / 255), so the matrix serves both.
        yuv = vec3<f32>(
            luma.r + 256.0 * luma.g,
            chroma.r + 256.0 * chroma.g,
            chroma.b + 256.0 * chroma.a,
        ) / 256.0;
    }
    var rgb = vec3<f32>(
        dot(uniforms.row_r.xyz, yuv) + uniforms.row_r.w,
        dot(uniforms.row_g.xyz, yuv) + uniforms.row_g.w,
        dot(uniforms.row_b.xyz, yuv) + uniforms.row_b.w,
    );
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if uniforms.scale.z > 0.5 {
        rgb = to_linear(rgb);
    }
    return vec4<f32>(rgb, 1.0);
}
