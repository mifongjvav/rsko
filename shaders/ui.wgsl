// Rounded rectangles, borders, gradients and soft glows for rsko's GPU UI.
// All colors are linear-light straight-alpha; output is premultiplied.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
    /// Terminal grid clip rectangle in physical pixels: x, y, width, height.
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> screen: Screen;

struct UiInstance {
    @location(0) rect: vec4<f32>,   // x, y, w, h (physical pixels)
    @location(1) color: vec4<f32>,  // straight linear RGBA
    @location(2) color2: vec4<f32>, // gradient target
    @location(3) params: vec4<f32>, // radius, border, mode, feather
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) color2: vec4<f32>,
    @location(4) params: vec4<f32>,
    @location(5) origin: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: UiInstance) -> VsOut {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    let corner = corners[vi];
    let local = corner * inst.rect.zw;
    let px = inst.rect.xy + local;
    let ndc = vec2<f32>(
        px.x / screen.size.x * 2.0 - 1.0,
        1.0 - px.y / screen.size.y * 2.0,
    );
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local = local;
    out.size = inst.rect.zw;
    out.color = inst.color;
    out.color2 = inst.color2;
    out.params = inst.params;
    out.origin = inst.rect.xy;
    return out;
}

fn rounded_box(p: vec2<f32>, half: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p) - (half - vec2<f32>(radius));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

// Fade effects to zero as they approach the terminal grid boundary so the
// hard scissor clip never cuts a glow, ripple or particle into a rectangle.
fn grid_edge_fade(px: vec2<f32>, width: f32) -> f32 {
    if (width <= 0.0) {
        return 1.0;
    }
    let vp = screen.viewport;
    let e = min(
        min(px.x - vp.x, vp.x + vp.z - px.x),
        min(px.y - vp.y, vp.y + vp.w - px.y),
    );
    let t = clamp(e / max(width, 0.001), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn rect_cov(p: vec2<f32>, lo: vec2<f32>, hi: vec2<f32>) -> f32 {
    let c = (lo + hi) * 0.5;
    let h = max((hi - lo) * 0.5, vec2<f32>(0.0));
    let q = abs(p - c) - h;
    let sd = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0);
    return clamp(0.5 - sd, 0.0, 1.0);
}

// Anti-aliased rounded box-drawing corner glyph (mode 8). The instance rect
// is the whole cell; color2 = [sx, sy, radius, thickness]. Straight arms use
// pixel-snapped bands (matching the normal box-drawing lines) and the quarter
// arc is a smooth SDF ring segment.
fn box_corner_cov(in: VsOut) -> f32 {
    let p = in.local;
    let size = in.size;
    let sx = in.color2.x;
    let sy = in.color2.y;
    let r = in.color2.z;
    let t = max(in.color2.w, 0.5);
    let ccx = round(size.x * 0.5);
    let ccy = round(size.y * 0.5);
    let bx = floor(ccx - t * 0.5 + 0.5);
    let by = floor(ccy - t * 0.5 + 0.5);
    let vc = bx + t * 0.5;
    let hc = by + t * 0.5;
    let center = vec2<f32>(vc + sx * r, hc + sy * r);
    let ty = hc + sy * r;
    let tx = vc + sx * r;

    var vlo = vec2<f32>(bx, 0.0);
    var vhi = vec2<f32>(bx + t, size.y);
    if (sy > 0.0) {
        vlo.y = clamp(ty, 0.0, size.y);
    } else {
        vhi.y = clamp(ty, 0.0, size.y);
    }
    var hlo = vec2<f32>(0.0, by);
    var hhi = vec2<f32>(size.x, by + t);
    if (sx > 0.0) {
        hlo.x = clamp(tx, 0.0, size.x);
    } else {
        hhi.x = clamp(tx, 0.0, size.x);
    }
    let cov_v = rect_cov(p, vlo, vhi);
    let cov_h = rect_cov(p, hlo, hhi);

    let q = p - center;
    let ring = abs(length(q) - r) - t * 0.5;
    let quad = step(0.0, -sx * q.x) * step(0.0, -sy * q.y);
    let cov_a = clamp(0.5 - ring, 0.0, 1.0) * quad;
    return max(max(cov_v, cov_h), cov_a);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let radius = clamp(in.params.x, 0.0, min(in.size.x, in.size.y) * 0.5);
    let border = in.params.y;
    let mode = in.params.z;
    let feather = in.params.w;

    if (mode > 8.5) {
        // Smooth sine-wave underline (mode 9): params = [thickness, amplitude,
        // mode, period]. Phase uses window-x so adjacent cell quads connect.
        let thickness = max(in.params.x, 0.5);
        let amp = max(in.params.y, 0.0);
        let period = max(in.params.w, 1.0);
        let freq = 6.28318530718 / period;
        let phase = (in.origin.x + in.local.x) * freq;
        let center_y = in.size.y * 0.5 + amp * sin(phase);
        let dy = in.local.y - center_y;
        let slope = amp * freq * cos(phase);
        let dist = abs(dy) / sqrt(1.0 + slope * slope);
        let cov = clamp(thickness * 0.5 + 0.5 - dist, 0.0, 1.0);
        let a = in.color.a * cov;
        if (a <= 0.0001) {
            discard;
        }
        return vec4<f32>(in.color.rgb * a, a);
    }

    if (mode > 7.5) {
        let cc = in.color;
        let a = cc.a * box_corner_cov(in);
        if (a <= 0.0001) {
            discard;
        }
        return vec4<f32>(cc.rgb * a, a);
    }

    let p = in.local - in.size * 0.5;
    let d = rounded_box(p, in.size * 0.5, radius);

    // Cover: signed distance -> anti-aliased coverage. Coordinates are in
    // physical pixels, so a 1px transition is crisp at any scale factor.
    let fill = clamp(0.5 - d, 0.0, 1.0);
    var cov: f32;
    if (mode > 6.5) {
        // VFX rounded outline, faded near the grid edge (border in params.y).
        let inner = clamp(0.5 - (d + border), 0.0, 1.0);
        cov = max(fill - inner, 0.0);
    } else if (mode > 5.5) {
        // VFX filled rounded shape, faded near the grid edge.
        cov = fill;
    } else if (border > 0.0) {
        let inner = clamp(0.5 - (d + border), 0.0, 1.0);
        cov = max(fill - inner, 0.0);
    } else if (mode > 4.5) {
        // Outer glow / drop shadow. The instance quad is expanded by `feather`
        // on every side around the core rounded rectangle, so the whole
        // smooth falloff is rasterized instead of being clipped at the core
        // edge. Coverage is 1 inside the core and fades to 0 at the quad edge.
        let core_half = max(in.size * 0.5 - vec2<f32>(feather), vec2<f32>(0.0));
        let core_radius = clamp(radius, 0.0, min(core_half.x, core_half.y));
        let dc = rounded_box(p, core_half, core_radius);
        let t = clamp(dc / max(feather, 0.001), 0.0, 1.0);
        let s = 1.0 - t;
        // Quintic smootherstep gives a softer, more Gaussian-looking blur.
        cov = s * s * s * (s * (s * 6.0 - 15.0) + 10.0);
    } else if (mode > 3.5) {
        let t = clamp(d / max(feather, 0.001), 0.0, 1.0);
        let s = 1.0 - t;
        cov = s * s * (3.0 - 2.0 * s);
    } else {
        cov = fill;
    }

    if (mode > 4.5) {
        // Glows/shadows fade a little wider than their blur radius; VFX
        // shapes pass their own edge-fade width in params.w.
        let fade_w = select(in.params.w * 1.2, in.params.w, mode > 5.5);
        cov *= grid_edge_fade(in.origin + in.local, fade_w);
    }

    var col = in.color;
    if (mode > 0.5 && mode < 1.5) {
        let t = clamp(in.local.y / max(in.size.y, 1.0), 0.0, 1.0);
        col = mix(in.color, in.color2, t);
    } else if (mode > 1.5 && mode < 2.5) {
        let t = clamp(in.local.x / max(in.size.x, 1.0), 0.0, 1.0);
        col = mix(in.color, in.color2, t);
    }

    let a = col.a * cov;
    if (a <= 0.0001) {
        discard;
    }
    return vec4<f32>(col.rgb * a, a);
}
