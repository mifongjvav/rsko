//! KDE-style 3D cube tab switcher.
//!
//! Tabs are arranged on the side faces of a rotating prism (a real cube for
//! four tabs). Dragging rotates the cube; clicking a face switches to it;
//! `+` creates tabs and `×` closes them, all inside the cube page. A short
//! transient cube rotation is also played when switching with
//! Ctrl+Shift+Left/Right.

use std::time::Instant;

use winit::event::ElementState;
use winit::keyboard::{Key as WinitKey, NamedKey};

use super::render::ui_text_width;
use super::*;
use crate::renderer::{lin_rgba, CursorInstance, Frame, UiInstance};
use crate::term::cell::cell_width;
use crate::theme::linear_rgb;

const CUBE_CAM_D: f32 = 4.5;
const CUBE_CAM_F: f32 = 3.4;
const CUBE_HH: f32 = 0.62;
const CUBE_VIEW_TILT: f32 = 0.35;
const CUBE_TAU: f32 = std::f32::consts::TAU;

#[derive(Debug, Clone, Copy)]
pub struct CubeFaceHit {
    pub index: usize,
    pub corners: [[f32; 2]; 4],
}

#[derive(Debug, Clone)]
pub struct CubeDrag {
    pub start_x: f32,
    pub start_y: f32,
    pub last_x: f32,
    pub face: Option<usize>,
    pub moved: bool,
    pub dragging_tab: bool,
}

pub struct CubeState {
    pub open: bool,
    /// Open/close fade amount in [0, 1].
    pub anim: f32,
    /// Current yaw angle and angular velocity in radians.
    pub angle: f32,
    pub angle_vel: f32,
    pub target_angle: f32,
    /// Index into `App::tabs` currently facing the viewer in the cube.
    pub selected: usize,
    pub drag: Option<CubeDrag>,
    pub hover_close: Option<usize>,
    pub hover_face: Option<usize>,
    pub hover_plus: bool,
    pub face_hits: Vec<CubeFaceHit>,
    pub close_rects: Vec<(usize, [f32; 4])>,
    pub plus_rect: [f32; 4],
    pub pending_switch: Option<usize>,
    pub transient_switch: bool,
    pub last_tick: Instant,
    /// Dragged tab payload for cross-window / tear-off transfer (set while a
    /// tab face is dragged outside the source window).
    pub drag_outside: bool,
}

impl Default for CubeState {
    fn default() -> Self {
        Self {
            open: false,
            anim: 0.0,
            angle: CUBE_VIEW_TILT,
            angle_vel: 0.0,
            target_angle: CUBE_VIEW_TILT,
            selected: 0,
            drag: None,
            hover_close: None,
            hover_face: None,
            hover_plus: false,
            face_hits: Vec::new(),
            close_rects: Vec::new(),
            plus_rect: [0.0; 4],
            pending_switch: None,
            transient_switch: false,
            last_tick: Instant::now(),
            drag_outside: false,
        }
    }
}

impl CubeState {
    pub fn reset_for_open(&mut self, tabs_len: usize, active_idx: usize) {
        self.open = false;
        self.anim = 0.0;
        self.selected = active_idx.min(tabs_len.saturating_sub(1));
        self.angle = cube_target_angle(self.selected, tabs_len);
        self.target_angle = self.angle;
        self.angle_vel = 0.0;
        self.drag = None;
        self.pending_switch = None;
        self.transient_switch = false;
        self.drag_outside = false;
        self.hover_close = None;
        self.hover_face = None;
        self.hover_plus = false;
        self.last_tick = Instant::now();
    }
}

fn cube_step_halfwidth(count: usize) -> (f32, f32) {
    match count {
        0 | 1 => (CUBE_TAU, 1.0),
        2 => (std::f32::consts::PI, 1.0),
        n => (CUBE_TAU / n as f32, (std::f32::consts::PI / n as f32).tan()),
    }
}

fn cube_target_angle(idx: usize, count: usize) -> f32 {
    let (step, _) = cube_step_halfwidth(count);
    CUBE_VIEW_TILT - idx as f32 * step
}

fn nearest_angle(target: f32, current: f32) -> f32 {
    let mut t = target;
    while t - current > std::f32::consts::PI {
        t -= CUBE_TAU;
    }
    while current - t > std::f32::consts::PI {
        t += CUBE_TAU;
    }
    t
}

/// Project a point on a face plane (local x right, local y down, centered on
/// the face) to screen pixels.
fn cube_project(a: f32, lx: f32, ly: f32, cx: f32, cy: f32, unit: f32) -> ([f32; 2], f32) {
    let (sa, ca) = a.sin_cos();
    let wx = sa + ca * lx;
    let wz = -ca + sa * lx;
    let depth = (wz + CUBE_CAM_D).max(0.1);
    let k = unit * CUBE_CAM_F / depth;
    ([cx + k * wx, cy + k * ly], depth)
}

fn cube_face_corners(a: f32, hw: f32, cx: f32, cy: f32, unit: f32) -> ([[f32; 2]; 4], f32) {
    let pts = [
        (-hw, -CUBE_HH),
        (hw, -CUBE_HH),
        (hw, CUBE_HH),
        (-hw, CUBE_HH),
    ];
    let mut corners = [[0.0f32; 2]; 4];
    for (i, (lx, ly)) in pts.iter().enumerate() {
        corners[i] = cube_project(a, *lx, *ly, cx, cy, unit).0;
    }
    let (_, depth) = cube_project(a, 0.0, 0.0, cx, cy, unit);
    (corners, depth)
}

fn cube_local_quad(
    a: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    cx: f32,
    cy: f32,
    unit: f32,
) -> [[f32; 2]; 4] {
    [
        cube_project(a, x0, y0, cx, cy, unit).0,
        cube_project(a, x1, y0, cx, cy, unit).0,
        cube_project(a, x1, y1, cx, cy, unit).0,
        cube_project(a, x0, y1, cx, cy, unit).0,
    ]
}

fn point_in_quad(p: [f32; 2], q: &[[f32; 2]; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = q[i];
        let b = q[(i + 1) % 4];
        let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if cross.abs() > 1e-4 {
            let s = cross.signum();
            if sign == 0.0 {
                sign = s;
            } else if sign != s {
                return false;
            }
        }
    }
    true
}

fn rect_contains(rect: [f32; 4], x: f32, y: f32) -> bool {
    rect[2] > 0.0
        && rect[3] > 0.0
        && x >= rect[0]
        && x <= rect[0] + rect[2]
        && y >= rect[1]
        && y <= rect[1] + rect[3]
}

struct PreviewBar {
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    rgb: u32,
}

struct FaceData {
    title: String,
    bg: u32,
    fg: u32,
    accent: u32,
    active: bool,
    bars: Vec<PreviewBar>,
}

fn collect_preview(term: &Terminal) -> Vec<PreviewBar> {
    let grid = term.active_grid();
    let mut rows: Vec<&[crate::term::cell::Cell]> = Vec::new();
    for row in grid {
        let has_text = row
            .cells
            .iter()
            .any(|c| c.ch != ' ' && c.ch != '\0' && !c.ch.is_control());
        if has_text {
            rows.push(row.cells.as_slice());
            if rows.len() >= 5 {
                break;
            }
        }
    }
    let mut bars = Vec::new();
    for (slot, cells) in rows.iter().enumerate() {
        let max_cols = cells.len().min(48).max(1);
        let v0 = 0.39 + slot as f32 * 0.115;
        let vh = 0.065;
        let mut col = 0usize;
        while col < max_cols {
            let cell = cells[col];
            if cell.ch == ' ' || cell.ch == '\0' || cell.ch.is_control() {
                col += 1;
                continue;
            }
            let start = col;
            let mut fg = cell.fg;
            while col < max_cols {
                let c = cells[col];
                if c.ch == ' ' || c.ch == '\0' || c.ch.is_control() {
                    break;
                }
                let w = cell_width(&c).max(1) as usize;
                fg = c.fg;
                col = (col + w).min(max_cols);
                if cell_width(&c) == 0 {
                    col += 1;
                }
            }
            if col <= start {
                col = start + 1;
                continue;
            }
            let rgb = term.theme.resolve_fg(fg, false, false);
            let u0 = 0.09 + (start as f32 / max_cols as f32) * 0.82;
            let u1 = 0.09 + (col as f32 / max_cols as f32) * 0.82;
            bars.push(PreviewBar {
                u0,
                v0,
                u1: u1.max(u0 + 0.015),
                v1: v0 + vh,
                rgb,
            });
        }
    }
    bars
}

impl App {
    pub(super) fn cube_animating(&self) -> bool {
        if self.cube.drag.is_some() || self.cube.pending_switch.is_some() {
            return true;
        }
        let target_anim = if self.cube.open { 1.0 } else { 0.0 };
        (self.cube.anim - target_anim).abs() > 0.002
            || (self.cube.angle - self.cube.target_angle).abs() > 0.0008
            || self.cube.angle_vel.abs() > 0.01
    }

    pub(super) fn update_cube(&mut self, now: Instant) {
        let dt = now
            .saturating_duration_since(self.cube.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.cube.last_tick = now;
        let target_anim = if self.cube.open { 1.0 } else { 0.0 };
        if dt > 0.0 {
            let k = 1.0 - (-dt * 18.0).exp();
            self.cube.anim += (target_anim - self.cube.anim) * k;
            if (self.cube.anim - target_anim).abs() < 0.002 {
                self.cube.anim = target_anim;
            }
            if self.cube.drag.is_none() {
                let stiffness = 190.0f32;
                let damping = 26.0f32;
                let acc = -stiffness * (self.cube.angle - self.cube.target_angle)
                    - damping * self.cube.angle_vel;
                self.cube.angle_vel = (self.cube.angle_vel + acc * dt).clamp(-40.0, 40.0);
                self.cube.angle += self.cube.angle_vel * dt;
                if (self.cube.angle - self.cube.target_angle).abs() < 0.0006
                    && self.cube.angle_vel.abs() < 0.01
                {
                    self.cube.angle = self.cube.target_angle;
                    self.cube.angle_vel = 0.0;
                }
            }
        }
        if self.cube.open && self.cube.drag.is_none() {
            if let Some(idx) = self.cube.pending_switch {
                let settled = (self.cube.angle - self.cube.target_angle).abs() < 0.012
                    && self.cube.angle_vel.abs() < 0.08;
                if settled {
                    if idx < self.tabs.len() {
                        let id = self.tabs[idx];
                        self.activate_tab(id);
                    }
                    if self.cube.transient_switch {
                        self.cube.open = false;
                        self.cube.transient_switch = false;
                    }
                    self.cube.selected = idx.min(self.tabs.len().saturating_sub(1));
                    self.cube.pending_switch = None;
                }
            }
        }
    }

    pub(super) fn toggle_cube(&mut self, _now: Instant) {
        if self.cube.open {
            self.cube.open = false;
            self.cube.pending_switch = None;
            self.cube.transient_switch = false;
            self.cube.drag = None;
            self.cube.drag_outside = false;
        } else {
            self.open_cube();
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn open_cube(&mut self) {
        let n = self.tabs.len();
        let idx = self.tab_index(self.active_tab).unwrap_or(0);
        let (step, _) = cube_step_halfwidth(n);
        let _ = step;
        let target = cube_target_angle(idx, n);
        let was_open = self.cube.open;
        self.cube.open = true;
        self.cube.selected = idx.min(n.saturating_sub(1));
        self.cube.pending_switch = None;
        self.cube.transient_switch = false;
        if !was_open {
            self.cube.anim = 0.0;
            self.cube.angle = target - 0.35;
            self.cube.angle_vel = 0.0;
        }
        self.cube.target_angle = target;
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        self.cube.hover_close = None;
        self.cube.hover_face = None;
        self.cube.hover_plus = false;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_close(&mut self) {
        self.cube.open = false;
        self.cube.pending_switch = None;
        self.cube.transient_switch = false;
        self.cube.drag = None;
        self.cube.drag_outside = false;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_set_selected(&mut self, idx: usize) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        let idx = idx % n;
        self.cube.selected = idx;
        let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
        self.cube.target_angle = target;
        self.cube.pending_switch = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_select_step(&mut self, delta: isize) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        let cur = self.cube.selected.min(n - 1);
        let next = ((cur as isize + delta).rem_euclid(n as isize)) as usize;
        self.cube_set_selected(next);
    }

    /// Ctrl+Shift+Left/Right: rotate the cube one tab and activate it.
    pub(super) fn switch_tab_rotate(&mut self, delta: isize) {
        let n = self.tabs.len();
        if n < 2 {
            return;
        }
        if self.cube.open {
            self.cube_select_step(delta);
            return;
        }
        let cur = self.tab_index(self.active_tab).unwrap_or(0);
        let next = ((cur as isize + delta).rem_euclid(n as isize)) as usize;
        let (step, _) = cube_step_halfwidth(n);
        let base = cube_target_angle(cur, n);
        self.cube.open = true;
        self.cube.transient_switch = true;
        self.cube.anim = 0.92;
        self.cube.angle = base;
        self.cube.angle_vel = 0.0;
        self.cube.target_angle = base - delta as f32 * step;
        self.cube.selected = next;
        self.cube.pending_switch = Some(next);
        self.cube.last_tick = Instant::now();
        let _ = step;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_create_tab(&mut self) {
        let Some(_id) = self.create_tab() else {
            return;
        };
        let n = self.tabs.len();
        let idx = n - 1;
        self.cube.open = true;
        self.cube.transient_switch = false;
        self.cube.selected = idx;
        let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
        self.cube.target_angle = target;
        self.cube.pending_switch = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_close_tab(&mut self, idx: usize) {
        let Some(&id) = self.tabs.get(idx) else {
            return;
        };
        self.close_tab(id);
        if self.quit_requested || self.tabs.is_empty() {
            return;
        }
        let n = self.tabs.len();
        let selected = if let Some(active_idx) = self.tab_index(self.active_tab) {
            active_idx.min(n - 1)
        } else {
            idx.min(n - 1)
        };
        self.cube.selected = selected;
        let target = nearest_angle(cube_target_angle(selected, n), self.cube.angle);
        self.cube.target_angle = target;
        self.cube.pending_switch = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn cube_handle_key(
        &mut self,
        logical: &WinitKey,
        active: bool,
        _now: Instant,
    ) -> bool {
        if !self.cube.open {
            return false;
        }
        if !active {
            return true;
        }
        match logical {
            WinitKey::Named(NamedKey::Escape) => self.cube_close(),
            WinitKey::Named(NamedKey::ArrowLeft) => self.cube_select_step(-1),
            WinitKey::Named(NamedKey::ArrowRight) => self.cube_select_step(1),
            WinitKey::Named(NamedKey::ArrowUp) | WinitKey::Named(NamedKey::PageUp) => {
                self.cube_select_step(-1)
            }
            WinitKey::Named(NamedKey::ArrowDown) | WinitKey::Named(NamedKey::PageDown) => {
                self.cube_select_step(1)
            }
            WinitKey::Named(NamedKey::Enter) | WinitKey::Named(NamedKey::Space) => {
                let idx = self.cube.selected.min(self.tabs.len().saturating_sub(1));
                if let Some(&id) = self.tabs.get(idx) {
                    self.activate_tab(id);
                }
                self.cube_close();
            }
            WinitKey::Named(NamedKey::Backspace) | WinitKey::Named(NamedKey::Delete) => {
                let idx = self.cube.selected;
                self.cube_close_tab(idx);
            }
            WinitKey::Character(s) => match s.as_str() {
                "n" | "N" | "+" | "=" => self.cube_create_tab(),
                "x" | "X" => {
                    let idx = self.cube.selected;
                    self.cube_close_tab(idx);
                }
                _ => {}
            },
            _ => {}
        }
        true
    }

    pub(super) fn cube_cursor_moved(&mut self, x: f32, y: f32) {
        if !self.cube.open {
            return;
        }
        let mut need_redraw = false;
        if let Some(drag) = self.cube.drag.as_mut() {
            let dx = x - drag.last_x;
            drag.last_x = x;
            let moved = (x - drag.start_x).abs() > 4.0 || (y - drag.start_y).abs() > 4.0;
            if moved {
                drag.moved = true;
            }
            let win_size = self
                .window
                .as_ref()
                .map(|w| {
                    let s = w.inner_size();
                    (s.width as f32, s.height as f32)
                })
                .unwrap_or((0.0, 0.0));
            let outside = x < 0.0 || y < 0.0 || x > win_size.0 || y > win_size.1;
            if outside && drag.moved && drag.face.is_some() {
                drag.dragging_tab = true;
            }
            if !drag.dragging_tab {
                self.cube.angle += dx * -0.006;
                self.cube.target_angle = self.cube.angle;
                self.cube.angle_vel = 0.0;
            }
            need_redraw = true;
        } else {
            let prev = (
                self.cube.hover_close,
                self.cube.hover_face,
                self.cube.hover_plus,
            );
            let mut hover_close = None;
            for &(idx, rect) in &self.cube.close_rects {
                if rect_contains(rect, x, y) {
                    hover_close = Some(idx);
                    break;
                }
            }
            let mut hover_face = None;
            if hover_close.is_none() && !rect_contains(self.cube.plus_rect, x, y) {
                for hit in self.cube.face_hits.iter().rev() {
                    if point_in_quad([x, y], &hit.corners) {
                        hover_face = Some(hit.index);
                        break;
                    }
                }
            }
            let hover_plus = rect_contains(self.cube.plus_rect, x, y);
            self.cube.hover_close = hover_close;
            self.cube.hover_face = hover_face;
            self.cube.hover_plus = hover_plus;
            if prev
                != (
                    self.cube.hover_close,
                    self.cube.hover_face,
                    self.cube.hover_plus,
                )
            {
                need_redraw = true;
            }
            if let Some(w) = &self.window {
                let icon = if hover_close.is_some() || hover_plus {
                    CursorIcon::Pointer
                } else if hover_face.is_some() {
                    CursorIcon::Grab
                } else {
                    CursorIcon::Default
                };
                w.set_cursor(icon);
            }
        }
        if need_redraw {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    pub(super) fn cube_mouse_button(&mut self, state: ElementState, button: MouseButton) {
        if !self.cube.open {
            return;
        }
        if button == MouseButton::Right {
            if state == ElementState::Pressed {
                self.cube_close();
            }
            return;
        }
        if button != MouseButton::Left {
            return;
        }
        let Some((x, y)) = self.state.as_ref().and_then(|st| st.last_mouse_pos) else {
            return;
        };
        match state {
            ElementState::Pressed => {
                if let Some(&(idx, _)) = self
                    .cube
                    .close_rects
                    .iter()
                    .find(|(_, rect)| rect_contains(*rect, x, y))
                {
                    self.cube_close_tab(idx);
                    return;
                }
                if rect_contains(self.cube.plus_rect, x, y) {
                    self.cube_create_tab();
                    return;
                }
                let face = self.cube.face_hits.iter().rev().find_map(|hit| {
                    if point_in_quad([x, y], &hit.corners) {
                        Some(hit.index)
                    } else {
                        None
                    }
                });
                self.cube.drag = Some(CubeDrag {
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    face,
                    moved: false,
                    dragging_tab: false,
                });
                self.cube.drag_outside = false;
                if let Some(w) = &self.window {
                    w.set_cursor(CursorIcon::Grabbing);
                }
            }
            ElementState::Released => {
                let Some(drag) = self.cube.drag.take() else {
                    return;
                };
                self.cube.drag_outside = false;
                if drag.dragging_tab {
                    // Dragged out of the window: tear off (or transfer) below.
                    let idx = drag.face.unwrap_or(self.cube.selected);
                    self.finish_tab_drag_out(idx);
                    return;
                }
                if drag.moved {
                    let n = self.tabs.len();
                    if n > 0 {
                        let (step, _) = cube_step_halfwidth(n);
                        let raw = (CUBE_VIEW_TILT - self.cube.angle) / step;
                        let idx = (raw.round() as isize).rem_euclid(n as isize) as usize;
                        self.cube.selected = idx;
                        self.cube.target_angle =
                            nearest_angle(cube_target_angle(idx, n), self.cube.angle);
                        self.cube.angle_vel = 0.0;
                    }
                    if let Some(w) = &self.window {
                        w.set_cursor(CursorIcon::Grab);
                        w.request_redraw();
                    }
                } else if let Some(idx) = drag.face {
                    if idx < self.tabs.len() {
                        let id = self.tabs[idx];
                        self.activate_tab(id);
                    }
                    self.cube_close();
                } else {
                    self.cube_close();
                }
            }
        }
    }

    pub(super) fn cube_via_wheel(&mut self, delta_y: f32) -> bool {
        if !self.cube.open {
            return false;
        }
        if delta_y > 0.0 {
            self.cube_select_step(-1);
        } else if delta_y < 0.0 {
            self.cube_select_step(1);
        }
        true
    }

    fn finish_tab_drag_out(&mut self, idx: usize) {
        #[cfg(unix)]
        self.start_tab_drop(idx);
        #[cfg(not(unix))]
        let _ = idx;
        self.cube.drag_outside = false;
        if let Some(w) = &self.window {
            w.set_cursor(CursorIcon::Grab);
            w.request_redraw();
        }
    }

    /// Keep the cube in sync after the tab list changes (tab closed/removed).
    pub(super) fn cube_tabs_changed(&mut self, preferred: usize) {
        if !self.cube.open || self.tabs.is_empty() {
            return;
        }
        let n = self.tabs.len();
        let idx = preferred.min(n - 1);
        self.cube.selected = idx;
        let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
        self.cube.target_angle = target;
        self.cube.pending_switch = None;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Play a short cube rotation toward `target_idx` and activate that tab
    /// when the rotation settles (used when dragging a tab into this window).
    pub(super) fn cube_animate_to_tab(&mut self, target_idx: usize) {
        let n = self.tabs.len();
        if n == 0 {
            return;
        }
        let target_idx = target_idx.min(n - 1);
        let cur = self.tab_index(self.active_tab).unwrap_or(0).min(n - 1);
        let was_open = self.cube.open;
        let base = if was_open {
            self.cube.angle
        } else {
            cube_target_angle(cur, n)
        };
        self.cube.open = true;
        self.cube.transient_switch = true;
        self.cube.anim = if was_open { self.cube.anim } else { 0.9 };
        self.cube.angle = base;
        self.cube.angle_vel = 0.0;
        self.cube.selected = target_idx;
        // Pick the equivalent target angle nearest to where the cube is now.
        self.cube.target_angle = nearest_angle(cube_target_angle(target_idx, n), base);
        self.cube.pending_switch = Some(target_idx);
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn draw_cube_overlay(&mut self, frame: &mut Frame, cfg: &Config, now: Instant) {
        if self.cube.anim <= 0.001 && !self.cube.open {
            self.cube.face_hits.clear();
            self.cube.close_rects.clear();
            self.cube.plus_rect = [0.0; 4];
            return;
        }
        let anim = self.cube.anim.clamp(0.0, 1.0);
        if anim <= 0.001 || self.tabs.is_empty() {
            return;
        }
        // Collect per-tab face data before mutably borrowing the renderer.
        let tab_ids = self.tabs.clone();
        let mut faces_data: Vec<FaceData> = Vec::with_capacity(tab_ids.len());
        {
            let Some(st0) = self.state.as_ref() else {
                return;
            };
            for &id in &tab_ids {
                let term = if id == self.active_tab {
                    Some(&st0.term)
                } else {
                    self.inactive_tabs.get(&id).map(|t| &t.term)
                };
                let Some(term) = term else { continue };
                let title = if term.title.trim().is_empty() {
                    cfg.window.title.clone()
                } else {
                    term.title.chars().filter(|c| !c.is_control()).collect()
                };
                faces_data.push(FaceData {
                    title,
                    bg: term.theme.background,
                    fg: term.theme.foreground,
                    accent: term.theme.accent,
                    active: id == self.active_tab,
                    bars: collect_preview(term),
                });
            }
        }
        let n = tab_ids.len();
        if faces_data.len() < n {
            // A tab without a session (should not happen); pad empty faces.
            while faces_data.len() < n {
                faces_data.push(FaceData {
                    title: cfg.window.title.clone(),
                    bg: 0x282c34,
                    fg: 0xdcdfe4,
                    accent: 0x61afef,
                    active: false,
                    bars: Vec::new(),
                });
            }
        }

        let Some(st) = self.state.as_mut() else {
            return;
        };
        let (win_w, win_h) = st.renderer.size();
        let w = win_w as f32;
        let h = win_h as f32;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let scale = st.scale_factor.clamp(0.75, 2.5);
        let cube = &mut self.cube;
        let angle = cube.angle;
        let (step, hw) = cube_step_halfwidth(n);
        let l = (w * 0.44).min(h * 0.56).max(140.0);
        let unit = l * (CUBE_CAM_D - 1.0) / (2.0 * CUBE_CAM_F) * (0.86 + 0.14 * anim);
        let cx = w * 0.5;
        let cy = h * 0.46;

        // Dim the terminal behind the cube.
        frame.cursor.push(CursorInstance::new(
            [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]],
            lin_rgba(0x000000, 0.62 * anim),
        ));

        let mut visible: Vec<(usize, f32, f32, [[f32; 2]; 4], f32)> = Vec::new();
        for i in 0..n {
            let a = i as f32 * step + angle;
            let facing = CUBE_CAM_D * a.cos() - 1.0;
            if facing <= 0.02 {
                continue;
            }
            let (corners, depth) = cube_face_corners(a, hw, cx, cy, unit);
            visible.push((i, a, facing, corners, depth));
        }
        visible.sort_by(|a, b| b.4.partial_cmp(&a.4).unwrap_or(std::cmp::Ordering::Equal));

        let mut face_hits: Vec<CubeFaceHit> = Vec::new();
        let mut close_rects: Vec<(usize, [f32; 4])> = Vec::new();
        for (i, a, facing, corners, depth) in &visible {
            let i = *i;
            let a = *a;
            let facing = *facing;
            let corners = *corners;
            let depth = *depth;
            let data = &faces_data[i];
            let frontness = (facing / (CUBE_CAM_D - 1.0)).clamp(0.0, 1.0);
            let shade = 0.48 + 0.52 * frontness;
            let selected = i == cube.selected;
            if selected {
                let (outer, _) = cube_face_corners(a, hw + 0.035, cx, cy, unit);
                let mut c = linear_rgb(data.accent);
                for ch in &mut c {
                    *ch = (*ch * 0.85).clamp(0.0, 1.0);
                }
                frame
                    .cursor
                    .push(CursorInstance::new(outer, [c[0], c[1], c[2], 0.95 * anim]));
            }
            let mut fill = linear_rgb(data.bg);
            for ch in &mut fill {
                *ch = (*ch * shade).clamp(0.0, 1.0);
            }
            frame.cursor.push(CursorInstance::new(
                corners,
                [fill[0], fill[1], fill[2], 0.98 * anim],
            ));

            // Header strip.
            let header_bottom = -CUBE_HH + CUBE_HH * 0.30;
            let hdr = cube_local_quad(a, -hw, -CUBE_HH, hw, header_bottom, cx, cy, unit);
            let mut hc = linear_rgb(data.accent);
            for ch in &mut hc {
                *ch = (*ch * (0.55 + 0.35 * frontness)).clamp(0.0, 1.0);
            }
            frame
                .cursor
                .push(CursorInstance::new(hdr, [hc[0], hc[1], hc[2], 0.90 * anim]));

            // Terminal preview bars.
            for bar in &data.bars {
                let lx0 = -hw + bar.u0 * 2.0 * hw;
                let lx1 = -hw + bar.u1 * 2.0 * hw;
                let ly0 = -CUBE_HH + bar.v0 * 2.0 * CUBE_HH;
                let ly1 = -CUBE_HH + bar.v1 * 2.0 * CUBE_HH;
                let quad = cube_local_quad(a, lx0, ly0, lx1, ly1, cx, cy, unit);
                frame
                    .cursor
                    .push(CursorInstance::new(quad, lin_rgba(bar.rgb, 0.88 * anim)));
            }

            // Close button (top-right of the header).
            let btn_center = cube_project(a, hw * 0.82, header_bottom * 0.55, cx, cy, unit).0;
            let bsz = (14.0 * scale).max(11.0);
            let hovered = cube.hover_close == Some(i);
            let bcol = if hovered {
                lin_rgba(0xe06c75, 0.98 * anim)
            } else {
                lin_rgba(0x000000, 0.42 * anim)
            };
            let b = bsz;
            frame.cursor.push(CursorInstance::new(
                [
                    [btn_center[0] - b, btn_center[1] - b],
                    [btn_center[0] + b, btn_center[1] - b],
                    [btn_center[0] + b, btn_center[1] + b],
                    [btn_center[0] - b, btn_center[1] + b],
                ],
                bcol,
            ));
            let mut xcol = lin_rgba(0xffffff, 0.95 * anim);
            if xcol[3] <= 0.01 {
                xcol[3] = 0.0;
            }
            let xw = ui_text_width(&st.font, "×");
            let base_y = btn_center[1] + st.font.cell_h * 0.5 - st.font.descent * 0.5;
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.glyphs_ui,
                btn_center[0] - xw * 0.5,
                base_y,
                "×",
                xcol,
                false,
                false,
            );
            close_rects.push((
                i,
                [
                    btn_center[0] - bsz * 1.15,
                    btn_center[1] - bsz * 1.15,
                    bsz * 2.3,
                    bsz * 2.3,
                ],
            ));

            // Face title in the header.
            let face_w = (corners[1][0] - corners[0][0]).abs().max(1.0);
            let max_chars = ((face_w * 0.72) / st.font.cell_w.max(1.0)).floor().max(4.0) as usize;
            let mut title = format!("{}{}", if data.active { "● " } else { "" }, data.title);
            if title.chars().count() > max_chars {
                title = title
                    .chars()
                    .take(max_chars.saturating_sub(1))
                    .collect::<String>()
                    + "…";
            }
            let text_w = ui_text_width(&st.font, &title);
            let title_pos = cube_project(a, 0.0, header_bottom * 0.55, cx, cy, unit).0;
            let baseline = title_pos[1] + st.font.cell_h * 0.5 - st.font.descent * 0.5;
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.glyphs_ui,
                title_pos[0] - text_w * 0.5,
                baseline,
                &title,
                lin_rgba(data.fg, 0.96 * anim),
                selected,
                false,
            );

            let _ = depth;
            face_hits.push(CubeFaceHit { index: i, corners });
        }
        cube.face_hits = face_hits;
        cube.close_rects = close_rects;

        // Plus button + hints in 2D above the cube.
        let btn_label = format!("+ 新建标签页 ({})", n);
        let btn_w = ui_text_width(&st.font, &btn_label) + 34.0 * scale;
        let btn_h = 34.0 * scale;
        let btn_x = (w - btn_w) * 0.5;
        let btn_y = (h - 58.0 * scale).max(cy + l * 0.45);
        let plus_rect = [btn_x, btn_y, btn_w, btn_h];
        cube.plus_rect = plus_rect;
        let hovered = cube.hover_plus;
        frame.ui_fg.push(UiInstance::rounded(
            btn_x,
            btn_y,
            btn_w,
            btn_h,
            btn_h * 0.5,
            lin_rgba(if hovered { 0x3b4354 } else { 0x323842 }, 0.96 * anim),
        ));
        frame.ui_fg.push(UiInstance::border(
            btn_x,
            btn_y,
            btn_w,
            btn_h,
            btn_h * 0.5,
            1.2 * scale,
            lin_rgba(if hovered { 0x61afef } else { 0x5d677a }, 0.95 * anim),
        ));
        let label_w = ui_text_width(&st.font, &btn_label);
        let label_baseline = btn_y + (btn_h - st.font.cell_h) * 0.5 + st.font.baseline;
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            btn_x + (btn_w - label_w) * 0.5,
            label_baseline,
            &btn_label,
            lin_rgba(0xdcdfe4, 0.98 * anim),
            false,
            false,
        );

        let hint = "←/→ 或滚轮旋转 · Enter/点击切换 · × 删除标签 · 拖出窗口可撕下/移动到其他 rsko · Esc 关闭";
        let hint_w = ui_text_width(&st.font, hint);
        let hint_y = 22.0 * scale;
        let hint_baseline = hint_y + st.font.baseline;
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.glyphs_ui,
            (w - hint_w) * 0.5,
            hint_baseline,
            hint,
            lin_rgba(0xdcdfe4, 0.72 * anim),
            false,
            false,
        );
        let _ = (now, step);
    }
}
