//! Frame construction: terminal cells, glyph shaping, decorations, cursor
//! animation, scrollbar, find bar, context menu and IME preedit.
//!
//! SPDX-License-Identifier: MPL-2.0

use web_time::Instant;

use winit::dpi::{PhysicalPosition, PhysicalSize};

use super::cursor::CursorAnim;
use super::*;
use crate::config::{BackgroundFit, CursorBlinkStyle, OverviewStyle};
use crate::font::FontSelection;
use crate::renderer::{
    lin_rgba, premul, BackgroundDraw, CursorInstance, Frame, GlyphInstance, ImageDraw, ShaderDraw,
    UiInstance,
};
use crate::term::cell::*;
use crate::theme::{mix_linear, COLOR_DEFAULT_BG, COLOR_DEFAULT_FG};

struct PendingRun {
    text: String,
    cells: usize,
    start_col: usize,
    sel: FontSelection,
    color: [f32; 4],
    /// Shadow colour for this run, if text shadows are enabled.
    shadow: Option<[f32; 4]>,
    /// Baseline including superscript/subscript shift.
    baseline_y: f32,
}

/// Pick the shadow colour for a cell: dark for normal text, the glyph's own
/// colour when bold.
fn text_shadow_color(bold: bool, fg_lin: [f32; 4], fade_a: f32, enabled: bool) -> Option<[f32; 4]> {
    if !enabled {
        return None;
    }
    if bold {
        let mut c = fg_lin;
        // Keep the glyph hue but darken the colour so the bold shadow stays
        // a shadow instead of a bright coloured halo.
        const BOLD_SHADOW_BRIGHTNESS: f32 = 0.4;
        c[0] *= BOLD_SHADOW_BRIGHTNESS;
        c[1] *= BOLD_SHADOW_BRIGHTNESS;
        c[2] *= BOLD_SHADOW_BRIGHTNESS;
        c[3] *= 0.55;
        if c[3] <= 0.001 {
            None
        } else {
            Some(c)
        }
    } else {
        let a = 0.55 * fade_a;
        if a <= 0.001 {
            None
        } else {
            Some([0.0, 0.0, 0.0, a])
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flush_run(
    renderer: &mut crate::renderer::Renderer,
    font: &mut FontEngine,
    glyphs: &mut Vec<GlyphInstance>,
    shadow_glyphs: &mut Vec<GlyphInstance>,
    run: &mut Option<PendingRun>,
    pad_x: f32,
    cell_w: f32,
    shadow_off: (f32, f32),
) {
    if let Some(r) = run.take() {
        if !r.text.is_empty() && r.cells > 0 {
            let x = pad_x + r.start_col as f32 * cell_w;
            let shadow = r
                .shadow
                .map(|c| (shadow_glyphs, c, shadow_off.0, shadow_off.1));
            renderer.push_shaped_run_with_shadow(
                font,
                glyphs,
                shadow,
                x,
                r.baseline_y,
                &r.text,
                r.cells,
                r.sel,
                r.color,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_underline(
    ui: &mut Vec<UiInstance>,
    style: u8,
    x: f32,
    width: f32,
    y_line: f32,
    thickness: f32,
    color: [f32; 4],
) {
    match style {
        UNDERLINE_SINGLE => {
            ui.push(UiInstance::rounded(
                x,
                y_line,
                width,
                thickness,
                thickness * 0.5,
                color,
            ));
        }
        UNDERLINE_DOUBLE => {
            ui.push(UiInstance::rounded(
                x,
                y_line - thickness * 0.5,
                width,
                thickness,
                thickness * 0.5,
                color,
            ));
            ui.push(UiInstance::rounded(
                x,
                y_line + thickness * 1.2,
                width,
                thickness,
                thickness * 0.5,
                color,
            ));
        }
        UNDERLINE_CURLY => {
            let t = thickness.max(1.0);
            ui.push(UiInstance::wavy_underline(
                x,
                y_line + t * 0.5,
                width,
                t,
                (t * 1.0).max(1.0),
                (t * 9.0).max(10.0),
                color,
            ));
        }
        UNDERLINE_DOTTED => {
            let d = thickness.max(1.6);
            let step = d * 2.3;
            let mut sx = 0.0f32;
            while sx < width {
                let w = d.min(width - sx);
                ui.push(UiInstance::rounded(
                    x + sx,
                    y_line,
                    w,
                    thickness,
                    thickness * 0.5,
                    color,
                ));
                sx += step;
            }
        }
        UNDERLINE_DASHED => {
            let seg = (thickness * 4.5).max(4.0);
            let gap = (thickness * 2.2).max(2.0);
            let mut sx = 0.0f32;
            while sx < width {
                let w = seg.min(width - sx);
                ui.push(UiInstance::rounded(
                    x + sx,
                    y_line,
                    w,
                    thickness,
                    thickness * 0.5,
                    color,
                ));
                sx += seg + gap;
            }
        }
        _ => {}
    }
}

/// Convert cursor corners from grid-cell units to physical pixels. `v_off` is
/// the fractional smooth-scroll offset added to all y coordinates.
fn corners_to_pixels(
    corners: &[[f32; 2]; 4],
    pad_x: f32,
    pad_y: f32,
    cw: f32,
    ch: f32,
    v_off: f32,
) -> [[f32; 2]; 4] {
    let mut out = [[0.0f32; 2]; 4];
    for (dst, c) in out.iter_mut().zip(corners.iter()) {
        dst[0] = pad_x + c[0] * cw;
        dst[1] = pad_y + (c[1] + v_off) * ch;
    }
    out
}

fn corners_bounds(c: &[[f32; 2]; 4]) -> (f32, f32, f32, f32) {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in c {
        min_x = min_x.min(p[0]);
        min_y = min_y.min(p[1]);
        max_x = max_x.max(p[0]);
        max_y = max_y.max(p[1]);
    }
    (min_x, min_y, max_x, max_y)
}

/// Unicode block elements (U+2580..=U+259F) are rendered procedurally so
/// they fill whole cells and tile seamlessly across rows and columns, instead
/// of inheriting the font's line-gap (which would leave thin dark seams
/// between rows, e.g. in fastfetch / chafa logos).
fn is_block_element(ch: char) -> bool {
    matches!(ch, '\u{2580}'..='\u{259F}')
}

fn emit_block_element(
    ch: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    ui: &mut Vec<UiInstance>,
) {
    let x0 = x;
    let y0 = y;
    let x1 = x + w;
    let y1 = y + h;
    let xm = x + (w * 0.5).round();
    let ym = y + (h * 0.5).round();
    let mut rect = |rx0: f32, ry0: f32, rx1: f32, ry1: f32| {
        if rx1 > rx0 && ry1 > ry0 {
            ui.push(UiInstance::rect(rx0, ry0, rx1 - rx0, ry1 - ry0, color));
        }
    };
    // Vertical fraction n/8 from the top or bottom, snapped to whole pixels.
    let upper = |n: u32| -> f32 {
        let hh = (h * n as f32 / 8.0).round();
        if n >= 8 {
            h
        } else {
            hh.clamp(1.0, (h - 1.0).max(0.0))
        }
    };
    let left_w = |n: u32| -> f32 {
        let ww = (w * n as f32 / 8.0).round();
        if n >= 8 {
            w
        } else {
            ww.clamp(1.0, (w - 1.0).max(0.0))
        }
    };
    match ch {
        '\u{2580}' => {
            // UPPER HALF BLOCK
            let hh = upper(4);
            rect(x0, y0, x1, y0 + hh);
        }
        '\u{2581}'..='\u{2587}' => {
            // LOWER n/8 BLOCK (2581 = 1/8 ... 2587 = 7/8)
            let n = (ch as u32) - 0x2580;
            let hh = upper(n);
            rect(x0, y1 - hh, x1, y1);
        }
        '\u{2588}' => {
            // FULL BLOCK
            rect(x0, y0, x1, y1);
        }
        '\u{2589}'..='\u{258F}' => {
            // LEFT n/8 BLOCK (2589 = 7/8 ... 258F = 1/8)
            let n = 8 - ((ch as u32) - 0x2588);
            let ww = left_w(n);
            rect(x0, y0, x0 + ww, y1);
        }
        '\u{2590}' => {
            // RIGHT HALF BLOCK
            let ww = left_w(4);
            rect(x1 - ww, y0, x1, y1);
        }
        '\u{2591}' | '\u{2592}' | '\u{2593}' => {
            // SHADE blocks: 2x2 pixel dots on a 4x4 pixel tile.
            let level = (ch as u32) - 0x2590; // 1, 2, 3
            let offsets: &[(f32, f32)] = match level {
                1 => &[(0.0, 0.0)],
                2 => &[(0.0, 0.0), (2.0, 2.0)],
                _ => &[(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)],
            };
            let mut ty = y0;
            while ty < y1 {
                let mut tx = x0;
                while tx < x1 {
                    for &(dx, dy) in offsets {
                        let rx = tx + dx;
                        let ry = ty + dy;
                        if rx < x1 && ry < y1 {
                            rect(rx, ry, (rx + 2.0).min(x1), (ry + 2.0).min(y1));
                        }
                    }
                    tx += 4.0;
                }
                ty += 4.0;
            }
        }
        '\u{2594}' => {
            // UPPER ONE EIGHTH BLOCK
            rect(x0, y0, x1, y0 + upper(1));
        }
        '\u{2595}' => {
            // RIGHT ONE EIGHTH BLOCK
            let ww = left_w(1);
            rect(x1 - ww, y0, x1, y1);
        }
        '\u{2596}' => rect(x0, ym, xm, y1), // lower left
        '\u{2597}' => rect(xm, ym, x1, y1), // lower right
        '\u{2598}' => rect(x0, y0, xm, ym), // upper left
        '\u{2599}' => {
            // upper left + lower left + lower right
            rect(x0, y0, xm, y1);
            rect(xm, ym, x1, y1);
        }
        '\u{259A}' => {
            // upper left + lower right
            rect(x0, y0, xm, ym);
            rect(xm, ym, x1, y1);
        }
        '\u{259B}' => {
            // upper left + upper right + lower left
            rect(x0, y0, x1, ym);
            rect(x0, ym, xm, y1);
        }
        '\u{259C}' => {
            // upper left + upper right + lower right
            rect(x0, y0, x1, ym);
            rect(xm, ym, x1, y1);
        }
        '\u{259D}' => rect(xm, y0, x1, ym), // upper right
        '\u{259E}' => {
            // upper right + lower left
            rect(xm, y0, x1, ym);
            rect(x0, ym, xm, y1);
        }
        '\u{259F}' => {
            // upper right + lower right + lower left
            rect(xm, y0, x1, y1);
            rect(x0, ym, xm, y1);
        }
        _ => {}
    }
}

/// Box-drawing characters (U+2500..=U+257F) are drawn procedurally so vertical
/// lines reach the top/bottom cell edges and horizontal lines reach the left/
/// right edges. Font glyphs for these characters are shorter than rsko's
/// 1.3x line height, which leaves thin dark seams between rows.
fn is_box_drawing(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{257F}')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoxSeg {
    No,
    Light,
    Heavy,
    Double,
}

/// Arm styles `[up, right, down, left]` for the line/corner/tee/cross box
/// drawing characters. Dashes, rounded corners and diagonals are handled
/// separately.
fn box_arms(ch: char) -> Option<[BoxSeg; 4]> {
    use BoxSeg::{Double as D, Heavy as H, Light as L, No as N};
    Some(match ch {
        '\u{2500}' => [N, L, N, L],
        '\u{2501}' => [N, H, N, H],
        '\u{2502}' => [L, N, L, N],
        '\u{2503}' => [H, N, H, N],
        '\u{250C}' => [N, L, L, N],
        '\u{250D}' => [N, H, L, N],
        '\u{250E}' => [N, L, H, N],
        '\u{250F}' => [N, H, H, N],
        '\u{2510}' => [N, N, L, L],
        '\u{2511}' => [N, N, L, H],
        '\u{2512}' => [N, N, H, L],
        '\u{2513}' => [N, N, H, H],
        '\u{2514}' => [L, L, N, N],
        '\u{2515}' => [L, H, N, N],
        '\u{2516}' => [H, L, N, N],
        '\u{2517}' => [H, H, N, N],
        '\u{2518}' => [L, N, N, L],
        '\u{2519}' => [L, N, N, H],
        '\u{251A}' => [H, N, N, L],
        '\u{251B}' => [H, N, N, H],
        '\u{251C}' => [L, L, L, N],
        '\u{251D}' => [L, H, L, N],
        '\u{251E}' => [H, L, L, N],
        '\u{251F}' => [L, L, H, N],
        '\u{2520}' => [H, L, H, N],
        '\u{2521}' => [H, H, L, N],
        '\u{2522}' => [L, H, H, N],
        '\u{2523}' => [H, H, H, N],
        '\u{2524}' => [L, N, L, L],
        '\u{2525}' => [L, N, L, H],
        '\u{2526}' => [H, N, L, L],
        '\u{2527}' => [L, N, H, L],
        '\u{2528}' => [H, N, H, L],
        '\u{2529}' => [H, N, L, H],
        '\u{252A}' => [L, N, H, H],
        '\u{252B}' => [H, N, H, H],
        '\u{252C}' => [N, L, L, L],
        '\u{252D}' => [N, L, L, H],
        '\u{252E}' => [N, H, L, L],
        '\u{252F}' => [N, H, L, H],
        '\u{2530}' => [N, L, H, L],
        '\u{2531}' => [N, L, H, H],
        '\u{2532}' => [N, H, H, L],
        '\u{2533}' => [N, H, H, H],
        '\u{2534}' => [L, L, N, L],
        '\u{2535}' => [L, L, N, H],
        '\u{2536}' => [L, H, N, L],
        '\u{2537}' => [L, H, N, H],
        '\u{2538}' => [H, L, N, L],
        '\u{2539}' => [H, L, N, H],
        '\u{253A}' => [H, H, N, L],
        '\u{253B}' => [H, H, N, H],
        '\u{253C}' => [L, L, L, L],
        '\u{253D}' => [L, L, L, H],
        '\u{253E}' => [L, H, L, L],
        '\u{253F}' => [L, H, L, H],
        '\u{2540}' => [H, L, L, L],
        '\u{2541}' => [L, L, H, L],
        '\u{2542}' => [H, L, H, L],
        '\u{2543}' => [H, L, L, H],
        '\u{2544}' => [H, H, L, L],
        '\u{2545}' => [L, L, H, H],
        '\u{2546}' => [L, H, H, L],
        '\u{2547}' => [H, H, L, H],
        '\u{2548}' => [L, H, H, H],
        '\u{2549}' => [H, L, H, H],
        '\u{254A}' => [H, H, H, L],
        '\u{254B}' => [H, H, H, H],
        '\u{2550}' => [N, D, N, D],
        '\u{2551}' => [D, N, D, N],
        '\u{2552}' => [N, D, L, N],
        '\u{2553}' => [N, L, D, N],
        '\u{2554}' => [N, D, D, N],
        '\u{2555}' => [N, N, L, D],
        '\u{2556}' => [N, N, D, L],
        '\u{2557}' => [N, N, D, D],
        '\u{2558}' => [L, D, N, N],
        '\u{2559}' => [D, L, N, N],
        '\u{255A}' => [D, D, N, N],
        '\u{255B}' => [L, N, N, D],
        '\u{255C}' => [D, N, N, L],
        '\u{255D}' => [D, N, N, D],
        '\u{255E}' => [L, D, L, N],
        '\u{255F}' => [D, L, D, N],
        '\u{2560}' => [D, D, D, N],
        '\u{2561}' => [L, N, L, D],
        '\u{2562}' => [D, N, D, L],
        '\u{2563}' => [D, N, D, D],
        '\u{2564}' => [N, D, L, D],
        '\u{2565}' => [N, L, D, L],
        '\u{2566}' => [N, D, D, D],
        '\u{2567}' => [L, D, N, D],
        '\u{2568}' => [D, L, N, L],
        '\u{2569}' => [D, D, N, D],
        '\u{256A}' => [L, D, L, D],
        '\u{256B}' => [D, L, D, L],
        '\u{256C}' => [D, D, D, D],
        '\u{2574}' => [N, N, N, L],
        '\u{2575}' => [L, N, N, N],
        '\u{2576}' => [N, L, N, N],
        '\u{2577}' => [N, N, L, N],
        '\u{2578}' => [N, N, N, H],
        '\u{2579}' => [H, N, N, N],
        '\u{257A}' => [N, H, N, N],
        '\u{257B}' => [N, N, H, N],
        '\u{257C}' => [N, H, N, L],
        '\u{257D}' => [L, N, H, N],
        '\u{257E}' => [N, L, N, H],
        '\u{257F}' => [H, N, L, N],
        _ => return None,
    })
}

/// Perpendicular pixel bands for one arm style at `center` (cell centre along
/// the perpendicular axis), with light thickness `t` (1px at 100% scale).
/// Returns `(offset, thickness)` pairs in `out` and how many are valid.
fn push_box_band(center: f32, t: f32, seg: BoxSeg, out: &mut [(f32, f32); 2]) -> usize {
    match seg {
        BoxSeg::No => 0,
        BoxSeg::Light => {
            out[0] = ((center - t * 0.5).round(), t);
            1
        }
        BoxSeg::Heavy => {
            out[0] = (center - t, 2.0 * t);
            1
        }
        BoxSeg::Double => {
            out[0] = (center - 2.0 * t, t);
            out[1] = (center + t, t);
            2
        }
    }
}

fn emit_box_drawing(
    ch: char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [f32; 4],
    ui: &mut Vec<UiInstance>,
) -> bool {
    let t = (w / 8.0).round().clamp(1.0, 4.0);
    let cx = x + (w * 0.5).round();
    let cy = y + (h * 0.5).round();
    let x1 = x + w;
    let y1 = y + h;
    let mut rect = |rx0: f32, ry0: f32, rx1: f32, ry1: f32| {
        if rx1 > rx0 && ry1 > ry0 {
            ui.push(UiInstance::rect(rx0, ry0, rx1 - rx0, ry1 - ry0, color));
        }
    };

    // Dashed horizontal / vertical lines.
    match ch {
        '\u{2504}' | '\u{2505}' | '\u{2508}' | '\u{2509}' | '\u{254C}' | '\u{254D}' => {
            let (seg, n) = match ch {
                '\u{2504}' => (BoxSeg::Light, 3usize),
                '\u{2505}' => (BoxSeg::Heavy, 3),
                '\u{2508}' => (BoxSeg::Light, 4),
                '\u{2509}' => (BoxSeg::Heavy, 4),
                '\u{254C}' => (BoxSeg::Light, 2),
                _ => (BoxSeg::Heavy, 2),
            };
            let mut bands = [(0.0f32, 0.0f32); 2];
            let nb = push_box_band(cy, t, seg, &mut bands);
            let dash_w = (w / (2.0 * n as f32)).round().max(1.0);
            for k in 0..n {
                let c = x + w * (2 * k + 1) as f32 / (2 * n) as f32;
                let dx0 = (c - dash_w * 0.5).round().clamp(x, x1);
                let dx1 = (dx0 + dash_w).min(x1);
                for &(by, bh) in &bands[..nb] {
                    rect(dx0, by, dx1, by + bh);
                }
            }
            return true;
        }
        '\u{2506}' | '\u{2507}' | '\u{250A}' | '\u{250B}' | '\u{254E}' | '\u{254F}' => {
            let (seg, n) = match ch {
                '\u{2506}' => (BoxSeg::Light, 3usize),
                '\u{2507}' => (BoxSeg::Heavy, 3),
                '\u{250A}' => (BoxSeg::Light, 4),
                '\u{250B}' => (BoxSeg::Heavy, 4),
                '\u{254E}' => (BoxSeg::Light, 2),
                _ => (BoxSeg::Heavy, 2),
            };
            let mut bands = [(0.0f32, 0.0f32); 2];
            let nb = push_box_band(cx, t, seg, &mut bands);
            let dash_h = (h / (2.0 * n as f32)).round().max(1.0);
            for k in 0..n {
                let c = y + h * (2 * k + 1) as f32 / (2 * n) as f32;
                let dy0 = (c - dash_h * 0.5).round().clamp(y, y1);
                let dy1 = (dy0 + dash_h).min(y1);
                for &(bx, bw) in &bands[..nb] {
                    rect(bx, dy0, bx + bw, dy1);
                }
            }
            return true;
        }
        _ => {}
    }

    // Rounded corners (light): rendered by the UI shader's anti-aliased
    // corner SDF (straight arms + smooth quarter-circle arc) instead of
    // stacking tiny rectangles, so the curve has no jagged edges.
    if matches!(ch, '\u{256D}'..='\u{2570}') {
        let (sx, sy) = match ch {
            '\u{256D}' => (1.0f32, 1.0f32),
            '\u{256E}' => (-1.0, 1.0),
            '\u{256F}' => (-1.0, -1.0),
            _ => (1.0, -1.0),
        };
        let r = (w * 0.5).round().clamp(2.0, (h * 0.5 - t).max(2.0));
        ui.push(UiInstance::box_corner(x, y, w, h, sx, sy, r, t, color));
        return true;
    }

    let Some([u, r, d, l]) = box_arms(ch) else {
        return false;
    };

    // Vertical / horizontal band extents across all active arms. Arms extend
    // through the perpendicular bands so corners, tees and crosses overlap
    // seamlessly with no junction gaps.
    let mut vx0 = f32::INFINITY;
    let mut vx1 = f32::NEG_INFINITY;
    for seg in [u, d] {
        let mut b = [(0.0f32, 0.0f32); 2];
        let n = push_box_band(cx, t, seg, &mut b);
        for &(s, th) in &b[..n] {
            vx0 = vx0.min(s);
            vx1 = vx1.max(s + th);
        }
    }
    let mut hy0 = f32::INFINITY;
    let mut hy1 = f32::NEG_INFINITY;
    for seg in [r, l] {
        let mut b = [(0.0f32, 0.0f32); 2];
        let n = push_box_band(cy, t, seg, &mut b);
        for &(s, th) in &b[..n] {
            hy0 = hy0.min(s);
            hy1 = hy1.max(s + th);
        }
    }
    let has_v = vx0.is_finite();
    let has_h = hy0.is_finite();

    for (seg, up) in [(u, true), (d, false)] {
        let mut b = [(0.0f32, 0.0f32); 2];
        let n = push_box_band(cx, t, seg, &mut b);
        for &(bx, bw) in &b[..n] {
            if up {
                let end = if has_h { hy1 } else { cy };
                rect(bx, y, bx + bw, end);
            } else {
                let start = if has_h { hy0 } else { cy };
                rect(bx, start, bx + bw, y1);
            }
        }
    }
    for (seg, left) in [(l, true), (r, false)] {
        let mut b = [(0.0f32, 0.0f32); 2];
        let n = push_box_band(cy, t, seg, &mut b);
        for &(by, bh) in &b[..n] {
            if left {
                let end = if has_v { vx1 } else { cx };
                rect(x, by, end, by + bh);
            } else {
                let start = if has_v { vx0 } else { cx };
                rect(start, by, x1, by + bh);
            }
        }
    }
    true
}

impl App {
    pub(super) fn render(&mut self) {
        let now = Instant::now();
        self.frame_requested = false;
        if let Some(st) = self.state.as_ref() {
            if st.sync_output_blocking(now) {
                self.frame_dirty = true;
                return;
            }
        }
        let pacing = self.config.ui.frame_pacing;
        if pacing {
            if let Some(next) = self.next_frame_at {
                if now < next {
                    self.frame_dirty = true;
                    return;
                }
            }
            self.frame_dirty = false;
            self.advance_frame_deadline(now);
        } else {
            self.frame_dirty = false;
            self.next_frame_at = None;
        }
        self.update_cube(now);
        self.update_tab_rotate(now);
        if let Some(st) = self.state.as_mut() {
            st.update_animations(&self.config, now);
            st.last_text_blink_slow = st.text_blink_phase(now, false);
            st.last_text_blink_fast = st.text_blink_phase(now, true);
        }
        // Direct tab-content rotation paints only the rotating content faces.
        if self.tab_rotate.is_some() {
            self.render_tab_rotate_frame(now);
            return;
        }
        let cube_visible = self.cube.open || self.cube.anim > 0.001;
        let mut preview_redraw = false;
        if cube_visible {
            let mut keep = self.tabs.clone();
            keep.extend(self.cube.closing.iter().map(|c| c.key));
            if let Some(st) = self.state.as_mut() {
                st.renderer.retain_previews(&keep);
            }
            if self.inactive_resize_due.is_none() {
                let stale = self
                    .state
                    .as_ref()
                    .map(|st| !st.renderer.has_fresh_previews(&self.tabs))
                    .unwrap_or(false);
                if stale {
                    self.last_preview_update = now;
                    self.render_tab_previews_batch(now, 2);
                    preview_redraw = self
                        .state
                        .as_ref()
                        .map(|st| !st.renderer.has_fresh_previews(&self.tabs))
                        .unwrap_or(false);
                } else if !self.preview_dirty.is_empty() {
                    let due = now
                        .saturating_duration_since(self.last_preview_update)
                        .as_millis()
                        >= 40;
                    if due {
                        self.last_preview_update = now;
                        self.render_dirty_previews(now, 2);
                    }
                }
            }
        } else {
            if let Some(st) = self.state.as_mut() {
                // Preview textures are only needed while the cube is visible.
                st.renderer.clear_previews();
            }
            self.preview_dirty.clear();
        }
        let mut taa_active = false;
        let mut taa_reset_now = false;
        let mut cube_jitter = [0.0f32; 2];
        let cube_style = self.overview_style == OverviewStyle::Cube;
        if cube_visible && cube_style {
            if self.cube_motion_animating() {
                if !self.taa_was_moving {
                    self.taa_frame = 0;
                }
                self.taa_was_moving = true;
                self.taa_frames_left = 8;
                self.taa_reset_pending = false;
            } else {
                if self.taa_was_moving {
                    self.taa_was_moving = false;
                    self.taa_frame = 0;
                    self.taa_frames_left = 8;
                }
                if self.taa_reset_pending {
                    self.taa_reset_pending = false;
                    self.taa_frame = 0;
                    self.taa_frames_left = 8;
                    taa_reset_now = true;
                }
                taa_active = true;
                cube_jitter = super::cube::taa_jitter(self.taa_frame);
                self.taa_frame = (self.taa_frame + 1) % 32;
                if self.taa_frames_left > 0 {
                    self.taa_frames_left -= 1;
                }
            }
        } else {
            self.taa_was_moving = false;
            self.taa_frames_left = 0;
            self.taa_frame = 0;
            self.taa_reset_pending = false;
        }
        let mut frame = self.frame_scratch.take().unwrap_or_default();
        if !self.fill_frame(&mut frame, true, true) {
            self.frame_scratch = Some(frame);
            return;
        }
        if cube_visible {
            frame.anti_alias = cube_style;
            frame.taa = taa_active;
            frame.taa_reset = taa_reset_now;
            let cfg = self.config.clone();
            self.draw_cube_overlay(&mut frame, &cfg, now, cube_jitter);
        }
        self.extension_on_render(&mut frame);
        self.render_restart_prompt(&mut frame);
        let mut continue_animating = false;
        if let Some(st) = self.state.as_mut() {
            if let Err(e) = st.renderer.render(&frame) {
                log::error!("render error: {e:#}");
            }
            if st.renderer.take_atlas_overflow() {
                continue_animating = true;
            }
            if let Some(w) = &self.window {
                let (cw, ch) = st.cell_size();
                // Anchor the candidate popup below the composition caret so
                // it never covers the inline preedit row.
                let preedit_cols = if st.ime_preedit.is_empty() {
                    0.0
                } else {
                    ui_text_width(&st.font, &st.ime_preedit) / cw.max(1.0)
                };
                let col = if preedit_cols > 0.0 {
                    (st.term.cursor_col as f32 + preedit_cols).min(st.cols.saturating_sub(1) as f32)
                } else {
                    st.term.cursor_col as f32 + 0.2
                };
                let ix = st.pad_x + col * cw;
                let iy = st.pad_y + (st.term.cursor_row as f32 + 0.2) * ch;
                let _ = w.set_ime_cursor_area(
                    PhysicalPosition::new(ix.round() as i32, iy.round() as i32),
                    PhysicalSize::new(cw.round().max(1.0) as u32, ch.round().max(1.0) as u32),
                );
            }
            continue_animating |= st.has_frame_animations(&self.config, Instant::now());
        }
        if self.state.is_some() {
            if let Some(idx) = self.tab_index(self.active_tab) {
                continue_animating |= self.background.is_animating(
                    &self.config,
                    Instant::now(),
                    self.active_tab,
                    idx + 1,
                );
            }
        }
        // Schedule the next animation frame. With fixed-cadence pacing the
        // redraw is requested by `about_to_wait` at the next frame deadline;
        // otherwise request immediately from within RedrawRequested (the
        // reliable place on Wayland; request_redraw() is throttled by vsync).
        if continue_animating || self.cube_animating() || preview_redraw {
            if pacing {
                self.frame_dirty = true;
            } else if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        self.frame_scratch = Some(frame);
    }

    /// Draw the modal "restart rsko to apply extension changes?" prompt into
    /// the full-window UI pass (crisp, unaffected by FXAA/TAA).
    pub(super) fn render_restart_prompt(&mut self, frame: &mut Frame) {
        let Some(mut prompt) = self.restart_prompt.take() else {
            return;
        };
        let Some(st) = self.state.as_mut() else {
            self.restart_prompt = Some(prompt);
            return;
        };
        let (win_w, win_h) = st.renderer.size();
        let w = win_w as f32;
        let h = win_h as f32;
        if w <= 1.0 || h <= 1.0 {
            self.restart_prompt = Some(prompt);
            return;
        }
        let scale = st.scale_factor.clamp(0.75, 2.5);
        let theme = st.term.theme.clone();
        let cw = st.font.cell_w.max(1.0);
        let ch = st.font.cell_h.max(1.0);
        let baseline = st.font.baseline;

        let title = "扩展已安装";
        let body1 = if prompt.ready.len() == 1 {
            format!("扩展“{}”已安装完成。", prompt.ready[0])
        } else if let Some(first) = prompt.ready.first() {
            format!("“{}”等 {} 个启用的扩展已就绪。", first, prompt.ready.len())
        } else {
            "扩展已安装完成。".to_string()
        };
        let mut lines: Vec<(String, [f32; 4])> = vec![(body1, lin_rgba(theme.foreground, 0.92))];
        if prompt.failed > 0 {
            lines.push((
                format!("另有 {} 个扩展安装失败，详见日志。", prompt.failed),
                lin_rgba(0xe5c07b, 0.95),
            ));
        }
        lines.push((
            "是否立即重启 rsko 以应用更改？".to_string(),
            lin_rgba(theme.foreground, 0.86),
        ));

        let pad = 22.0 * scale;
        let btn_h = (30.0 * scale).max(26.0);
        let line_step = ch * 1.22;
        let gap_after_title = 10.0 * scale;
        let gap_before_buttons = ch * 0.75;
        let panel_w = (520.0 * scale).min((w - 24.0).max(200.0));
        let wanted_h = pad * 2.0
            + ch
            + gap_after_title
            + lines.len() as f32 * line_step
            + gap_before_buttons
            + btn_h;
        let panel_h = wanted_h.min((h - 24.0).max(120.0));
        let px = ((w - panel_w) * 0.5).floor().max(0.0);
        let py = ((h - panel_h) * 0.5).floor().max(0.0);
        let radius = 12.0 * scale;

        // Dim the whole window and draw a rounded panel with shadow/border.
        frame
            .cube_ui
            .push(UiInstance::rect(0.0, 0.0, w, h, lin_rgba(0x000000, 0.48)));
        frame.cube_ui.push(UiInstance::glow(
            px,
            py,
            panel_w,
            panel_h,
            radius,
            lin_rgba(0x000000, 0.42),
            20.0 * scale,
        ));
        frame.cube_ui.push(UiInstance::rounded(
            px,
            py,
            panel_w,
            panel_h,
            radius,
            lin_rgba(theme.overlay_surface, 0.98),
        ));
        frame.cube_ui.push(UiInstance::border(
            px,
            py,
            panel_w,
            panel_h,
            radius,
            (1.0 * scale).max(1.0),
            lin_rgba(theme.overlay_border, 0.9),
        ));

        let content_w = (panel_w - 2.0 * pad).max(cw);
        let max_cells = (content_w / cw).floor().max(1.0) as usize;
        let text_x = px + pad;
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.cube_glyphs,
            text_x,
            py + pad + baseline,
            &super::cube::truncate_cells(title, max_cells),
            lin_rgba(theme.foreground, 0.98),
            true,
            false,
        );
        let mut line_top = py + pad + ch + gap_after_title;
        for (text, color) in &lines {
            let safe_top = line_top.min(py + panel_h - pad - btn_h - ch * 0.2);
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.cube_glyphs,
                text_x,
                safe_top + baseline,
                &super::cube::truncate_cells(text, max_cells),
                *color,
                false,
                false,
            );
            line_top += line_step;
        }

        let restart_label = "立即重启";
        let later_label = "稍后";
        let restart_w = ui_text_width(&st.font, restart_label) + 28.0 * scale;
        let later_w = ui_text_width(&st.font, later_label) + 28.0 * scale;
        let btn_gap = 10.0 * scale;
        let btn_y = py + panel_h - pad - btn_h;
        let restart_x = px + panel_w - pad - restart_w;
        let later_x = restart_x - btn_gap - later_w;
        let rects = vec![
            (restart_x, btn_y, restart_w, btn_h, 0u8),
            (later_x, btn_y, later_w, btn_h, 1u8),
        ];
        let hover = st
            .last_mouse_pos
            .and_then(|(mx, my)| {
                rects.iter().find_map(|&(rx, ry, rw, rh, id)| {
                    (mx >= rx && mx <= rx + rw && my >= ry && my <= ry + rh).then_some(id)
                })
            })
            .or(prompt.hover);
        prompt.hover = hover;
        prompt.rects = rects.clone();

        let btn_baseline = btn_y + (btn_h - ch) * 0.5 + baseline;
        for (x, width, label, id, primary) in [
            (restart_x, restart_w, restart_label, 0u8, true),
            (later_x, later_w, later_label, 1u8, false),
        ] {
            let hovered = hover == Some(id);
            let bg = if primary {
                lin_rgba(theme.accent, if hovered { 0.96 } else { 0.8 })
            } else {
                lin_rgba(theme.overlay_border, if hovered { 0.58 } else { 0.36 })
            };
            frame
                .cube_ui
                .push(UiInstance::rounded(x, btn_y, width, btn_h, 7.0 * scale, bg));
            let fg = if primary {
                lin_rgba(theme.background, 0.98)
            } else {
                lin_rgba(theme.foreground, 0.96)
            };
            let label_w = ui_text_width(&st.font, label);
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.cube_glyphs,
                x + (width - label_w) * 0.5,
                btn_baseline,
                label,
                fg,
                primary,
                false,
            );
        }

        self.restart_prompt = Some(prompt);
    }

    /// Render a small budget of tab previews in round-robin order. Rendering
    /// at most two previews per frame keeps many-tab cubes responsive instead
    /// of rebuilding every tab synchronously (previously a 100+ ms stall).
    pub(super) fn render_tab_previews_batch(&mut self, now: Instant, budget: usize) {
        let ids = self.tabs.clone();
        if let Some(st) = self.state.as_mut() {
            let mut keep = ids.clone();
            keep.extend(self.cube.closing.iter().map(|c| c.key));
            st.renderer.retain_previews(&keep);
        }
        if ids.is_empty() {
            return;
        }
        let mut cursor = self.preview_cursor % ids.len();
        for _ in 0..budget.min(ids.len()) {
            let id = ids[cursor];
            cursor = (cursor + 1) % ids.len();
            self.render_preview_for_tab(id, now);
        }
        self.preview_cursor = cursor;
    }

    /// Render up to `budget` tabs whose contents changed since last preview.
    pub(super) fn render_dirty_previews(&mut self, now: Instant, budget: usize) {
        let mut rendered = 0;
        while rendered < budget {
            let Some(&id) = self.preview_dirty.iter().next() else {
                break;
            };
            self.preview_dirty.remove(&id);
            if !self.tabs.contains(&id) {
                continue;
            }
            self.render_preview_for_tab(id, now);
            rendered += 1;
        }
    }

    /// Build and render one tab's offscreen preview texture. Inactive tabs are
    /// swapped into `State` only for the duration of building their frame.
    pub(super) fn render_preview_for_tab(&mut self, id: u64, now: Instant) {
        let active = self.active_tab;
        let frame = if id == active {
            if let Some(st) = self.state.as_mut() {
                st.now = now;
            }
            self.build_frame(false)
        } else {
            let Some((cols, rows, px_w, px_h)) = self.state.as_ref().map(|st| {
                let px_w = (st.cols as f32 * st.font.cell_w).round() as usize;
                let px_h = (st.rows as f32 * st.font.cell_h).round() as usize;
                (st.cols, st.rows, px_w, px_h)
            }) else {
                return;
            };
            let Some(tab) = self.inactive_tabs.get_mut(&id) else {
                return;
            };
            Self::resize_inactive_tab(tab, cols, rows, px_w, px_h);
            let Some(new_tab) = self.inactive_tabs.remove(&id) else {
                return;
            };
            let old_id = self.active_tab;
            let Some(st) = self.state.as_mut() else {
                self.inactive_tabs.insert(id, new_tab);
                return;
            };
            st.now = now;
            let old = st.swap_session(old_id, new_tab);
            self.inactive_tabs.insert(old_id, old);
            self.active_tab = id;
            let frame = self.build_frame(false);
            let old_tab = self.inactive_tabs.remove(&old_id);
            if let (Some(st), Some(old_tab)) = (self.state.as_mut(), old_tab) {
                let current = st.swap_session(id, old_tab);
                self.inactive_tabs.insert(id, current);
            }
            self.active_tab = old_id;
            frame
        };
        if let Some(frame) = frame {
            if let Some(st) = self.state.as_mut() {
                if let Err(e) = st.renderer.render_preview(id, &frame) {
                    log::error!("render preview failed for tab {id}: {e:#}");
                } else if self.cube.open {
                    self.taa_reset_pending = true;
                    if self.cube.appear_pending.remove(&id) {
                        self.cube.appear.push((id, Instant::now()));
                    }
                }
            }
        }
        self.preview_dirty.remove(&id);
    }

    pub(super) fn build_frame(&mut self, draw_chrome: bool) -> Option<Frame> {
        let mut frame = Frame::default();
        if self.fill_frame(&mut frame, draw_chrome, false) {
            Some(frame)
        } else {
            None
        }
    }

    pub(super) fn fill_frame(
        &mut self,
        frame: &mut Frame,
        draw_chrome: bool,
        animate_background: bool,
    ) -> bool {
        frame.clear();
        let Some(now) = self.state.as_ref().map(|st| st.now) else {
            return false;
        };
        let tab_pos = self.tab_index(self.active_tab).map(|i| i + 1).unwrap_or(1);
        let bg_info = self.background.prepare_frame(
            &self.config,
            now,
            self.active_tab,
            tab_pos,
            animate_background,
            animate_background,
        );
        let cfg = &self.config;
        let Some(st) = self.state.as_mut() else {
            return false;
        };
        let text_blink_slow = st.text_blink_phase(now, false);
        let text_blink_fast = st.text_blink_phase(now, true);
        let (win_w, win_h) = st.renderer.size();
        let theme = st.term.theme.clone();
        let base_theme = &st.term.base_theme;
        let _ = base_theme;
        let rev = st.term.modes.reverse_video;
        let (def_bg, def_fg) = if rev {
            (theme.foreground, theme.background)
        } else {
            (theme.background, theme.foreground)
        };
        let transparent = st.renderer.is_transparent();
        let opacity = if transparent {
            cfg.window.opacity.clamp(0.1, 1.0)
        } else {
            1.0
        };

        let cw = st.font.cell_w;
        let ch = st.font.cell_h;
        let baseline_off = st.font.baseline;
        let scale = (cw / 8.0).clamp(0.7, 2.4);
        let shadow_off = ((0.75 * scale).max(0.5), (1.0 * scale).max(0.5));
        // Procedural blocks/box glyphs snap to pixels, so use a whole-pixel
        // offset for their shadows.
        let shadow_px = (shadow_off.0.round().max(1.0), shadow_off.1.round().max(1.0));
        let text_shadow = cfg.ui.text_shadow;
        let pad_x = st.pad_x;
        let pad_y = st.pad_y;
        let cols = st.term.cols;
        let rows = st.term.rows;
        let vp_w = cols as f32 * cw;
        let vp_h = rows as f32 * ch;
        let vp_right = pad_x + vp_w;
        let vp_bottom = pad_y + vp_h;

        frame.scissor = [
            pad_x.floor().max(0.0) as u32,
            pad_y.floor().max(0.0) as u32,
            vp_w.ceil().max(1.0) as u32,
            vp_h.ceil().max(1.0) as u32,
        ];

        // ---- Background --------------------------------------------------
        let grad = if !rev && cfg.window.background_gradient.len() == 2 {
            let a = crate::theme::parse_hex(&cfg.window.background_gradient[0]).ok();
            let b = crate::theme::parse_hex(&cfg.window.background_gradient[1]).ok();
            a.zip(b)
        } else {
            None
        };
        if let Some((c1, c2)) = grad {
            frame.clear = [0.0, 0.0, 0.0, 0.0];
            frame.ui_full.push(UiInstance::gradient_v(
                0.0,
                0.0,
                win_w as f32,
                win_h as f32,
                lin_rgba(c1, opacity),
                lin_rgba(c2, opacity),
            ));
        } else {
            let bg = lin_rgba(def_bg, opacity);
            frame.clear = premul(bg);
        }

        // ---- Configurable background (image / video / GLSL) -------------
        if let Some(info) = bg_info {
            frame.background_text_scale = info.text_scale;
            frame.background_text_alpha = info.alpha;
            if let Some(asset) = &info.asset {
                let sf = st.scale_factor;
                let win_wf = win_w as f32;
                let win_hf = win_h as f32;
                let spec = &info.spec;
                let pos_x = spec.position_x.clamp(0.0, 1.0);
                let pos_y = spec.position_y.clamp(0.0, 1.0);
                let off_x = spec.offset_x * sf;
                let off_y = spec.offset_y * sf;
                let bg_scale = info.bg_scale.max(0.01);
                let user_scale = spec.scale.clamp(0.05, 16.0) * sf;
                let alpha = spec.opacity.clamp(0.0, 1.0) * info.alpha.clamp(0.0, 1.0);
                let dim = spec.dim.clamp(0.0, 1.0);
                let blur_px = spec.blur.max(0.0) * sf;
                match asset {
                    super::background::BackgroundAsset::Image(img) => {
                        let iw = img.width.max(1) as f32;
                        let ih = img.height.max(1) as f32;
                        let (rect, uv, tile, blur_src) = match spec.fit {
                            BackgroundFit::Cover | BackgroundFit::Contain => {
                                let fit_scale = if spec.fit == BackgroundFit::Cover {
                                    (win_wf / iw).max(win_hf / ih)
                                } else {
                                    (win_wf / iw).min(win_hf / ih)
                                };
                                let zoom = (fit_scale * spec.scale * bg_scale).max(0.0001);
                                let dw = iw * zoom;
                                let dh = ih * zoom;
                                let x = (win_wf - dw) * pos_x + off_x;
                                let y = (win_hf - dh) * pos_y + off_y;
                                (
                                    [x, y, dw, dh],
                                    [0.0, 0.0, 1.0, 1.0],
                                    false,
                                    if blur_px > 0.0 { blur_px / zoom } else { 0.0 },
                                )
                            }
                            BackgroundFit::Stretch => {
                                let dw = win_wf * spec.scale * bg_scale;
                                let dh = win_hf * spec.scale * bg_scale;
                                let x = (win_wf - dw) * pos_x + off_x;
                                let y = (win_hf - dh) * pos_y + off_y;
                                let zoom = (dw / iw).max(0.0001);
                                (
                                    [x, y, dw, dh],
                                    [0.0, 0.0, 1.0, 1.0],
                                    false,
                                    if blur_px > 0.0 { blur_px / zoom } else { 0.0 },
                                )
                            }
                            BackgroundFit::Center => {
                                let unit = (user_scale * bg_scale).max(0.0001);
                                let dw = iw * unit;
                                let dh = ih * unit;
                                let x = (win_wf - dw) * pos_x + off_x;
                                let y = (win_hf - dh) * pos_y + off_y;
                                (
                                    [x, y, dw, dh],
                                    [0.0, 0.0, 1.0, 1.0],
                                    false,
                                    if blur_px > 0.0 { blur_px / unit } else { 0.0 },
                                )
                            }
                            BackgroundFit::Tile => {
                                let unit = (user_scale * bg_scale).max(0.0001);
                                let pw = (iw * unit).max(1.0);
                                let ph = (ih * unit).max(1.0);
                                let u0 = off_x / pw;
                                let v0 = off_y / ph;
                                (
                                    [0.0, 0.0, win_wf, win_hf],
                                    [u0, v0, u0 + win_wf / pw, v0 + win_hf / ph],
                                    true,
                                    if blur_px > 0.0 { blur_px / unit } else { 0.0 },
                                )
                            }
                        };
                        frame.background = Some(BackgroundDraw {
                            image: Some(img.clone()),
                            shader: None,
                            rect,
                            uv,
                            alpha,
                            tile,
                            dim,
                            blur: blur_src.clamp(0.0, 64.0),
                        });
                    }
                    super::background::BackgroundAsset::Shader {
                        uid,
                        compiled,
                        time,
                    } => {
                        let zoom = (spec.scale * bg_scale).max(0.0001);
                        let dw = win_wf * zoom;
                        let dh = win_hf * zoom;
                        let x = (win_wf - dw) * pos_x + off_x;
                        let y = (win_hf - dh) * pos_y + off_y;
                        let full_rect = [0.0, 0.0, win_wf, win_hf];
                        frame.background = Some(BackgroundDraw {
                            image: None,
                            shader: Some(ShaderDraw {
                                uid: *uid,
                                compiled: compiled.clone(),
                                rect: full_rect,
                                time: *time,
                                frame: (*time * 60.0).floor(),
                            }),
                            rect: [x, y, dw, dh],
                            uv: [0.0, 0.0, 1.0, 1.0],
                            alpha,
                            tile: false,
                            dim,
                            blur: if blur_px > 0.0 {
                                (blur_px / zoom).clamp(0.0, 64.0)
                            } else {
                                0.0
                            },
                        });
                    }
                }
            }
        }

        // ---- Scroll / visible rows --------------------------------------
        let alt = st.term.alt_active;
        let h = st.term.history.len();
        let v_off = if alt {
            0.0f32
        } else {
            st.scroll.visual.clamp(0.0, h as f32)
        };
        let base_off = v_off.floor() as isize;
        let frac = v_off - base_off as f32;
        let total_lines = h + rows;

        // ---- Cursor state ------------------------------------------------
        // Blink animation: `expand` breathes both opacity and vertical size
        // around the cursor's centre (VS Code's expand style), `smooth` fades
        // opacity only, `blink` is the classic hard toggle.
        let blink_pulse = st.cursor_blink_pulse(cfg, now);
        let (blink_alpha, cursor_scale_y) = match cfg.cursor.blink_style {
            CursorBlinkStyle::Blink => {
                let a = if blink_pulse > 0.5 { 1.0 } else { 0.0 };
                (a, 1.0)
            }
            CursorBlinkStyle::Smooth => (blink_pulse, 1.0),
            CursorBlinkStyle::Expand => {
                let a = 0.15 + 0.85 * blink_pulse;
                let scale = 0.04 + 0.96 * blink_pulse;
                (a, scale)
            }
        };
        let blink_on = blink_alpha > 0.001;
        let cursor_y_cells = st.term.cursor_row as f32 + v_off;
        let cursor_in_view = cursor_y_cells >= -0.01
            && cursor_y_cells <= rows as f32 - 0.01
            && (alt || st.term.display_offset == 0);
        let cursor_visible_now = st.term.cursor_visible && blink_on && cursor_in_view;
        let shape = st.term.cursor_shape;
        let settled = st.cursor.is_settled();
        let cursor_cell_width = st
            .term
            .active_grid()
            .get(st.term.cursor_row)
            .and_then(|r| r.cells.get(st.term.cursor_col))
            .map(cell_width)
            .unwrap_or(1);
        // Cell inversion is only used for static cursors and the classic hard
        // blink. Breathing/scaling cursors (expand/smooth) always draw the
        // block as an animated quad so the glyph underneath does not pop in
        // and out as the pulse passes through full size.
        let cursor_at_full = blink_alpha >= 0.999 && cursor_scale_y >= 0.999;
        let blink_static = !st.term.cursor_blink || !st.focused;
        let allow_block_invert = cursor_at_full
            && (blink_static || matches!(cfg.cursor.blink_style, CursorBlinkStyle::Blink));
        let cursor_override_col: Option<usize> = if cursor_visible_now
            && allow_block_invert
            && shape == CursorShape::Block
            && settled
            && cursor_cell_width != 0
        {
            Some(st.term.cursor_col)
        } else {
            None
        };
        let cursor_px_x = pad_x + st.term.cursor_col as f32 * cw;
        let cursor_px_y = pad_y + cursor_y_cells * ch;
        let cursor_corners = corners_to_pixels(st.cursor.corners(), pad_x, pad_y, cw, ch, v_off);
        let (cb_x0, mut cb_y0, cb_x1, mut cb_y1) = corners_bounds(&cursor_corners);
        let mut draw_corners = cursor_corners;
        if (cursor_scale_y - 1.0).abs() > 0.0005 {
            let mid_y = (cb_y0 + cb_y1) * 0.5;
            for c in &mut draw_corners {
                c[1] = mid_y + (c[1] - mid_y) * cursor_scale_y;
            }
            cb_y0 = mid_y + (cb_y0 - mid_y) * cursor_scale_y;
            cb_y1 = mid_y + (cb_y1 - mid_y) * cursor_scale_y;
        }

        // Optional afterimage ghosts (disabled when trail_length = 0). The
        // default Neovide-style trail comes from the corner springs instead.
        if cfg.cursor.trail && cfg.cursor.trail_length > 0 && cursor_in_view {
            let life = CursorAnim::ghost_life_secs(cfg);
            for g in st.cursor.ghosts() {
                let age = now.duration_since(g.born).as_secs_f32();
                if age >= life {
                    continue;
                }
                let k = 1.0 - age / life;
                let alpha = 0.18 * k * k;
                if alpha < 0.004 {
                    continue;
                }
                let gc = corners_to_pixels(&g.corners, pad_x, pad_y, cw, ch, v_off);
                frame
                    .cursor
                    .push(CursorInstance::new(gc, lin_rgba(theme.cursor, alpha)));
            }
        }

        // ---- Cursor shadow (subtle drop shadow instead of a big halo) ----
        if cfg.cursor.glow {
            let intensity = cfg.cursor.glow_intensity.clamp(0.0, 1.0);
            if intensity > 0.001 && cursor_visible_now {
                let bw = (cb_x1 - cb_x0).max(1.0);
                let bh = (cb_y1 - cb_y0).max(1.0);
                // A compact, cursor-coloured soft glow centred exactly on the
                // cursor body (zero offset, 2px blur).
                let feather = (2.0 * scale).clamp(2.0, 4.0);
                let offset_x = 0.0;
                let offset_y = 0.0;
                let radius = (bw.min(bh) * 0.5).min(2.0 * scale);
                let shadow_alpha = intensity * 0.55 * blink_alpha;
                frame.ui_bg.push(UiInstance::glow(
                    cb_x0 + offset_x,
                    cb_y0 + offset_y,
                    bw,
                    bh,
                    radius,
                    lin_rgba(theme.cursor, shadow_alpha),
                    feather,
                ));
            }
        }

        // ---- Visible rows ------------------------------------------------
        struct VisibleRow {
            abs: usize,
            y: f32,
        }
        let mut visible: Vec<VisibleRow> = Vec::with_capacity(rows + 2);
        if alt {
            for r in 0..rows {
                visible.push(VisibleRow {
                    abs: h + r,
                    y: pad_y + r as f32 * ch,
                });
            }
        } else {
            for r in 0..=rows as isize {
                let abs = h as isize - base_off - 1 + r;
                if abs < 0 {
                    continue;
                }
                let abs = abs as usize;
                if abs >= total_lines {
                    continue;
                }
                let y = pad_y + (r as f32 + frac - 1.0) * ch;
                if y + ch <= pad_y - 0.5 || y >= vp_bottom - 0.5 {
                    continue;
                }
                visible.push(VisibleRow { abs, y });
            }
        }

        // ---- Inline images (kitty graphics / iTerm2 / sixel) ------------
        {
            let mut under: Vec<(i32, ImageDraw)> = Vec::new();
            let mut over: Vec<(i32, ImageDraw)> = Vec::new();
            for p in st.term.images.placements() {
                if p.alt != alt {
                    continue;
                }
                // Scale inline images with font zoom so they keep the same
                // cell footprint instead of staying at fixed pixels.
                let img_scale = (ch / p.base_cell_h.max(1.0)).clamp(0.05, 20.0);
                let dst_w = p.dst_w * img_scale;
                let dst_h = p.dst_h * img_scale;
                let x = pad_x + p.col as f32 * cw + p.offset_x * img_scale;
                let y = pad_y
                    + (p.anchor_abs as f32 - (h as f32 - v_off)) * ch
                    + p.offset_y * img_scale;
                if x + dst_w < pad_x || x > pad_x + vp_w || y + dst_h < pad_y || y > pad_y + vp_h {
                    continue;
                }
                let iw = p.image.width.max(1) as f32;
                let ih = p.image.height.max(1) as f32;
                let u0 = (p.src_x / iw).clamp(0.0, 1.0);
                let v0 = (p.src_y / ih).clamp(0.0, 1.0);
                let u1 = ((p.src_x + p.src_w) / iw).clamp(0.0, 1.0);
                let v1 = ((p.src_y + p.src_h) / ih).clamp(0.0, 1.0);
                let draw = ImageDraw {
                    image: p.image.clone(),
                    rect: [x, y, dst_w, dst_h],
                    uv: [u0, v0, u1, v1],
                    alpha: 1.0,
                };
                if p.z < 0 {
                    under.push((p.z, draw));
                } else {
                    over.push((p.z, draw));
                }
            }
            under.sort_by_key(|(z, _)| *z);
            over.sort_by_key(|(z, _)| *z);
            frame.images_under.clear();
            frame.images_under.extend(under.into_iter().map(|(_, d)| d));
            frame.images.clear();
            frame.images.extend(over.into_iter().map(|(_, d)| d));
        }

        // ---- Custom GLSL shader placements ------------------------------
        {
            frame.shaders.clear();
            for p in st.term.shaders.placements() {
                if p.alt != alt {
                    continue;
                }
                let Some(compiled) = &p.shader else {
                    continue;
                };
                let x = pad_x + p.col as f32 * cw;
                let y = pad_y + (p.anchor_abs as f32 - (h as f32 - v_off)) * ch;
                let w = p.cols as f32 * cw;
                let hgt = p.rows as f32 * ch;
                if x + w < pad_x || x > pad_x + vp_w || y + hgt < pad_y || y > pad_y + vp_h {
                    continue;
                }
                let elapsed = now.saturating_duration_since(p.created).as_secs_f32();
                frame.shaders.push(ShaderDraw {
                    uid: p.uid,
                    compiled: compiled.clone(),
                    rect: [x, y, w, hgt],
                    time: elapsed,
                    frame: (elapsed * 60.0).floor(),
                });
            }
        }

        // Newly displayed output text fades in (active-grid rows at live
        // bottom only; history scrollback, alt screen and animations=off do
        // not fade).
        let fade_ms_cfg =
            if cfg.ui.animations && cfg.ui.text_fade && !st.text_fade_disabled_for_app(cfg) {
                cfg.ui.text_fade_ms
            } else {
                0
            };
        let fade_active =
            fade_ms_cfg > 0 && !alt && st.term.display_offset == 0 && st.scroll.target <= 0.01;
        if fade_active {
            let history_len = st.term.history.len();
            let grid = st.term.active_grid();
            let fade = &mut st.text_fade;
            let active_rows = visible.iter().filter_map(|vr| {
                if vr.abs >= history_len {
                    grid.get(vr.abs - history_len)
                        .map(|row| (vr.abs, row.cells.as_slice()))
                } else {
                    None
                }
            });
            fade.update(active_rows, now, fade_ms_cfg);
        } else {
            st.text_fade.reset();
        }
        let fade_drawing = fade_active && st.text_fade.is_active(now, fade_ms_cfg);

        let bold_brighten = cfg.behavior.bold_brightens;
        let cursor_abs_line = if alt {
            None
        } else {
            Some(h + st.term.cursor_row)
        };
        let sel_norm = st.selection.map(|s| s.normalized());

        for vr in &visible {
            let abs = vr.abs;
            let y = vr.y;
            let Some(row) = st.term.row_abs(abs) else {
                continue;
            };
            let row_cols = row.cells.len();
            let baseline_y = y + baseline_off;
            let line_matches: Vec<usize> = if st.search.open {
                st.search.line_indices(abs).to_vec()
            } else {
                Vec::new()
            };
            let mut run: Option<PendingRun> = None;

            for col in 0..row_cols {
                let cell = row.cells[col];
                let w = cell_width(&cell);
                if w == 0 {
                    continue;
                }
                let span = if w >= 2 { 2usize } else { 1usize };
                let x = pad_x + col as f32 * cw;
                let width = span as f32 * cw;

                let attrs = meta_attrs(cell.meta);
                let bold = attrs & A_BOLD != 0;
                let italic = attrs & A_ITALIC != 0;
                let dim = attrs & A_DIM != 0;
                let inverse = attrs & A_INVERSE != 0;
                let hidden = attrs & A_HIDDEN != 0;
                let blink = attrs & A_BLINK != 0;
                let blink_fast = attrs & A_BLINK_FAST != 0;
                let blink_factor = if !blink {
                    1.0
                } else if cfg.ui.text_blink_fade {
                    st.text_blink_alpha(now, blink_fast)
                } else if if blink_fast {
                    text_blink_fast
                } else {
                    text_blink_slow
                } {
                    1.0
                } else {
                    0.0
                };
                let superscript = attrs & A_SUPERSCRIPT != 0;
                let subscript = attrs & A_SUBSCRIPT != 0;
                let strike = attrs & A_STRIKE != 0;
                let overline = attrs & A_OVERLINE != 0;
                let ul_style = underline_style(cell.meta);

                let fade_a = if fade_drawing {
                    st.text_fade.alpha(abs, col, now, fade_ms_cfg as f32)
                } else {
                    1.0
                };
                let (mut fg, mut bg) = resolve_cell_colors(
                    cell.fg,
                    cell.bg,
                    &theme,
                    def_fg,
                    def_bg,
                    bold,
                    bold_brighten,
                );
                if inverse {
                    std::mem::swap(&mut fg, &mut bg);
                }

                // Selection highlight (inclusive cell columns, expanded wides).
                let mut is_selected = false;
                if let Some((a, b)) = sel_norm {
                    if abs >= a.line && abs <= b.line {
                        let start = if abs == a.line { a.col } else { 0 };
                        let end = if abs == b.line { b.col } else { row_cols - 1 };
                        let cell_end = col + span - 1;
                        if col <= end && cell_end >= start {
                            is_selected = true;
                            bg = theme.selection_bg;
                            fg = theme.selection_fg;
                        }
                    }
                }
                let _ = is_selected;

                // Search highlights (current match wins).
                for &mi in &line_matches {
                    if let Some(m) = st.search.matches.get(mi) {
                        if m.line == abs && col < m.end_col && col + span > m.start_col {
                            if st.search.current == Some(mi) {
                                bg = theme.current_match_bg;
                                fg = theme.current_match_fg;
                            } else {
                                bg = theme.match_bg;
                                fg = theme.match_fg;
                            }
                            break;
                        }
                    }
                }

                // Block cursor inverts the cell.
                let is_cursor_cell = cursor_override_col == Some(col)
                    && cursor_abs_line == Some(abs)
                    && col == st.term.cursor_col;
                if is_cursor_cell {
                    bg = theme.cursor;
                    fg = theme.cursor_text;
                }

                // Cell background.
                if bg != def_bg {
                    let bg_a = if is_cursor_cell { 1.0 } else { fade_a };
                    frame
                        .ui_bg
                        .push(UiInstance::rect(x, y, width, ch, lin_rgba(bg, bg_a)));
                }

                if hidden || blink_factor <= 0.001 {
                    flush_run(
                        &mut st.renderer,
                        &mut st.font,
                        &mut frame.glyphs,
                        &mut frame.glyphs_shadow,
                        &mut run,
                        pad_x,
                        cw,
                        shadow_off,
                    );
                    continue;
                }

                let script_shift = if superscript {
                    -(st.font.px * 0.35).round()
                } else if subscript {
                    (st.font.px * 0.28).round()
                } else {
                    0.0
                };
                let cell_baseline = baseline_y + script_shift;

                let vis_a = fade_a * blink_factor;
                let fg_alpha = (if dim { 0.62 } else { 1.0 }) * vis_a;
                let fg_lin = lin_rgba(fg, fg_alpha);
                let shadow_color = text_shadow_color(bold, fg_lin, vis_a, text_shadow);
                let ul_thickness = st.font.underline_thickness;
                let ul_y = baseline_y + st.font.underline_offset;
                let ul_base_rgb = row.ul_color(col).unwrap_or(fg);
                let ul_lin = lin_rgba(ul_base_rgb, fg_alpha);

                let grapheme = row.grapheme(col);
                let is_block = grapheme.is_none() && is_block_element(cell.ch);
                let mut drawn_box = false;
                if is_block {
                    // Block elements are drawn as crisp pixel-aligned rectangles
                    // in the foreground stage so they tile without row gaps.
                    flush_run(
                        &mut st.renderer,
                        &mut st.font,
                        &mut frame.glyphs,
                        &mut frame.glyphs_shadow,
                        &mut run,
                        pad_x,
                        cw,
                        shadow_off,
                    );
                    if let Some(sc) = shadow_color {
                        emit_block_element(
                            cell.ch,
                            x.round() + shadow_px.0,
                            y.round() + shadow_px.1,
                            width.round(),
                            ch.round(),
                            sc,
                            &mut frame.term_fg,
                        );
                    }
                    emit_block_element(
                        cell.ch,
                        x.round(),
                        y.round(),
                        width.round(),
                        ch.round(),
                        fg_lin,
                        &mut frame.term_fg,
                    );
                } else if grapheme.is_none() && is_box_drawing(cell.ch) {
                    // Box-drawing lines/corners are drawn procedurally so
                    // vertical strokes reach the cell edges and consecutive
                    // rows never show a seam. Unsupported glyphs (diagonals)
                    // fall back to the font below.
                    flush_run(
                        &mut st.renderer,
                        &mut st.font,
                        &mut frame.glyphs,
                        &mut frame.glyphs_shadow,
                        &mut run,
                        pad_x,
                        cw,
                        shadow_off,
                    );
                    if let Some(sc) = shadow_color {
                        let _ = emit_box_drawing(
                            cell.ch,
                            x.round() + shadow_px.0,
                            y.round() + shadow_px.1,
                            width.round(),
                            ch.round(),
                            sc,
                            &mut frame.term_fg,
                        );
                    }
                    drawn_box = emit_box_drawing(
                        cell.ch,
                        x.round(),
                        y.round(),
                        width.round(),
                        ch.round(),
                        fg_lin,
                        &mut frame.term_fg,
                    );
                }

                // Text decorations.
                if ul_style != UNDERLINE_NONE {
                    push_underline(
                        &mut frame.term_fg,
                        ul_style,
                        x,
                        width,
                        ul_y,
                        ul_thickness,
                        ul_lin,
                    );
                }
                if strike {
                    frame.term_fg.push(UiInstance::rounded(
                        x,
                        baseline_y - st.font.strike_offset,
                        width,
                        ul_thickness,
                        ul_thickness * 0.5,
                        fg_lin,
                    ));
                }
                if overline {
                    let oy = y + (1.6 * scale).clamp(1.0, 3.0);
                    frame.term_fg.push(UiInstance::rounded(
                        x,
                        oy,
                        width,
                        ul_thickness,
                        ul_thickness * 0.5,
                        fg_lin,
                    ));
                }
                // Hovered link underline: wavy line in the same colour as the
                // link text.
                if let Some(hv) = &st.hover_url {
                    if hv.line == abs && col < hv.end_col && col + span > hv.start_col {
                        push_underline(
                            &mut frame.term_fg,
                            UNDERLINE_CURLY,
                            x,
                            width,
                            ul_y,
                            (ul_thickness + 0.2).max(1.1),
                            fg_lin,
                        );
                    }
                }

                // Glyph run assembly (procedural blocks / box drawing were
                // already drawn above).
                if is_block || drawn_box {
                    continue;
                }
                let text: String = match grapheme {
                    Some(g) => g.to_string(),
                    None => {
                        let mut buf = [0u8; 4];
                        cell.ch.encode_utf8(&mut buf).to_string()
                    }
                };
                let base_ch = text.chars().next().unwrap_or(cell.ch);
                let sel = st.font.select_font(base_ch, bold, italic);

                let shadow = shadow_color;
                let same_run = match &run {
                    Some(r) => {
                        r.sel == sel
                            && r.color == fg_lin
                            && r.shadow == shadow
                            && r.baseline_y == cell_baseline
                    }
                    None => false,
                };
                if !same_run {
                    flush_run(
                        &mut st.renderer,
                        &mut st.font,
                        &mut frame.glyphs,
                        &mut frame.glyphs_shadow,
                        &mut run,
                        pad_x,
                        cw,
                        shadow_off,
                    );
                    run = Some(PendingRun {
                        text: String::new(),
                        cells: 0,
                        start_col: col,
                        sel,
                        color: fg_lin,
                        shadow,
                        baseline_y: cell_baseline,
                    });
                }
                if let Some(r) = run.as_mut() {
                    r.text.push_str(&text);
                    r.cells += span;
                }
            }
            flush_run(
                &mut st.renderer,
                &mut st.font,
                &mut frame.glyphs,
                &mut frame.glyphs_shadow,
                &mut run,
                pad_x,
                cw,
                shadow_off,
            );
        }

        // ---- Cursor quad (bar/underline, or a moving/stretched block) ----
        if cursor_visible_now {
            let skip = cursor_override_col.is_some() && shape == CursorShape::Block && settled;
            if !skip {
                let base_alpha = if shape == CursorShape::Block && !settled {
                    0.62
                } else {
                    1.0
                };
                let alpha = base_alpha * blink_alpha;
                frame.cursor.push(CursorInstance::new(
                    draw_corners,
                    lin_rgba(theme.cursor, alpha),
                ));
            }
        }

        // ---- Cursor VFX (Neovide-style highlight pulses and particles) ---
        if cursor_visible_now && !cfg.cursor.vfx.is_empty() {
            render_cursor_vfx(
                st, cfg, &theme, frame, pad_x, pad_y, cw, ch, v_off, vp_w, vp_h,
            );
        }

        // ---- Scrollbar overlay ------------------------------------------
        if cfg.ui.scrollbar
            && !alt
            && h > 0
            && st.scrollbar_alpha > 0.001
            && !st.term.modes.reverse_video
        {
            let total = (h + rows) as f32;
            let rows_f = rows as f32;
            let pad = 3.0 * scale;
            let track_top = pad_y + pad;
            let track_h = (vp_h - 2.0 * pad).max(20.0);
            let thumb_h = (track_h * (rows_f / total)).clamp(26.0 * scale, track_h);
            let max_off = h as f32;
            let pos = if max_off > 0.0 {
                (st.scroll.visual.clamp(0.0, max_off) / max_off).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_y = track_top + (1.0 - pos) * (track_h - thumb_h);
            let thumb_w = (4.0 * scale).max(3.0);
            let tx = vp_right - thumb_w - 1.5 * scale;
            let col = mix_linear(theme.muted, theme.foreground, 0.55);
            frame.ui_fg.push(UiInstance::rounded(
                tx,
                thumb_y,
                thumb_w,
                thumb_h,
                thumb_w * 0.5,
                lin_rgba(col, st.scrollbar_alpha * 0.72),
            ));
        }

        // ---- Overlays: IME preedit, find bar, context menu --------------
        if !st.ime_preedit.is_empty() && !st.search.open {
            render_preedit_overlay(st, cfg, frame, cursor_px_x, cursor_px_y, v_off);
        }
        render_search_overlay(st, cfg, frame, now);
        render_menu_overlay(st, cfg, frame);

        // Remember the blink phases actually drawn so the event loop can
        // trigger a redraw at the next blink boundary.
        st.last_cursor_phase = blink_on;
        st.last_search_phase = if st.search.open {
            st.search_caret_visible(cfg, now)
        } else {
            true
        };
        if draw_chrome && st.titlebar_h > 0.0 {
            draw_custom_titlebar(st, cfg, frame);
        }

        true
    }
}

/// Draw the client-side Windows 10 Acrylic titlebar into the full-window
/// overlay buffers (`cube_ui`/`cube_glyphs` are rendered after the scene pass
/// and are not clipped by the terminal grid scissor).
pub(super) fn draw_custom_titlebar(st: &mut State, cfg: &Config, frame: &mut Frame) {
    let h = st.titlebar_h;
    if h <= 0.0 {
        return;
    }
    let w = st.renderer.size().0 as f32;
    let scale = st.scale_factor.clamp(0.75, 2.5);
    let theme = st.term.theme.clone();

    frame
        .cube_ui
        .push(UiInstance::rect(0.0, 0.0, w, h, lin_rgba(0x000000, 0.22)));
    frame.cube_ui.push(UiInstance::rect(
        0.0,
        h - 1.0,
        w,
        1.0,
        lin_rgba(theme.overlay_border, 0.55),
    ));

    let bw = (46.0 * scale).min(w / 4.0);
    for i in 0..3u8 {
        if st.titlebar_hover == Some(i) {
            let x = w - (3.0 - i as f32) * bw;
            let col = if i == 2 {
                lin_rgba(0xe06c75, 0.82)
            } else {
                lin_rgba(0xffffff, 0.13)
            };
            frame.cube_ui.push(UiInstance::rect(x, 0.0, bw, h, col));
        }
    }

    let ch = st.font.cell_h;
    let baseline = (h - ch) * 0.5 + st.font.baseline;
    let glyphs = ["─", "□", "×"];
    for (i, g) in glyphs.iter().enumerate() {
        let region_x = w - (3.0 - i as f32) * bw;
        let gw = ui_text_width(&st.font, g);
        let col = if st.titlebar_hover == Some(i as u8) && i == 2 {
            lin_rgba(0xffffff, 0.98)
        } else {
            lin_rgba(theme.foreground, 0.86)
        };
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.cube_glyphs,
            region_x + (bw - gw) * 0.5,
            baseline,
            g,
            col,
            false,
            false,
        );
    }

    let title = if st.last_title.is_empty() {
        cfg.window.title.clone()
    } else {
        st.last_title.clone()
    };
    let max_w = (w - 3.0 * bw - 24.0 * scale).max(0.0);
    let max_cells = (max_w / st.font.cell_w.max(1.0)).floor() as usize;
    if max_cells >= 2 {
        let text = super::cube::truncate_cells(&title, max_cells);
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.cube_glyphs,
            14.0 * scale,
            baseline,
            &text,
            lin_rgba(theme.foreground, 0.84),
            false,
            false,
        );
    }
}

/// Draw Neovide-style particle VFX into the overlay layer (above terminal
/// text and the cursor, below panels/menus). All shapes use the edge-faded
/// effect modes so they melt smoothly into the terminal grid boundary instead
/// of being cut by the scissor rectangle, and they never leak outside the grid.
#[allow(clippy::too_many_arguments)]
fn render_cursor_vfx(
    st: &State,
    cfg: &Config,
    theme: &crate::theme::Theme,
    frame: &mut Frame,
    pad_x: f32,
    pad_y: f32,
    cw: f32,
    ch: f32,
    v_off: f32,
    vp_w: f32,
    vp_h: f32,
) {
    let opacity = cfg.cursor.vfx_opacity.clamp(0.0, 1.0);
    if opacity <= 0.001 {
        return;
    }
    let edge_fade = (cw * 1.5).clamp(6.0, 16.0);
    let scroll_px = v_off * ch;
    let gx0 = pad_x - 32.0;
    let gy0 = pad_y - 32.0;
    let gx1 = pad_x + vp_w + 32.0;
    let gy1 = pad_y + vp_h + 32.0;

    // Particle trails (railgun / torpedo / pixiedust). Neovide scales size and
    // opacity by `remaining_life / vfx_particle_lifetime`.
    let base_life = cfg.cursor.vfx_particle_lifetime;
    if base_life > 0.0 {
        for p in st.vfx.particles() {
            let frac = (p.life / base_life).clamp(0.0, 1.0);
            let alpha = frac * opacity;
            if alpha <= 0.003 {
                continue;
            }
            let x = pad_x + p.pos[0];
            let y = pad_y + p.pos[1] + scroll_px;
            if x < gx0 || x > gx1 || y < gy0 || y > gy1 {
                continue;
            }
            let color = lin_rgba(theme.cursor, alpha);
            match p.kind {
                super::vfx::ParticleKind::Railgun | super::vfx::ParticleKind::Torpedo => {
                    let diameter = cw * 0.5 * frac;
                    if diameter > 0.2 {
                        frame.term_fg.push(UiInstance::fx_border(
                            x - diameter * 0.5,
                            y - diameter * 0.5,
                            diameter,
                            diameter,
                            diameter * 0.5,
                            (ch * 0.2).max(1.0),
                            color,
                            edge_fade,
                        ));
                    }
                }
                super::vfx::ParticleKind::Pixiedust => {
                    let size = (cw * 0.2).max(1.2);
                    frame.term_fg.push(UiInstance::fx_rounded(
                        x - size * 0.5,
                        y - size * 0.5,
                        size,
                        size,
                        0.0,
                        color,
                        edge_fade,
                    ));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_cell_colors(
    fg_packed: u32,
    bg_packed: u32,
    theme: &Theme,
    def_fg: u32,
    def_bg: u32,
    bold: bool,
    bold_brighten: bool,
) -> (u32, u32) {
    let fg = match fg_packed {
        COLOR_DEFAULT_FG => def_fg,
        COLOR_DEFAULT_BG => def_bg,
        _ => theme.resolve_fg(fg_packed, bold, bold_brighten),
    };
    let bg = match bg_packed {
        COLOR_DEFAULT_BG => def_bg,
        COLOR_DEFAULT_FG => def_fg,
        _ => theme.resolve_bg(bg_packed),
    };
    (fg, bg)
}

pub(super) fn ui_text_width(font: &FontEngine, text: &str) -> f32 {
    text.chars()
        .map(|c| crate::term::char_cell_width(c) as usize as f32 * font.cell_w)
        .sum()
}

fn render_preedit_overlay(
    st: &mut State,
    cfg: &Config,
    frame: &mut Frame,
    cursor_px_x: f32,
    cursor_px_y: f32,
    v_off: f32,
) {
    let _ = (cfg, v_off);
    let theme = st.term.theme.clone();
    let cw = st.font.cell_w;
    let ch = st.font.cell_h;
    let scale = (cw / 8.0).clamp(0.7, 2.4);
    let text = st.ime_preedit.clone();
    if text.is_empty() {
        return;
    }
    let text_w = ui_text_width(&st.font, &text);
    let pad = (3.0 * scale).max(2.0);
    let vp_x = st.pad_x;
    let vp_w = st.term.cols as f32 * cw;
    let panel_h = ch;
    let panel_w = (text_w + 2.0 * pad).min((vp_w - 4.0).max(cw));
    // Render the composition inline on the cursor's own terminal row (inside
    // the grid). The IME candidate window is anchored below this row, so it no
    // longer covers the pinyin/preedit text.
    let x = cursor_px_x.min(vp_x + vp_w - panel_w - 2.0).max(vp_x + 2.0);
    let y = cursor_px_y;
    let inset = (0.5 * scale).max(0.5);
    frame.ui_fg.push(UiInstance::rounded(
        x,
        y + inset,
        panel_w,
        panel_h - 2.0 * inset,
        2.0 * scale,
        lin_rgba(theme.overlay_surface, 0.97),
    ));
    frame.ui_fg.push(UiInstance::border(
        x,
        y + inset,
        panel_w,
        panel_h - 2.0 * inset,
        2.0 * scale,
        (1.2 * scale).max(1.0),
        lin_rgba(theme.accent, 0.9),
    ));
    let baseline = y + st.font.baseline;
    let color = lin_rgba(theme.foreground, 0.98);
    st.renderer.push_ui_text(
        &mut st.font,
        &mut frame.glyphs_ui,
        x + pad,
        baseline,
        &text,
        color,
        false,
        false,
    );
    // Thin accent caret at the end of the composition.
    let caret_x = (x + pad + text_w).min(x + panel_w - pad);
    frame.ui_fg.push(UiInstance::rounded(
        caret_x,
        y + 3.0 * scale,
        (1.5 * scale).max(1.2),
        panel_h - 6.0 * scale,
        0.8 * scale,
        lin_rgba(theme.accent, 0.95),
    ));
}

/// Scale newly appended overlay UI quads and glyphs around `anchor` for the
/// elastic pop-in effect.
fn scale_overlay_range(
    frame: &mut Frame,
    ui_start: usize,
    glyph_start: usize,
    anchor: [f32; 2],
    scale: f32,
) {
    if (scale - 1.0).abs() < 1e-4 {
        return;
    }
    for inst in &mut frame.ui_fg[ui_start..] {
        let [x, y, w, h] = inst.rect;
        inst.rect = [
            anchor[0] + (x - anchor[0]) * scale,
            anchor[1] + (y - anchor[1]) * scale,
            w * scale,
            h * scale,
        ];
    }
    for glyph in &mut frame.glyphs_ui[glyph_start..] {
        let [x, y, w, h] = glyph.rect;
        glyph.rect = [
            anchor[0] + (x - anchor[0]) * scale,
            anchor[1] + (y - anchor[1]) * scale,
            w * scale,
            h * scale,
        ];
    }
}

fn render_search_overlay(st: &mut State, cfg: &Config, frame: &mut Frame, now: Instant) {
    if !st.search.open {
        st.search_hits = SearchHits::default();
        return;
    }
    let ui_start = frame.ui_fg.len();
    let glyph_start = frame.glyphs_ui.len();
    let anim = if cfg.ui.animations {
        super::anim::progress_out(st.search_anim, cfg.ui.spring_animations)
    } else {
        1.0
    };
    let alpha = anim.clamp(0.0, 1.0);
    let theme = st.term.theme.clone();
    let cw = st.font.cell_w;
    let ch = st.font.cell_h;
    let pad_x = st.pad_x;
    let pad_y = st.pad_y;
    let vp_w = st.term.cols as f32 * cw;
    let scale = (cw / 8.0).clamp(0.7, 2.4);
    let slide_amp = if cfg.ui.spring_animations { 14.0 } else { 8.0 } * scale;
    let margin = 10.0 * scale;
    let bar_w = (cw * 50.0 + 18.0 * scale)
        .max(420.0 * scale)
        .min((vp_w - 2.0 * margin).max(180.0));
    let bar_h = (ch + 14.0 * scale).max(34.0 * scale);
    let bx = pad_x + vp_w - bar_w - margin;
    let by = pad_y + margin - (1.0 - anim) * slide_amp;
    let radius = 9.0 * scale;

    st.search_hits.bar = [bx, by, bar_w, bar_h];

    // Panel with a compact soft shadow (was a huge 18px halo).
    frame.ui_fg.push(UiInstance::glow(
        bx,
        by + 1.0 * scale,
        bar_w,
        bar_h,
        radius,
        lin_rgba(0x000000, 0.28 * alpha),
        5.0 * scale,
    ));
    frame.ui_fg.push(UiInstance::rounded(
        bx,
        by,
        bar_w,
        bar_h,
        radius,
        lin_rgba(theme.overlay_surface, 0.985 * alpha),
    ));
    frame.ui_fg.push(UiInstance::border(
        bx,
        by,
        bar_w,
        bar_h,
        radius,
        1.2 * scale,
        lin_rgba(theme.overlay_border, 0.9 * alpha),
    ));

    // Buttons.
    let btn = (bar_h - 9.0 * scale).clamp(20.0 * scale, 28.0 * scale);
    let btn_y = by + (bar_h - btn) * 0.5;
    let close_x = bx + bar_w - 6.0 * scale - btn;
    let next_x = close_x - btn - 2.0 * scale;
    let prev_x = next_x - btn - 2.0 * scale;
    st.search_hits.close = [close_x, btn_y, btn, btn];
    st.search_hits.next = [next_x, btn_y, btn, btn];
    st.search_hits.prev = [prev_x, btn_y, btn, btn];

    let buttons: [(SearchHover, [f32; 4], &str); 3] = [
        (SearchHover::Prev, st.search_hits.prev, "↑"),
        (SearchHover::Next, st.search_hits.next, "↓"),
        (SearchHover::Close, st.search_hits.close, "×"),
    ];
    let text_mid_y = by + (bar_h - ch) * 0.5 + st.font.baseline;
    for (kind, rect, glyph) in buttons {
        let hovered = st.search_hover == kind && alpha > 0.05;
        if hovered {
            frame.ui_fg.push(UiInstance::rounded(
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                6.0 * scale,
                lin_rgba(theme.accent, 0.22 * alpha),
            ));
        }
        let gw = ui_text_width(&st.font, glyph);
        let gx = rect[0] + (rect[2] - gw) * 0.5;
        let color = if hovered {
            lin_rgba(theme.accent, 0.98 * alpha)
        } else {
            lin_rgba(theme.foreground, 0.82 * alpha)
        };
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            gx,
            text_mid_y,
            glyph,
            color,
            false,
            false,
        );
    }

    // Filter/mode toggles: regex, case sensitivity, whole word, OSC 133 scope.
    let toggle_h = (ch + 5.0 * scale).max(22.0 * scale);
    let toggle_y = by + (bar_h - toggle_h) * 0.5;
    let toggles: [(SearchHover, &str, bool); 4] = [
        (SearchHover::Regex, ".*", st.search.regex),
        (SearchHover::Case, "Aa", st.search.case_sensitive),
        (SearchHover::WholeWord, "W", st.search.whole_word),
        (SearchHover::Scope, st.search.scope.label(), true),
    ];
    let mut toggle_x = bx + 13.0 * scale;
    for (kind, label, active) in toggles {
        let tw = ui_text_width(&st.font, label) + 9.0 * scale;
        let rect = [toggle_x, toggle_y, tw, toggle_h];
        match kind {
            SearchHover::Regex => st.search_hits.regex = rect,
            SearchHover::Case => st.search_hits.case = rect,
            SearchHover::WholeWord => st.search_hits.whole_word = rect,
            _ => st.search_hits.scope = rect,
        }
        let hovered = st.search_hover == kind && alpha > 0.05;
        if active || hovered {
            let bg_alpha = if active { 0.30 } else { 0.20 };
            frame.ui_fg.push(UiInstance::rounded(
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                6.0 * scale,
                lin_rgba(theme.accent, bg_alpha * alpha),
            ));
        }
        let color = if active {
            lin_rgba(theme.accent, 0.98 * alpha)
        } else if hovered {
            lin_rgba(theme.foreground, 0.95 * alpha)
        } else {
            lin_rgba(theme.muted, 0.88 * alpha)
        };
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            rect[0] + 4.5 * scale,
            text_mid_y,
            label,
            color,
            false,
            false,
        );
        toggle_x += tw + 3.0 * scale;
    }

    // Result counter.
    let status = st.search.status_text();
    let status_w = ui_text_width(&st.font, &status);
    let status_right = prev_x - 8.0 * scale;
    let status_x = status_right - status_w;
    if !status.is_empty() {
        let color = if st.search.regex_error {
            lin_rgba(theme.match_bg, 0.95 * alpha)
        } else if st.search.matches.is_empty() {
            lin_rgba(theme.muted, 0.9 * alpha)
        } else {
            lin_rgba(theme.accent, 0.95 * alpha)
        };
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            status_x,
            text_mid_y,
            &status,
            color,
            false,
            false,
        );
    }

    // Query field.
    let field_x = toggle_x + 4.0 * scale;
    let field_right = if status.is_empty() {
        prev_x - 8.0 * scale
    } else {
        status_x - 8.0 * scale
    };
    let field_w = (field_right - field_x).max(24.0);

    let has_text = !st.search.query.is_empty() || !st.search.preedit.is_empty();
    if !has_text {
        let ph = if st.search.regex {
            "正则查找…"
        } else {
            "查找…"
        };
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            field_x,
            text_mid_y,
            ph,
            lin_rgba(theme.muted, 0.78 * alpha),
            false,
            false,
        );
    } else {
        // Build the full string: before caret + preedit + after caret.
        let q = st.search.query.clone();
        let cur = st.search.cursor.min(q.len());
        let mut adjusted = cur;
        while adjusted > 0 && !q.is_char_boundary(adjusted) {
            adjusted -= 1;
        }
        let pre = &q[..adjusted];
        let post = &q[adjusted..];
        let preedit = st.search.preedit.clone();

        let mut chars: Vec<char> = Vec::new();
        let mut widths: Vec<f32> = Vec::new();
        let push = |c: char, chars: &mut Vec<char>, widths: &mut Vec<f32>| {
            chars.push(c);
            widths.push((crate::term::char_cell_width(c) as f32 * cw).max(0.0));
        };
        for c in pre.chars() {
            push(c, &mut chars, &mut widths);
        }
        let pre_chars = chars.len();
        for c in preedit.chars() {
            push(c, &mut chars, &mut widths);
        }
        let preedit_end_chars = chars.len();
        for c in post.chars() {
            push(c, &mut chars, &mut widths);
        }
        let caret_idx = preedit_end_chars;

        // Scroll horizontally so the caret is visible; trim on the right so
        // text never bleeds past the search field.
        let mut start = 0usize;
        loop {
            let w: f32 = widths[start..caret_idx.min(widths.len())].iter().sum();
            if w <= field_w - cw * 0.5 || start >= caret_idx {
                break;
            }
            start += 1;
        }
        let mut end = chars.len();
        while end > caret_idx.max(start) {
            let w: f32 = widths[start..end].iter().sum();
            if w <= field_w {
                break;
            }
            end -= 1;
        }
        let vis: String = chars[start..end].iter().collect();
        let text_color = lin_rgba(theme.foreground, 0.98 * alpha);
        if !vis.is_empty() {
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.glyphs_ui,
                field_x,
                text_mid_y,
                &vis,
                text_color,
                false,
                false,
            );
        }
        // Preedit underline.
        if pre_chars < preedit_end_chars && pre_chars < end && preedit_end_chars > start {
            let a = pre_chars.max(start);
            let b = preedit_end_chars.min(end);
            let x0: f32 = widths[start..a].iter().sum();
            let w: f32 = widths[a..b].iter().sum();
            frame.ui_fg.push(UiInstance::rounded(
                field_x + x0,
                by + bar_h - 8.0 * scale,
                w.max(cw * 0.5),
                (1.8 * scale).max(1.0),
                1.0,
                lin_rgba(theme.accent, 0.9 * alpha),
            ));
        }
        // Caret.
        if st.search_caret_visible(cfg, now) || !st.search.preedit.is_empty() {
            let prefix_w: f32 = if caret_idx >= start {
                widths[start..caret_idx.min(end)].iter().sum()
            } else {
                0.0
            };
            let caret_x = (field_x + prefix_w).min(field_right - 1.0);
            let caret_h = (ch * 0.95).round();
            let caret_y = by + (bar_h - caret_h) * 0.5;
            frame.ui_fg.push(UiInstance::rounded(
                caret_x,
                caret_y,
                (1.7 * scale).max(1.1),
                caret_h,
                1.0,
                lin_rgba(theme.accent, 0.96 * alpha),
            ));
        }
    }
    if cfg.ui.spring_animations {
        let pop = 0.82 + 0.18 * anim;
        scale_overlay_range(
            frame,
            ui_start,
            glyph_start,
            [bx + bar_w * 0.5, by + bar_h * 0.5],
            pop,
        );
    }
}

fn render_menu_overlay(st: &mut State, cfg: &Config, frame: &mut Frame) {
    let Some(menu) = st.menu.as_mut() else {
        return;
    };
    let ui_start = frame.ui_fg.len();
    let glyph_start = frame.glyphs_ui.len();
    let anim = if cfg.ui.animations {
        super::anim::progress_out(st.menu_anim, cfg.ui.spring_animations)
    } else {
        1.0
    };
    let alpha = anim.clamp(0.0, 1.0);
    let theme = st.term.theme.clone();
    let cw = st.font.cell_w;
    let ch = st.font.cell_h;
    let scale = (cw / 8.0).clamp(0.7, 2.4);
    let vp_x = st.pad_x;
    let vp_y = st.pad_y;
    let vp_w = st.term.cols as f32 * cw;
    let vp_h = st.term.rows as f32 * ch;
    let item_h = (ch + 10.0 * scale).max(28.0 * scale);
    let pad = 6.0 * scale;
    let sep_h = 9.0 * scale;
    let menu_w = (cw * 31.0 + 16.0 * scale)
        .max(248.0 * scale)
        .min((vp_w - 12.0 * scale).max(180.0));
    let menu_h: f32 = menu
        .entries
        .iter()
        .map(|e| if e.action.is_some() { item_h } else { sep_h })
        .sum::<f32>()
        + 2.0 * pad;
    let margin = 6.0 * scale;
    let mut x = menu.anchor_x;
    let mut y = menu.anchor_y;
    if x + menu_w > vp_x + vp_w - margin {
        x = vp_x + vp_w - margin - menu_w;
    }
    x = x.max(vp_x + margin);
    if y + menu_h > vp_y + vp_h - margin {
        y = menu.anchor_y - menu_h;
    }
    y = y.clamp(
        vp_y + margin,
        (vp_y + vp_h - margin - menu_h).max(vp_y + margin),
    );
    let slide_y = if cfg.ui.spring_animations { 11.0 } else { 5.0 } * scale;
    let slide_x = if cfg.ui.spring_animations { 7.0 } else { 3.0 } * scale;
    y += (1.0 - anim) * slide_y;
    x += (1.0 - anim) * slide_x;
    let radius = 10.0 * scale;

    frame.ui_fg.push(UiInstance::glow(
        x,
        y + 1.0 * scale,
        menu_w,
        menu_h,
        radius,
        lin_rgba(0x000000, 0.28 * alpha),
        5.0 * scale,
    ));
    frame.ui_fg.push(UiInstance::rounded(
        x,
        y,
        menu_w,
        menu_h,
        radius,
        lin_rgba(theme.overlay_surface, 0.985 * alpha),
    ));
    frame.ui_fg.push(UiInstance::border(
        x,
        y,
        menu_w,
        menu_h,
        radius,
        1.2 * scale,
        lin_rgba(theme.overlay_border, 0.9 * alpha),
    ));

    let entries = menu.entries.clone();
    let hover = menu.hover;
    let mut rects: Vec<(f32, f32, f32, f32, usize)> = Vec::new();
    let mut cy = y + pad;
    for (idx, entry) in entries.iter().enumerate() {
        if entry.action.is_none() {
            frame.ui_fg.push(UiInstance::rect(
                x + 10.0 * scale,
                cy + sep_h * 0.5,
                menu_w - 20.0 * scale,
                1.0,
                lin_rgba(theme.overlay_border, 0.65 * alpha),
            ));
            cy += sep_h;
            continue;
        }
        let iy = cy;
        let active = hover == Some(idx) && entry.enabled;
        if active {
            frame.ui_fg.push(UiInstance::rounded(
                x + 6.0 * scale,
                iy + 1.0 * scale,
                menu_w - 12.0 * scale,
                item_h - 2.0 * scale,
                6.5 * scale,
                lin_rgba(theme.accent, 0.22 * alpha),
            ));
        }
        let col = if !entry.enabled {
            lin_rgba(theme.muted, 0.5 * alpha)
        } else if active {
            lin_rgba(theme.foreground, 1.0 * alpha)
        } else {
            lin_rgba(theme.foreground, 0.94 * alpha)
        };
        rects.push((x + 4.0 * scale, iy, menu_w - 8.0 * scale, item_h, idx));
        let baseline_y = iy + (item_h - ch) * 0.5 + st.font.baseline;
        if !entry.label.is_empty() {
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.glyphs_ui,
                x + 16.0 * scale,
                baseline_y,
                entry.label,
                col,
                false,
                false,
            );
        }
        if !entry.shortcut.is_empty() {
            let sw = ui_text_width(&st.font, &entry.shortcut);
            let sx = x + menu_w - 16.0 * scale - sw;
            let sc = if entry.enabled {
                lin_rgba(theme.muted, 0.92 * alpha)
            } else {
                lin_rgba(theme.muted, 0.4 * alpha)
            };
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.glyphs_ui,
                sx,
                baseline_y,
                &entry.shortcut,
                sc,
                false,
                false,
            );
        }
        cy += item_h;
    }
    menu.rects = rects;
    if cfg.ui.spring_animations {
        let pop = 0.84 + 0.16 * anim;
        scale_overlay_range(
            frame,
            ui_start,
            glyph_start,
            [x + menu_w * 0.5, y + menu_h * 0.5],
            pop,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::cursor::cursor_target_corners;
    use super::*;

    #[test]
    fn block_elements_fill_whole_cells() {
        let color = [1.0, 1.0, 1.0, 1.0];
        let mut ui = Vec::new();

        // Full block fills the exact cell rectangle (no line-gap).
        emit_block_element('\u{2588}', 16.0, 20.0, 8.0, 18.0, color, &mut ui);
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0].rect, [16.0, 20.0, 8.0, 18.0]);

        // Upper half covers exactly the top half of the cell height.
        ui.clear();
        emit_block_element('\u{2580}', 16.0, 20.0, 8.0, 18.0, color, &mut ui);
        assert_eq!(ui.len(), 1);
        assert_eq!(ui[0].rect, [16.0, 20.0, 8.0, 9.0]);

        // Vertical fractions snap to pixel rows and stay flush with the bottom.
        ui.clear();
        emit_block_element('\u{2581}', 0.0, 0.0, 8.0, 18.0, color, &mut ui);
        let r = ui[0].rect;
        assert_eq!(r[1] + r[3], 18.0);
        assert!(r[1] > 0.0);

        // Quadrant combinations decompose into flush pieces inside the cell.
        ui.clear();
        emit_block_element('\u{259F}', 0.0, 0.0, 8.0, 18.0, color, &mut ui);
        assert_eq!(ui.len(), 2);
        for inst in &ui {
            let [x, y, w, h] = inst.rect;
            assert!(x >= 0.0 && y >= 0.0 && x + w <= 8.0 && y + h <= 18.0);
        }
    }

    #[test]
    fn shade_blocks_stay_inside_the_cell() {
        let color = [1.0, 1.0, 1.0, 1.0];
        for ch in ['\u{2591}', '\u{2592}', '\u{2593}'] {
            let mut ui = Vec::new();
            emit_block_element(ch, 5.0, 7.0, 8.0, 18.0, color, &mut ui);
            assert!(!ui.is_empty());
            for inst in &ui {
                let [x, y, w, h] = inst.rect;
                assert!(x >= 5.0 && y >= 7.0 && x + w <= 13.0 && y + h <= 25.0);
                assert!(w > 0.0 && h > 0.0);
            }
        }
    }
    #[test]
    fn box_drawing_vertical_strokes_fill_the_cell_height() {
        let color = [1.0, 1.0, 1.0, 1.0];
        for ch in ['│', '┃', '║'] {
            let mut ui = Vec::new();
            assert!(emit_box_drawing(ch, 16.0, 20.0, 8.0, 18.0, color, &mut ui));
            let mut segs: Vec<(f32, f32)> = ui
                .iter()
                .map(|i| (i.rect[1], i.rect[1] + i.rect[3]))
                .collect();
            segs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let mut end = 20.0f32;
            for (a, b) in segs {
                assert!(a <= end + 1e-4, "{ch}: vertical gap at {a}");
                end = end.max(b);
            }
            assert_eq!(end, 38.0, "{ch}: must reach the bottom cell edge");
            for inst in &ui {
                let [x, y, w, h] = inst.rect;
                assert!(w > 0.0 && h > 0.0);
                assert!(x >= 16.0 && x + w <= 24.0);
                assert!(y >= 20.0 && y + h <= 38.0);
            }
        }
    }

    #[test]
    fn box_drawing_corners_crosses_and_rounded_are_supported() {
        let color = [1.0, 1.0, 1.0, 1.0];
        for ch in [
            '─', '━', '═', '┌', '┐', '└', '┘', '├', '┤', '┬', '┴', '┼', '╭', '╮', '╯', '╰', '╔',
            '╗', '╚', '╝', '╠', '╣', '╦', '╩', '╬', '┄', '┆', '╼', '╿',
        ] {
            let mut ui = Vec::new();
            assert!(
                emit_box_drawing(ch, 16.0, 20.0, 8.0, 18.0, color, &mut ui),
                "{ch}"
            );
            assert!(!ui.is_empty(), "{ch}");
            for inst in &ui {
                let [_, _, w, h] = inst.rect;
                assert!(w > 0.0 && h > 0.0);
            }
        }
        // Diagonals fall back to the font glyph.
        let mut ui = Vec::new();
        assert!(!emit_box_drawing(
            '╱', 16.0, 20.0, 8.0, 18.0, color, &mut ui
        ));
        assert!(ui.is_empty());
    }

    #[test]
    fn text_shadow_colors_follow_bold_rule() {
        let fg = [0.8f32, 0.2, 0.1, 0.9];
        // Disabled: no shadow.
        assert!(text_shadow_color(true, fg, 1.0, false).is_none());
        // Normal text: dark shadow (black RGB) with reduced alpha.
        let normal = text_shadow_color(false, fg, 1.0, true).unwrap();
        assert_eq!(normal[0..3], [0.0, 0.0, 0.0]);
        assert!((normal[3] - 0.55).abs() < 1e-5);
        assert!((text_shadow_color(false, fg, 0.5, true).unwrap()[3] - 0.275).abs() < 1e-5);
        // Bold text: shadow keeps the glyph hue at reduced brightness/alpha.
        let bold = text_shadow_color(true, fg, 1.0, true).unwrap();
        for i in 0..3 {
            assert!((bold[i] - fg[i] * 0.4).abs() < 1e-5);
        }
        assert!((bold[3] - 0.495).abs() < 1e-5);
    }

    #[test]
    fn cursor_corners_map_to_physical_pixels() {
        // Left-aligned vertical bar (Neovim ver25): 25% of cell width, full height.
        let corners = cursor_target_corners(CursorShape::Bar, 2, 3);
        let px = corners_to_pixels(&corners, 16.0, 14.0, 8.0, 18.0, 0.0);
        assert_eq!(px[0], [32.0, 68.0]);
        assert_eq!(px[1], [34.0, 68.0]);
        assert_eq!(px[2], [34.0, 86.0]);
        assert_eq!(px[3], [32.0, 86.0]);
        let (x0, y0, x1, y1) = corners_bounds(&px);
        assert_eq!((x0, y0, x1, y1), (32.0, 68.0, 34.0, 86.0));
        // Smooth-scroll fractional offset translates the quad vertically.
        let scrolled = corners_to_pixels(&corners, 16.0, 14.0, 8.0, 18.0, 0.5);
        assert_eq!(scrolled[0][1], 77.0);
    }
}
