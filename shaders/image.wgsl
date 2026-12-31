// Inline terminal images, configurable terminal background and the scaled
// foreground composite. Textures are Rgba8UnormSrgb for images/videos/shaders
// and Rgba16Float for the foreground; sampling returns linear values either
// way, and the fragment writes premultiplied linear color.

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
    @location(2) params: vec4<f32>, // x = alpha, y = tile, z = dim, w = blur (source pixels)
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) params: vec4<f32>,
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
    out.params = inst.params;
    return out;
}

fn sample_image(uv: vec2<f32>, tile: bool) -> vec4<f32> {
    var q = uv;
    if (tile) {
        q = q - floor(q);
    }
    return textureSampleLevel(image_tex, image_samp, q, 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tile = in.params.y > 0.5;
    let dim = clamp(in.params.z, 0.0, 1.0);
    let blur = max(in.params.w, 0.0);
    var t = vec4<f32>(0.0);
    if (blur > 0.01) {
        let texel = blur / vec2<f32>(textureDimensions(image_tex));
        let dx = vec2<f32>(texel.x, 0.0);
        let dy = vec2<f32>(0.0, texel.y);
        let dg = vec2<f32>(texel.x, texel.y);
        var sum = sample_image(in.uv, tile) * 0.25;
        sum += sample_image(in.uv + dx, tile) * 0.125;
        sum += sample_image(in.uv - dx, tile) * 0.125;
        sum += sample_image(in.uv + dy, tile) * 0.125;
        sum += sample_image(in.uv - dy, tile) * 0.125;
        sum += sample_image(in.uv + dg, tile) * 0.0625;
        sum += sample_image(in.uv - dg, tile) * 0.0625;
        sum += sample_image(in.uv + vec2<f32>(texel.x, -texel.y), tile) * 0.0625;
        sum += sample_image(in.uv + vec2<f32>(-texel.x, texel.y), tile) * 0.0625;
        t = sum;
    } else {
        t = sample_image(in.uv, tile);
    }
    let rgb = t.rgb * (1.0 - dim);
    let a = t.a * in.alpha;
    if (a <= 0.001) {
        discard;
    }
    return vec4<f32>(rgb * a, a);
}
