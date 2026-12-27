// Final composite: linear premultiplied HDR scene -> display-referred surface.
// Encoding to sRGB is done manually when the surface format is not sRGB, which
// lets us keep all terminal blending in linear light (like Kitty/Neovide).

struct BlitParams {
    size: vec2<f32>,
    encode_srgb: f32,
    premultiplied: f32,
}

@group(0) @binding(0) var scene_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: BlitParams;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[vi];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let max_coord = vec2<i32>(params.size) - vec2<i32>(1);
    let coord = clamp(vec2<i32>(in.uv * params.size), vec2<i32>(0), max_coord);
    let c = textureLoad(scene_tex, coord, 0);
    let a = clamp(c.a, 0.0, 1.0);
    var straight = c.rgb / max(a, 0.00001);
    if (params.encode_srgb > 0.5) {
        straight = linear_to_srgb(straight);
    }
    if (params.premultiplied > 0.5) {
        return vec4<f32>(straight * a, a);
    }
    return vec4<f32>(straight, 1.0);
}
