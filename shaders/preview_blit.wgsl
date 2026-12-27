// Copy the linear HDR scene into a downscaled sRGB preview texture for cube
// faces / tab rotation. The sRGB render target handles the encoding; sampling
// the preview later linearizes it again automatically.

@group(0) @binding(0) var scene_tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(scene_tex, samp, in.uv);
    let a = max(c.a, 0.00001);
    // Straight colour + original scene alpha so window opacity survives the
    // cube / tab-rotation compositing path.
    return vec4<f32>(c.rgb / a, clamp(c.a, 0.0, 1.0));
}
