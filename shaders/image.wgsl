// Inline terminal images (kitty graphics / iTerm2 / sixel): textured quads
// drawn into the linear scene target. Textures are Rgba8UnormSrgb so sampling
// decodes sRGB to linear automatically.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> screen: Screen;
@group(1) @binding(0) var image_tex: texture_2d<f32>;
@group(1) @binding(1) var image_samp: sampler;

struct ImageInstance {
    @location(0) rect: vec4<f32>,   // x, y, w, h in physical pixels
    @location(1) uv: vec4<f32>,     // u0, v0, u1, v1
    @location(2) params: vec4<f32>, // x = alpha
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: ImageInstance) -> VsOut {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    let corner = corners[vi];
    let px = inst.rect.xy + corner * inst.rect.zw;
    let ndc = vec2<f32>(
        px.x / screen.size.x * 2.0 - 1.0,
        1.0 - px.y / screen.size.y * 2.0,
    );
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = mix(inst.uv.xy, inst.uv.zw, corner);
    out.alpha = inst.params.x;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(image_tex, image_samp, in.uv);
    let a = t.a * in.alpha;
    if (a <= 0.001) {
        discard;
    }
    return vec4<f32>(t.rgb * a, a);
}
