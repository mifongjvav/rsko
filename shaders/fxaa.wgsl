// Compact FXAA pass applied to the linear HDR scene while the cube switcher
// or direct tab-content rotation is visible. Terminal text rendering keeps its
// native crispness when these overlays are not shown.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> screen: Screen;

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

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn tap(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(tex, samp, uv, 0.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = vec2<f32>(
        1.0 / max(screen.size.x, 1.0),
        1.0 / max(screen.size.y, 1.0),
    );
    let uv = in.uv;
    let c_m = tap(uv);
    let l_m = luma(c_m.rgb);
    let c_n = tap(uv + vec2<f32>(0.0, -texel.y));
    let c_s = tap(uv + vec2<f32>(0.0, texel.y));
    let c_w = tap(uv + vec2<f32>(-texel.x, 0.0));
    let c_e = tap(uv + vec2<f32>(texel.x, 0.0));
    let l_n = luma(c_n.rgb);
    let l_s = luma(c_s.rgb);
    let l_w = luma(c_w.rgb);
    let l_e = luma(c_e.rgb);
    let l_min = min(l_m, min(min(l_n, l_s), min(l_w, l_e)));
    let l_max = max(l_m, max(max(l_n, l_s), max(l_w, l_e)));
    if (l_max - l_min < max(0.0312, l_max * 0.125)) {
        return c_m;
    }

    let c_nw = tap(uv + vec2<f32>(-texel.x, -texel.y));
    let c_ne = tap(uv + vec2<f32>(texel.x, -texel.y));
    let c_sw = tap(uv + vec2<f32>(-texel.x, texel.y));
    let c_se = tap(uv + vec2<f32>(texel.x, texel.y));
    let l_nw = luma(c_nw.rgb);
    let l_ne = luma(c_ne.rgb);
    let l_sw = luma(c_sw.rgb);
    let l_se = luma(c_se.rgb);

    let dir = vec2<f32>(
        -((l_nw + l_ne) - (l_sw + l_se)),
        (l_nw + l_sw) - (l_ne + l_se),
    );
    let dir_reduce = max((l_nw + l_ne + l_sw + l_se) * 0.03125, 0.0078125);
    let rcp = 1.0 / (min(abs(dir.x), abs(dir.y)) + dir_reduce);
    let dirn = clamp(dir * rcp, vec2<f32>(-8.0), vec2<f32>(8.0)) * texel;

    let a = 0.5
        * (tap(uv + dirn * (1.0 / 3.0 - 0.5)) + tap(uv + dirn * (2.0 / 3.0 - 0.5)));
    let b = a * 0.5
        + 0.25 * (tap(uv + dirn * -0.5) + tap(uv + dirn * 0.5));
    let l_b = luma(b.rgb);
    if (l_b < l_min || l_b > l_max) {
        return a;
    }
    return b;
}
