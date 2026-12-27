// Textured, lit 3D cube face for the tab switcher (live tab previews).

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;
@group(1) @binding(0) var face_tex: texture_2d<f32>;
@group(1) @binding(1) var face_sampler: sampler;

struct CubeVertex {
    // Homogeneous clip-space position (xy multiplied by w). Letting the
    // rasterizer divide by w gives perspective-correct texture interpolation.
    @location(0) clip: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) accent: vec4<f32>,
    // x = selected, y = alpha, z = header height (UV)
    @location(4) params: vec4<f32>,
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
    out.pos = vec4<f32>(v.clip.xy, 0.0, v.clip.w);
    out.uv = v.uv;
    out.tint = v.tint;
    out.accent = v.accent;
    out.params = v.params;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Preview textures hold linear straight-alpha colour.
    let sample = textureSample(face_tex, face_sampler, in.uv);
    var rgb = sample.rgb * in.tint.rgb;

    // Border width is measured in face-height pixels so it looks uniform on
    // wide and tall windows. Face aspect matches the window aspect.
    let aspect = screen.size.x / max(screen.size.y, 1.0);
    let aa = 1.4 / max(screen.size.y * 0.45, 1.0);

    // Title strip over the top of the live terminal preview.
    let header_h = in.params.z;
    if (header_h > 0.0) {
        let in_header = 1.0 - smoothstep(header_h * 0.84, header_h, in.uv.y);
        let header_col = in.accent.rgb * 0.30 + vec3<f32>(0.015, 0.018, 0.026);
        rgb = mix(rgb, header_col, in_header * 0.93);
        // Thin highlight line below the header.
        let line_y = abs(in.uv.y - header_h);
        let line = (1.0 - smoothstep(0.0, aa * 2.2, line_y)) * 0.42;
        rgb += in.accent.rgb * line;
    }

    // Rim/border outline; selected faces get a bright accent frame and inner
    // glow. Double-sided faces are drawn for back faces too (dimmed by tint).
    let edge = min(
        min(in.uv.x, 1.0 - in.uv.x) * aspect,
        min(in.uv.y, 1.0 - in.uv.y),
    );
    let border = 1.0 - smoothstep(aa, aa * 3.0, edge);
    let sel = clamp(in.params.x, 0.0, 1.0);
    let border_alpha = mix(0.24, 0.95, sel);
    rgb = mix(rgb, in.accent.rgb, border * border_alpha);
    if (sel > 0.01) {
        let glow = (1.0 - smoothstep(0.0, aa * 20.0, edge)) * 0.17 * sel;
        rgb += in.accent.rgb * glow;
    } else {
        // Subtle top-edge highlight for unselected faces.
        let rim = (1.0 - smoothstep(0.0, aa * 2.5, min(in.uv.y, 1.0 - in.uv.y)))
            * (1.0 - in.uv.y) * 0.10;
        rgb += vec3<f32>(1.0, 1.0, 1.0) * rim;
    }

    let alpha = clamp(in.params.y, 0.0, 1.0);
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.5));
    return vec4<f32>(rgb * alpha, alpha);
}
