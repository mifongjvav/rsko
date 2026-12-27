// Temporal anti-aliasing resolve for the cube switcher. The cube projection is
// jittered per frame with a Halton sequence while the camera is settled; this
// pass blends the current linear HDR scene with the previous accumulated
// history. History is clamped to the local 3x3 neighborhood to reject ghosts
// when preview textures / UI update.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

struct TaaParams {
    // Weight of the new sample. 1.0 initializes history; 1.0/valid flag below
    // indicates whether a previous history frame exists.
    blend: f32,
    valid: f32,
    _pad0: f32,
    _pad1: f32,
};

@group(0) @binding(0) var cur_tex: texture_2d<f32>;
@group(0) @binding(1) var hist_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var<uniform> screen: Screen;
@group(0) @binding(4) var<uniform> params: TaaParams;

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
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(2.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    var out: VsOut;
    out.pos = vec4<f32>(positions[vi], 0.0, 1.0);
    out.uv = uvs[vi];
    return out;
}

fn tap(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(cur_tex, samp, uv, 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let cur = tap(in.uv);
    if (params.valid < 0.5) {
        return cur;
    }
    let texel = vec2<f32>(
        1.0 / max(screen.size.x, 1.0),
        1.0 / max(screen.size.y, 1.0),
    );
    let c0 = cur;
    let c1 = tap(in.uv + vec2<f32>(-texel.x, -texel.y));
    let c2 = tap(in.uv + vec2<f32>(0.0, -texel.y));
    let c3 = tap(in.uv + vec2<f32>(texel.x, -texel.y));
    let c4 = tap(in.uv + vec2<f32>(-texel.x, 0.0));
    let c5 = tap(in.uv + vec2<f32>(texel.x, 0.0));
    let c6 = tap(in.uv + vec2<f32>(-texel.x, texel.y));
    let c7 = tap(in.uv + vec2<f32>(0.0, texel.y));
    let c8 = tap(in.uv + vec2<f32>(texel.x, texel.y));

    let cmin = min(c0, min(min(min(c1, c2), min(c3, c4)), min(min(c5, c6), min(c7, c8))));
    let cmax = max(c0, max(max(max(c1, c2), max(c3, c4)), max(max(c5, c6), max(c7, c8))));

    let hist_raw = textureSampleLevel(hist_tex, samp, in.uv, 0.0);
    let hist = clamp(hist_raw, cmin, cmax);
    let blend = clamp(params.blend, 0.0, 1.0);
    return mix(hist, cur, blend);
}
