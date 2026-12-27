// Separable Gaussian blur for the cube switcher background (linear scene target).

struct Params {
    step: vec2<f32>,
    dim: f32,
    _pad: f32,
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> params: Params;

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

// Weighted 13-tap Gaussian (sigma ~= 2.2 taps).
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let w0 = 0.1780;
    let w1 = 0.1605;
    let w2 = 0.1167;
    let w3 = 0.0758;
    let w4 = 0.0379;
    let w5 = 0.0149;
    let w6 = 0.0052;
    var acc = textureSample(tex, samp, in.uv) * w0;
    var i = 1.0;
    // Unrolled taps for deterministic shader compilation.
    acc += (textureSample(tex, samp, in.uv + params.step) + textureSample(tex, samp, in.uv - params.step)) * w1;
    acc += (textureSample(tex, samp, in.uv + params.step * 2.0) + textureSample(tex, samp, in.uv - params.step * 2.0)) * w2;
    acc += (textureSample(tex, samp, in.uv + params.step * 3.0) + textureSample(tex, samp, in.uv - params.step * 3.0)) * w3;
    acc += (textureSample(tex, samp, in.uv + params.step * 4.0) + textureSample(tex, samp, in.uv - params.step * 4.0)) * w4;
    acc += (textureSample(tex, samp, in.uv + params.step * 5.0) + textureSample(tex, samp, in.uv - params.step * 5.0)) * w5;
    acc += (textureSample(tex, samp, in.uv + params.step * 6.0) + textureSample(tex, samp, in.uv - params.step * 6.0)) * w6;
    let dim = clamp(params.dim, 0.0, 1.0);
    let rgb = acc.rgb * dim;
    let a = acc.a * dim + (1.0 - dim);
    return vec4<f32>(rgb, a);
}
