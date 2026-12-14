// mpv supplies display-referred BGR0. Texture sampling swizzles BGRA into RGB.
// Never sample the padding byte as alpha. GPUI's Apple surface shader uses
// the full-range BT.601 inverse matrix, even for HD sources.
@group(0) @binding(0) var frame: texture_2d<f32>;
@group(0) @binding(1) var bilinear: sampler;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn fullscreen(@builtin(vertex_index) i: u32) -> Vertex {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Vertex(vec4f(uv * vec2f(2, -2) + vec2f(-1, 1), 0, 1), uv);
}

fn sample_rgb(v: Vertex) -> vec3f {
    return textureSampleLevel(frame, bilinear, v.uv, 0).rgb;
}

fn luminance(rgb: vec3f) -> f32 {
    return dot(rgb, vec3f(0.299, 0.587, 0.114));
}

@fragment
fn video(v: Vertex) -> @location(0) vec4f {
    return vec4f(sample_rgb(v), 1);
}

@fragment
fn luma(v: Vertex) -> @location(0) f32 {
    return luminance(sample_rgb(v));
}

@fragment
fn chroma(v: Vertex) -> @location(0) vec2f {
    // At half resolution a linear sample falls between four source texels.
    let rgb = sample_rgb(v);
    let y = luminance(rgb);
    return vec2f((rgb.b - y) / 1.772, (rgb.r - y) / 1.402) + vec2f(0.5);
}
