//! Neovide-inspired cursor animation.
//!
//! The cursor is a convex quad whose four corners each follow their target via
//! a critically damped spring. When the cursor moves, corners aligned with the
//! movement direction are the "leading" corners and catch up faster, while the
//! trailing corners lag behind (`cursor.trail_size`), producing Neovide's
//! rubber-band cursor trail. Short horizontal hops (typing, one-cell motions)
//! use a quicker animation length, just like Neovide's
//! `cursor_short_animation_length`.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::VecDeque;
use web_time::Instant;

use crate::config::{Config, CursorBlinkStyle};
use crate::term::CursorShape;

/// Corner width of the vertical bar cursor as a fraction of the cell width
/// (Neovim's `ver25` / Neovide's vertical cursor).
const BAR_WIDTH: f32 = 0.25;
/// Height of the horizontal underline cursor as a fraction of the cell height.
const UNDERLINE_HEIGHT: f32 = 0.12;
/// Below this remaining offset (in cells) a corner snaps to its destination.
const CORNER_EPS: f32 = 0.0012;
/// Below this residual velocity (cells/s) a corner is considered at rest.
const VEL_EPS: f32 = 0.05;

/// Cursor blink pulse in `[0, 1]`: 1 = fully shown, 0 = trough.
///
/// `expand` and `smooth` use a cosine breathing curve with period
/// `2 * interval` (full at t=0, gone at t=interval, full again at 2*interval),
/// mirroring VS Code's cursor blinking animations. `blink` keeps the classic
/// hard on-for-interval / off-for-interval toggle.
pub fn blink_pulse(style: CursorBlinkStyle, elapsed_secs: f32, interval_secs: f32) -> f32 {
    let interval = interval_secs.max(0.05);
    let t = elapsed_secs.max(0.0);
    match style {
        CursorBlinkStyle::Blink => {
            if (t / interval) % 2.0 < 1.0 {
                1.0
            } else {
                0.0
            }
        }
        CursorBlinkStyle::Smooth | CursorBlinkStyle::Expand => {
            0.5 + 0.5 * (std::f32::consts::PI * t / interval).cos()
        }
    }
}

/// Corner offsets `[top-left, top-right, bottom-right, bottom-left]` in cell
/// units relative to the cell's top-left. Ordered clockwise in screen space
/// (which makes the quad's interior the positive side of every edge).
pub fn cursor_corner_offsets(shape: CursorShape) -> [[f32; 2]; 4] {
    match shape {
        CursorShape::Block => [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        CursorShape::Bar => [[0.0, 0.0], [BAR_WIDTH, 0.0], [BAR_WIDTH, 1.0], [0.0, 1.0]],
        CursorShape::Underline => {
            let top = 1.0 - UNDERLINE_HEIGHT;
            [[0.0, top], [1.0, top], [1.0, 1.0], [0.0, 1.0]]
        }
    }
}

/// Target corners of `shape` at grid cell `(col, row)`, in grid-cell units
/// relative to the top-left of the active grid.
pub fn cursor_target_corners(shape: CursorShape, col: usize, row: usize) -> [[f32; 2]; 4] {
    let offsets = cursor_corner_offsets(shape);
    let c = col as f32;
    let r = row as f32;
    [
        [c + offsets[0][0], r + offsets[0][1]],
        [c + offsets[1][0], r + offsets[1][1]],
        [c + offsets[2][0], r + offsets[2][1]],
        [c + offsets[3][0], r + offsets[3][1]],
    ]
}

/// Alignment of each corner with the travel direction, normalized to `[0, 1]`
/// across the four corners (1 = leading corner, 0 = trailing corner).
fn normalized_alignments(shape: CursorShape, dx: f32, dy: f32) -> Option<[f32; 4]> {
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 1e-6 {
        return None;
    }
    let travel = [dx / len, dy / len];
    let offsets = cursor_corner_offsets(shape);
    let mut align = [0.0f32; 4];
    for i in 0..4 {
        // Direction from the cell centre to this corner.
        let rx = offsets[i][0] - 0.5;
        let ry = offsets[i][1] - 0.5;
        let rl = (rx * rx + ry * ry).sqrt().max(1e-6);
        align[i] = (travel[0] * rx + travel[1] * ry) / rl;
    }
    let min = align.iter().copied().fold(f32::INFINITY, f32::min);
    let max = align.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let range = max - min;
    if !range.is_finite() || range < 1e-4 {
        return None;
    }
    Some([
        (align[0] - min) / range,
        (align[1] - min) / range,
        (align[2] - min) / range,
        (align[3] - min) / range,
    ])
}

#[derive(Debug, Clone, Copy, Default)]
struct CornerSpring {
    /// Remaining offset (in cells) from the corner's destination.
    ox: f32,
    oy: f32,
    /// Velocity of the offset, in cells/second.
    vx: f32,
    vy: f32,
    /// Spring settling time for this corner.
    duration: f32,
}

/// Optional fading afterimage snapshot of the cursor quad.
#[derive(Debug, Clone)]
pub struct CursorGhost {
    pub corners: [[f32; 2]; 4],
    pub born: Instant,
}

#[derive(Debug, Clone)]
pub struct CursorAnim {
    initialized: bool,
    corners: [[f32; 2]; 4],
    target_col: usize,
    target_row: usize,
    shape: CursorShape,
    springs: [CornerSpring; 4],
    settled: bool,
    ghosts: VecDeque<CursorGhost>,
}

impl CursorAnim {
    pub fn new() -> Self {
        Self {
            initialized: false,
            corners: [[0.0; 2]; 4],
            target_col: 0,
            target_row: 0,
            shape: CursorShape::Block,
            springs: [CornerSpring::default(); 4],
            settled: true,
            ghosts: VecDeque::new(),
        }
    }

    /// Forget the current animation and ghosts; the next update snaps the
    /// cursor straight to its target (used after resize / alt-screen switches /
    /// DPI changes).
    pub fn reset(&mut self) {
        self.initialized = false;
        self.corners = [[0.0; 2]; 4];
        self.springs = [CornerSpring::default(); 4];
        self.settled = true;
        self.ghosts.clear();
    }

    pub fn corners(&self) -> &[[f32; 2]; 4] {
        &self.corners
    }

    pub fn is_settled(&self) -> bool {
        self.settled
    }

    pub fn ghosts(&self) -> &VecDeque<CursorGhost> {
        &self.ghosts
    }

    /// Lifetime of optional ghost afterimages in seconds.
    pub fn ghost_life_secs(cfg: &Config) -> f32 {
        ((cfg.cursor.duration_ms as f32 * 2.5).max(220.0)) / 1000.0
    }

    /// Sync the cursor target with the terminal and advance the spring
    /// simulation by `dt` seconds. Returns true when the target cell or shape
    /// changed (callers reset the blink phase so the cursor is visible).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        dt: f32,
        now: Instant,
        col: usize,
        row: usize,
        shape: CursorShape,
        cfg: &Config,
        allow_ghosts: bool,
    ) -> bool {
        let tc = cursor_target_corners(shape, col, row);
        let smooth = cfg.cursor.smooth && cfg.cursor.duration_ms > 0;

        if !self.initialized {
            self.corners = tc;
            self.target_col = col;
            self.target_row = row;
            self.shape = shape;
            self.springs = [CornerSpring::default(); 4];
            self.settled = true;
            self.initialized = true;
            if !smooth {
                self.ghosts.clear();
            }
            return false;
        }

        let anchor_changed = self.target_col != col || self.target_row != row;
        let shape_changed = self.shape != shape;
        let changed = anchor_changed || shape_changed;

        if changed {
            if !smooth {
                self.corners = tc;
                self.target_col = col;
                self.target_row = row;
                self.shape = shape;
                self.springs = [CornerSpring::default(); 4];
                self.settled = true;
                self.ghosts.clear();
                return true;
            }

            let dx = col as f32 - self.target_col as f32;
            let dy = row as f32 - self.target_row as f32;

            // Optional discrete afterimage snapshots (off by default; the
            // Neovide-style trail comes from the corner springs below).
            if anchor_changed
                && allow_ghosts
                && cfg.cursor.trail
                && cfg.cursor.trail_length > 0
                && (dx != 0.0 || dy != 0.0)
            {
                self.ghosts.push_back(CursorGhost {
                    corners: self.corners,
                    born: now,
                });
                while self.ghosts.len() > cfg.cursor.trail_length {
                    self.ghosts.pop_front();
                }
            }

            let base = (cfg.cursor.duration_ms as f32 / 1000.0).max(0.001);
            let short = (cfg.cursor.short_duration_ms as f32 / 1000.0).clamp(0.0, base);
            // Neovide uses the short animation for hops of at most two cells
            // on the same row (typing, moving along a line).
            let is_short = dx.abs() <= 2.001 && dy.abs() <= 0.001 && (dx != 0.0 || dy != 0.0);
            let trail = cfg.cursor.trail && cfg.cursor.trail_size > 0.0;
            let alignments = if !is_short && trail {
                normalized_alignments(shape, dx, dy)
            } else {
                None
            };
            for i in 0..4 {
                let sp = &mut self.springs[i];
                sp.ox = tc[i][0] - self.corners[i][0];
                sp.oy = tc[i][1] - self.corners[i][1];
                sp.duration = if is_short {
                    short
                } else if let Some(al) = alignments {
                    let trail_size = cfg.cursor.trail_size.clamp(0.0, 1.0);
                    let leading = base * (1.0 - trail_size);
                    // Leading corners (alignment 1) get `leading`, trailing
                    // corners (alignment 0) get the full `base` duration.
                    base + (leading - base) * al[i]
                } else {
                    base
                };
            }
            self.target_col = col;
            self.target_row = row;
            self.shape = shape;
            self.settled = false;
        }

        if !self.settled {
            let mut active = false;
            for i in 0..4 {
                let sp = &mut self.springs[i];
                if sp.duration <= 0.0 {
                    sp.ox = 0.0;
                    sp.oy = 0.0;
                    sp.vx = 0.0;
                    sp.vy = 0.0;
                } else if dt > 0.0 {
                    let omega = 4.0 / sp.duration;
                    if cfg.ui.spring_animations {
                        // Under-damped spring in elastic mode: corners
                        // overshoot the destination slightly and bounce back.
                        let elastic_omega = 5.5 / sp.duration;
                        let (ox, vx) = super::anim::spring_step(
                            sp.ox,
                            sp.vx,
                            0.0,
                            elastic_omega,
                            super::anim::ELASTIC_ZETA,
                            dt,
                        );
                        let (oy, vy) = super::anim::spring_step(
                            sp.oy,
                            sp.vy,
                            0.0,
                            elastic_omega,
                            super::anim::ELASTIC_ZETA,
                            dt,
                        );
                        sp.ox = ox;
                        sp.vx = vx;
                        sp.oy = oy;
                        sp.vy = vy;
                    } else {
                        // Critically damped spring (zeta = 1), solved
                        // analytically. omega is chosen so the destination is
                        // reached within ~2% after `duration` seconds,
                        // mirroring Neovide.
                        let e = (-omega * dt).exp();
                        let ax = sp.ox;
                        let ay = sp.oy;
                        let bx = ax * omega + sp.vx;
                        let by = ay * omega + sp.vy;
                        sp.ox = (ax + bx * dt) * e;
                        sp.oy = (ay + by * dt) * e;
                        sp.vx = e * (-ax * omega - bx * dt * omega + bx);
                        sp.vy = e * (-ay * omega - by * dt * omega + by);
                    }
                    if sp.ox.abs() < CORNER_EPS
                        && sp.oy.abs() < CORNER_EPS
                        && sp.vx.abs() < VEL_EPS
                        && sp.vy.abs() < VEL_EPS
                    {
                        sp.ox = 0.0;
                        sp.oy = 0.0;
                        sp.vx = 0.0;
                        sp.vy = 0.0;
                    }
                }
                if sp.ox != 0.0 || sp.oy != 0.0 || sp.vx != 0.0 || sp.vy != 0.0 {
                    active = true;
                }
                self.corners[i] = [tc[i][0] - sp.ox, tc[i][1] - sp.oy];
            }
            if !active {
                self.corners = tc;
                self.settled = true;
            }
        } else {
            self.corners = tc;
        }

        // Expire ghosts.
        if !cfg.cursor.trail || cfg.cursor.trail_length == 0 || !smooth {
            self.ghosts.clear();
        } else {
            let life = Self::ghost_life_secs(cfg);
            while let Some(g) = self.ghosts.front() {
                if now.duration_since(g.born).as_secs_f32() >= life {
                    self.ghosts.pop_front();
                } else {
                    break;
                }
            }
        }

        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn blink_pulse_breathing_and_hard_blink() {
        use CursorBlinkStyle::{Blink, Expand, Smooth};
        // Expand/smooth: full at t=0, trough at t=interval, full again at 2T.
        for style in [Expand, Smooth] {
            assert!((blink_pulse(style, 0.0, 0.6) - 1.0).abs() < 1e-5);
            assert!(blink_pulse(style, 0.6, 0.6).abs() < 1e-5);
            assert!((blink_pulse(style, 1.2, 0.6) - 1.0).abs() < 1e-5);
            let mid = blink_pulse(style, 0.3, 0.6);
            assert!((mid - 0.5).abs() < 1e-5);
            // Smooth monotonic fall to the trough, then rise again.
            assert!(blink_pulse(style, 0.15, 0.6) > mid);
            assert!(blink_pulse(style, 0.45, 0.6) < mid);
        }
        // Hard blink: on for the first interval, off for the second.
        assert_eq!(blink_pulse(Blink, 0.0, 0.6), 1.0);
        assert_eq!(blink_pulse(Blink, 0.59, 0.6), 1.0);
        assert_eq!(blink_pulse(Blink, 0.6, 0.6), 0.0);
        assert_eq!(blink_pulse(Blink, 1.19, 0.6), 0.0);
        assert_eq!(blink_pulse(Blink, 1.2, 0.6), 1.0);
    }

    #[test]
    fn shape_geometry_matches_neovide_proportions() {
        // Block fills the whole cell.
        let block = cursor_corner_offsets(CursorShape::Block);
        assert_eq!(block[0], [0.0, 0.0]);
        assert_eq!(block[2], [1.0, 1.0]);
        // Vertical bar is 25% of the cell width, full line height, left-aligned.
        let bar = cursor_corner_offsets(CursorShape::Bar);
        assert_eq!(bar[0], [0.0, 0.0]);
        assert_eq!(bar[1], [0.25, 0.0]);
        assert_eq!(bar[2], [0.25, 1.0]);
        assert_eq!(bar[3], [0.0, 1.0]);
        // Underline hugs the bottom of the cell.
        let underline = cursor_corner_offsets(CursorShape::Underline);
        assert_eq!(underline[0][1], underline[1][1]);
        assert!(underline[0][1] > 0.8 && underline[3][1] == 1.0);
    }

    #[test]
    fn short_hop_uses_short_duration_and_long_hops_trail() {
        let mut cfg = Config::default();
        cfg.cursor.smooth = true;
        cfg.cursor.duration_ms = 150;
        cfg.cursor.short_duration_ms = 40;
        cfg.cursor.trail = true;
        cfg.cursor.trail_size = 1.0;
        let mut anim = CursorAnim::new();
        let now = Instant::now();
        anim.update(0.0, now, 5, 2, CursorShape::Block, &cfg, true);
        // A one-cell horizontal hop is "short": every corner uses 40 ms.
        anim.update(0.016, now, 6, 2, CursorShape::Block, &cfg, true);
        for sp in &anim.springs {
            assert!((sp.duration - 0.040).abs() < 1e-6, "dur={}", sp.duration);
        }
        // A three-cell hop is not short: with trail_size = 1 the leading
        // corners are instant (0 ms) and the trailing corners take 150 ms.
        anim.update(0.016, now, 9, 2, CursorShape::Block, &cfg, true);
        for sp in &anim.springs {
            assert!(
                sp.duration == 0.0 || (sp.duration - 0.150).abs() < 1e-6,
                "dur={}",
                sp.duration
            );
        }
        assert_eq!(anim.springs.iter().filter(|s| s.duration == 0.0).count(), 2);
    }

    #[test]
    fn corner_spring_reaches_target_and_trails() {
        let mut cfg = Config::default();
        cfg.cursor.smooth = true;
        cfg.cursor.duration_ms = 150;
        cfg.cursor.short_duration_ms = 40;
        cfg.cursor.trail = true;
        cfg.cursor.trail_size = 0.9;
        let mut anim = CursorAnim::new();
        let now = Instant::now();
        anim.update(0.0, now, 1, 1, CursorShape::Block, &cfg, true);
        assert!(anim.is_settled());
        // Move three cells right: right (leading) corners should be ahead of
        // left (trailing) corners during the motion.
        anim.update(0.016, now, 4, 1, CursorShape::Block, &cfg, true);
        assert!(!anim.is_settled());
        let c = *anim.corners();
        assert!(
            c[1][0] > c[0][0] + 0.5,
            "cursor stretches horizontally toward destination"
        );
        assert!(c[2][0] > c[3][0] + 0.5);
        // Simulate frames until settled.
        for _ in 0..400 {
            anim.update(0.016, now, 4, 1, CursorShape::Block, &cfg, true);
            if anim.is_settled() {
                break;
            }
        }
        assert!(anim.is_settled());
        let target = cursor_target_corners(CursorShape::Block, 4, 1);
        assert_eq!(*anim.corners(), target);
    }

    #[test]
    fn ghosts_are_optional_and_expire() {
        let mut cfg = Config::default();
        cfg.cursor.smooth = true;
        cfg.cursor.duration_ms = 100;
        cfg.cursor.trail = true;
        cfg.cursor.trail_length = 0;
        let mut anim = CursorAnim::new();
        let now = Instant::now();
        anim.update(0.0, now, 0, 0, CursorShape::Bar, &cfg, true);
        anim.update(0.016, now, 1, 0, CursorShape::Bar, &cfg, true);
        assert_eq!(
            anim.ghosts().len(),
            0,
            "ghost afterimages are off by default"
        );

        cfg.cursor.trail_length = 3;
        anim.update(0.016, now, 2, 0, CursorShape::Bar, &cfg, true);
        assert_eq!(anim.ghosts().len(), 1);
        let later = now + std::time::Duration::from_secs(2);
        anim.update(0.016, later, 2, 0, CursorShape::Bar, &cfg, true);
        assert_eq!(anim.ghosts().len(), 0, "old ghosts should expire");
    }
}
