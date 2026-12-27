// Neovide-style cursor: an arbitrarily stretched/skewed convex quad defined by
// four independently animated corners. Edges are antialiased analytically.

struct Screen {
    size: vec2<f32>,
    _pad: vec2<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(0) var<uniform> screen: Screen;

struct CursorInstance {
    @location(0) p0: vec2<f32>, // top-left
    @location(1) p1: vec2<f32>, // top-right
    @location(2) p2: vec2<f32>, // bottom-right
    @location(3) p3: vec2<f32>, // bottom-left
    @location(4) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) p0: vec2<f32>,
    @location(1) @interpolate(flat) p1: vec2<f32>,
    @location(2) @interpolate(flat) p2: vec2<f32>,
    @location(3) @interpolate(flat) p3: vec2<f32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: CursorInstance) -> VsOut {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
    );
    let c = corners[vi];
    let min_x = min(min(inst.p0.x, inst.p1.x), min(inst.p2.x, inst.p3.x)) - 2.0;
    let max_x = max(max(inst.p0.x, inst.p1.x), max(inst.p2.x, inst.p3.x)) + 2.0;
    let min_y = min(min(inst.p0.y, inst.p1.y), min(inst.p2.y, inst.p3.y)) - 2.0;
    let max_y = max(max(inst.p0.y, inst.p1.y), max(inst.p2.y, inst.p3.y)) + 2.0;
    let px = vec2<f32>(mix(min_x, max_x, c.x), mix(min_y, max_y, c.y));
    let ndc = vec2<f32>(
        px.x / screen.size.x * 2.0 - 1.0,
        1.0 - px.y / screen.size.y * 2.0,
    );
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.p0 = inst.p0;
    out.p1 = inst.p1;
    out.p2 = inst.p2;
    out.p3 = inst.p3;
    out.color = inst.color;
    return out;
}

fn edge_dist(a: vec2<f32>, b: vec2<f32>, p: vec2<f32>) -> f32 {
    let e = b - a;
    let len = max(length(e), 0.0001);
    // Positive on the interior side for corners ordered TL, TR, BR, BL in
    // screen coordinates (y down).
    return (e.x * (p.y - a.y) - e.y * (p.x - a.x)) / len;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = in.pos.xy;
    let d0 = edge_dist(in.p0, in.p1, p);
    let d1 = edge_dist(in.p1, in.p2, p);
    let d2 = edge_dist(in.p2, in.p3, p);
    let d3 = edge_dist(in.p3, in.p0, p);
    let inside = min(min(d0, d1), min(d2, d3));
    let cov = clamp(0.5 + inside, 0.0, 1.0);
    let a = in.color.a * cov;
    if (a <= 0.001) {
        discard;
    }
    return vec4<f32>(in.color.rgb * a, a);
}
