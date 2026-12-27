// Textured, neutral-lit 3D cube face for the tab switcher, with soft
// ambient occlusion (screen-space crevice/corner darkening) instead of
// coloured rim lights.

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
    // x = selected, y = alpha, z = header height (UV), w = chrome strength
    @location(3) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) params: vec4<f32>,
};

@vertex
fn vs_main(v: CubeVertex) -> VsOut {
    var out: VsOut;
    out.pos = vec4<f32>(v.clip.xy, 0.0, v.clip.w);
    out.uv = v.uv;
    out.tint = v.tint;
    out.params = v.params;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Preview textures hold linear straight-alpha colour (sRGB texture view).
    let sample = textureSample(face_tex, face_sampler, in.uv);
    var rgb = sample.rgb * in.tint.rgb;

    let aspect = screen.size.x / max(screen.size.y, 1.0);
    let aa = 1.4 / max(screen.size.y * 0.45, 1.0);

    let chrome = clamp(in.params.w, 0.0, 1.0);
    if (chrome > 0.0) {
        // Distance to the four face edges, measured in face-height units.
        let edge_x = min(in.uv.x, 1.0 - in.uv.x) * aspect;
        let edge_y = min(in.uv.y, 1.0 - in.uv.y);
        let edge = min(edge_x, edge_y);

        // Global-illumination ambient occlusion: soft contact darkening near
        // the edges and corners where neighbouring cube faces/gaps block sky
        // light. Kept neutral (no coloured glow).
        let ao_edge = smoothstep(0.0, 0.085, edge);
        let ao_corner = smoothstep(0.0, 0.17, edge_x) * smoothstep(0.0, 0.17, edge_y);
        let ao = mix(0.76, 1.0, ao_edge) * mix(0.80, 1.0, ao_corner);
        // Gentle vertical ambient gradient: slightly darker toward the
        // bottom edge (ground occlusion / bounce balance).
        let ao_vertical = mix(1.0, 0.90, smoothstep(0.35, 1.0, in.uv.y));
        rgb *= mix(1.0, ao * ao_vertical, chrome);

        // Neutral dark title strip with a subtle light seam.
        let header_h = in.params.z;
        if (header_h > 0.0) {
            let in_header = 1.0 - smoothstep(header_h * 0.84, header_h, in.uv.y);
            let header_col = vec3<f32>(0.020, 0.021, 0.024);
            rgb = mix(rgb, header_col, in_header * 0.94);
            let line_y = abs(in.uv.y - header_h);
            let line = (1.0 - smoothstep(0.0, aa * 2.2, line_y)) * 0.22;
            rgb += vec3<f32>(0.82, 0.80, 0.76) * line;
        }

        // Neutral rim; the selected face gets a slightly brighter white edge
        // plus a faint inner wall-light lift. No blue/accent light.
        let border = 1.0 - smoothstep(aa, aa * 2.8, edge);
        let sel = clamp(in.params.x, 0.0, 1.0);
        let border_col = mix(vec3<f32>(0.42), vec3<f32>(0.95), sel);
        let border_alpha = mix(0.16, 0.58, sel);
        rgb = mix(rgb, border_col, border * border_alpha * chrome);
        if (sel > 0.01) {
            let lift = (1.0 - smoothstep(0.0, aa * 16.0, edge)) * 0.055 * sel;
            rgb += vec3<f32>(1.0, 0.97, 0.92) * lift;
        }
    }

    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.5));
    let alpha = clamp(in.params.y * sample.a, 0.0, 1.0);
    return vec4<f32>(rgb * alpha, alpha);
}
