// Textured glyph quads sampled from the FreeType glyph atlas.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> screen: Screen;
@group(1) @binding(0) var atlas_tex: texture_2d<f32>;
@group(1) @binding(1) var atlas_samp: sampler;

struct GlyphInstance {
    @location(0) rect: vec4<f32>,  // x, y, w, h in physical pixels
    @location(1) uv: vec4<f32>,    // u0, v0, u1, v1
    @location(2) color: vec4<f32>, // straight linear RGBA
    @location(3) flags: vec4<f32>, // x > 0.5 => color glyph (emoji)
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) flags: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: GlyphInstance) -> VsOut {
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
    out.color = inst.color;
    out.flags = inst.flags;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = textureSample(atlas_tex, atlas_samp, in.uv);
    var rgb: vec3<f32>;
    var a: f32;
    if (in.flags.x > 0.5 && in.flags.y < 0.5) {
        // Color glyphs (emoji): atlas is sRGB, so t.rgb is already linear.
        rgb = t.rgb;
        a = t.a;
    } else {
        // Outline glyphs, and all shadow silhouettes (including emoji):
        // tint by the instance color and use the atlas alpha as coverage.
        rgb = in.color.rgb;
        a = t.a * in.color.a;
    }
    if (a <= 0.001) {
        discard;
    }
    return vec4<f32>(rgb * a, a);
}
