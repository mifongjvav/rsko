// Textured, lit 3D cube face for the tab switcher (live tab previews).

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
    viewport: vec4<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;
@group(1) @binding(0) var face_tex: texture_2d<f32>;
@group(1) @binding(1) var face_sampler: sampler;

struct CubeVertex {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) accent: vec4<f32>,
    @location(4) params: vec4<f32>, // x = selected, y = alpha, z = header height
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) accent: vec4<f32>,
    @location(3) params: vec4<f32>,
};

@vertex
fn vs_main(v: CubeVertex) -> VsOut {
    var out: VsOut;
    let ndc = vec2<f32>(
        v.pos.x / screen.size.x * 2.0 - 1.0,
        1.0 - v.pos.y / screen.size.y * 2.0,
    );
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = v.uv;
    out.tint = v.tint;
    out.accent = v.accent;
    out.params = v.params;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let sample = textureSample(face_tex, face_sampler, in.uv);
    var rgb = sample.rgb * in.tint.rgb;

    // Title strip over the top of the live terminal preview.
    let header_h = in.params.z;
    if (header_h > 0.0) {
        let in_header = 1.0 - smoothstep(header_h * 0.80, header_h, in.uv.y);
        let header_col = in.accent.rgb * 0.36 + vec3<f32>(0.012, 0.014, 0.02);
        rgb = mix(rgb, header_col, in_header * 0.94);
        // Thin highlight line below the header.
        let line_y = abs(in.uv.y - header_h);
        let line = (1.0 - smoothstep(0.0, 0.008, line_y)) * 0.35;
        rgb += in.accent.rgb * line;
    }

    // Rim/border outline; selected faces get a bright accent frame and inner glow.
    let edge = min(min(in.uv.x, 1.0 - in.uv.x), min(in.uv.y, 1.0 - in.uv.y));
    let border = 1.0 - smoothstep(0.006, 0.016, edge);
    let sel = clamp(in.params.x, 0.0, 1.0);
    let border_alpha = mix(0.28, 0.95, sel);
    rgb = mix(rgb, in.accent.rgb, border * border_alpha);
    if (sel > 0.01) {
        let glow = (1.0 - smoothstep(0.0, 0.085, edge)) * 0.20 * sel;
        rgb += in.accent.rgb * glow;
    }

    let alpha = clamp(in.params.y, 0.0, 1.0);
    return vec4<f32>(rgb * alpha, alpha);
}
