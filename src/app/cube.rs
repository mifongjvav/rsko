//! KDE-style 3D cube tab switcher.
//!
//! Tabs are arranged on the side faces of a rotating prism (a real cube for
//! four tabs). Each face shows the live rendered terminal preview captured via
//! offscreen scene passes. Dragging rotates the cube (yaw + pitch); clicking a
//! face switches to it; `+` creates tabs and `×` closes them, all inside the
//! cube page. A short transient cube rotation is also played when switching
//! with Ctrl+Shift+Left/Right or when a tab is dropped in from another window.

use std::time::Instant;

use winit::event::ElementState;
use winit::keyboard::{Key as WinitKey, NamedKey};

use super::render::ui_text_width;
use super::*;
use crate::renderer::{lin_rgba, CubeFaceDraw, Frame, UiInstance};

const CUBE_CAM_D: f32 = 4.5;
const CUBE_CAM_F: f32 = 3.4;
const CUBE_HH: f32 = 0.62;
const CUBE_VIEW_TILT: f32 = 0.35;
const CUBE_VIEW_PITCH: f32 = 0.10;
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
    pub last_y: f32,
    pub face: Option<usize>,
    pub moved: bool,
    pub dragging_tab: bool,
}

pub struct CubeState {
    pub open: bool,
    /// Open/close fade amount in [0, 1].
    pub anim: f32,
    /// Current yaw/pitch angles and angular velocities in radians.
    pub angle: f32,
    pub angle_vel: f32,
    pub target_angle: f32,
    pub pitch: f32,
    pub pitch_vel: f32,
    pub target_pitch: f32,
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
            pitch: CUBE_VIEW_PITCH,
            pitch_vel: 0.0,
            target_pitch: CUBE_VIEW_PITCH,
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
        self.pitch = CUBE_VIEW_PITCH;
        self.target_pitch = CUBE_VIEW_PITCH;
        self.pitch_vel = 0.0;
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
/// the face) to screen pixels, applying yaw `a` then pitch around X.
fn cube_project(
    a: f32,
    pitch: f32,
    lx: f32,
    ly: f32,
    cx: f32,
    cy: f32,
    unit: f32,
) -> ([f32; 2], f32) {
    let (sa, ca) = a.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let x1 = sa + ca * lx;
    let z1 = -ca + sa * lx;
    let y2 = ly * cp - z1 * sp;
    let z2 = ly * sp + z1 * cp;
    let depth = (z2 + CUBE_CAM_D).max(0.1);
    let k = unit * CUBE_CAM_F / depth;
    ([cx + k * x1, cy + k * y2], depth)
}

fn cube_face_corners(
    a: f32,
    pitch: f32,
    hw: f32,
    cx: f32,
    cy: f32,
    unit: f32,
) -> ([[f32; 2]; 4], f32) {
    let pts = [
        (-hw, -CUBE_HH),
        (hw, -CUBE_HH),
        (hw, CUBE_HH),
        (-hw, CUBE_HH),
    ];
    let mut corners = [[0.0f32; 2]; 4];
    for (i, (lx, ly)) in pts.iter().enumerate() {
        corners[i] = cube_project(a, pitch, *lx, *ly, cx, cy, unit).0;
    }
    let (_, depth) = cube_project(a, pitch, 0.0, 0.0, cx, cy, unit);
    (corners, depth)
}

fn quad_visible(c: &[[f32; 2]; 4]) -> bool {
    let mut area = 0.0f32;
    for i in 0..4 {
        let a = c[i];
        let b = c[(i + 1) % 4];
        area += a[0] * b[1] - b[0] * a[1];
    }
    area > 1.0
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

struct FaceData {
    title: String,
    fg: u32,
    accent: u32,
    active: bool,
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
            || (self.cube.pitch - self.cube.target_pitch).abs() > 0.0008
            || self.cube.pitch_vel.abs() > 0.01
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
                let pacc = -140.0 * (self.cube.pitch - self.cube.target_pitch)
                    - 22.0 * self.cube.pitch_vel;
                self.cube.pitch_vel = (self.cube.pitch_vel + pacc * dt).clamp(-30.0, 30.0);
                self.cube.pitch = (self.cube.pitch + self.cube.pitch_vel * dt).clamp(-1.1, 1.1);
                if (self.cube.pitch - self.cube.target_pitch).abs() < 0.0006
                    && self.cube.pitch_vel.abs() < 0.01
                {
                    self.cube.pitch = self.cube.target_pitch;
                    self.cube.pitch_vel = 0.0;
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
            self.cube.pitch = 0.02;
            self.cube.target_pitch = CUBE_VIEW_PITCH;
            self.cube.pitch_vel = 0.0;
        }
        self.cube.target_angle = target;
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        self.cube.hover_close = None;
        self.cube.hover_face = None;
        self.cube.hover_plus = false;
        self.last_preview_update = Instant::now() - Duration::from_secs(5);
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
        self.cube.pitch = CUBE_VIEW_PITCH;
        self.cube.target_pitch = CUBE_VIEW_PITCH;
        self.cube.pitch_vel = 0.0;
        self.cube.selected = next;
        self.cube.pending_switch = Some(next);
        self.cube.last_tick = Instant::now();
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
        self.last_preview_update = Instant::now() - Duration::from_secs(5);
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
        self.last_preview_update = Instant::now() - Duration::from_secs(5);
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
        let invert_x = self.config.ui.cube_invert_x;
        let invert_y = self.config.ui.cube_invert_y;
        let mut need_redraw = false;
        if let Some(drag) = self.cube.drag.as_mut() {
            let mut dx = x - drag.last_x;
            let mut dy = y - drag.last_y;
            drag.last_x = x;
            drag.last_y = y;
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
                if invert_x {
                    dx = -dx;
                }
                if invert_y {
                    dy = -dy;
                }
                let angle = self.cube.angle + dx * -0.006;
                self.cube.angle = angle;
                self.cube.target_angle = angle;
                self.cube.angle_vel = 0.0;
                let pitch = (self.cube.pitch + dy * 0.005).clamp(-1.05, 1.05);
                self.cube.pitch = pitch;
                self.cube.target_pitch = pitch;
                self.cube.pitch_vel = 0.0;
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
                    last_y: y,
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
                        self.cube.target_pitch = self.cube.pitch;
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
        self.cube.target_angle = nearest_angle(cube_target_angle(target_idx, n), base);
        if !was_open {
            self.cube.pitch = CUBE_VIEW_PITCH;
            self.cube.target_pitch = CUBE_VIEW_PITCH;
            self.cube.pitch_vel = 0.0;
        }
        self.cube.pending_switch = Some(target_idx);
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        self.last_preview_update = Instant::now() - Duration::from_secs(5);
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
        frame.cube_blur = anim;

        // Collect per-tab metadata before mutably borrowing the renderer.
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
                    fg: term.theme.foreground,
                    accent: term.theme.accent,
                    active: id == self.active_tab,
                });
            }
        }
        let n = tab_ids.len();
        while faces_data.len() < n {
            faces_data.push(FaceData {
                title: cfg.window.title.clone(),
                fg: 0xdcdfe4,
                accent: 0x61afef,
                active: false,
            });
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
        let pitch = cube.pitch;
        let (step, hw) = cube_step_halfwidth(n);
        let l = (w * 0.42)
            .min((h - 84.0 * scale).max(80.0) * 0.62)
            .max(110.0);
        let unit = l * (CUBE_CAM_D - 1.0) / (2.0 * CUBE_CAM_F) * (0.86 + 0.14 * anim);
        let cx = w * 0.5;
        let cy = (h * 0.45).max(40.0);

        // Soft drop shadow behind the cube.
        frame.cube_ui_bg.push(UiInstance::glow(
            cx - l * 0.50,
            cy - l * 0.10 + 10.0 * scale,
            l,
            l * 0.48,
            l * 0.18,
            lin_rgba(0x000000, 0.36 * anim),
            46.0 * scale,
        ));

        let mut visible: Vec<(usize, f32, [[f32; 2]; 4], f32)> = Vec::new();
        for i in 0..n {
            let a = i as f32 * step + angle;
            let (corners, depth) = cube_face_corners(a, pitch, hw, cx, cy, unit);
            if !quad_visible(&corners) {
                continue;
            }
            visible.push((i, a, corners, depth));
        }
        visible.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));

        let light = {
            let v = [-0.35f32, -0.55f32, -0.76f32];
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / len, v[1] / len, v[2] / len]
        };

        let mut face_hits: Vec<CubeFaceHit> = Vec::new();
        let mut close_rects: Vec<(usize, [f32; 4])> = Vec::new();
        for (i, a, corners, depth) in &visible {
            let i = *i;
            let a = *a;
            let corners = *corners;
            let depth = *depth;
            let _ = depth;
            let data = &faces_data[i];
            let selected = i == cube.selected;
            let (sa, ca) = a.sin_cos();
            let (sp, cp) = pitch.sin_cos();
            let normal = [sa, ca * sp, -ca * cp];
            let ndl = (normal[0] * light[0] + normal[1] * light[1] + normal[2] * light[2]).max(0.0);
            let base_shade = 0.44 + 0.62 * ndl;
            let accent = lin_rgba(if selected { data.accent } else { data.accent }, 1.0);
            let mut tint = [[0.0f32; 4]; 4];
            for (ci, t) in tint.iter_mut().enumerate() {
                let top = ci < 2;
                let left = ci == 0 || ci == 3;
                let mut s = base_shade
                    + if top { 0.075 } else { -0.075 }
                    + if left { 0.035 } else { -0.035 };
                if selected {
                    s += 0.04;
                }
                s = s.clamp(0.28, 1.15);
                *t = [s * 0.97, s * 0.99, s * 1.02, 1.0];
            }
            frame.cube_faces.push(CubeFaceDraw {
                key: tab_ids[i],
                corners,
                tint,
                accent,
                selected: if selected { 1.0 } else { 0.0 },
                alpha: anim,
                header_h: 0.15,
            });
            face_hits.push(CubeFaceHit { index: i, corners });

            let header_y = -CUBE_HH + CUBE_HH * 0.15;
            // Close button (top-right of header).
            let btn_center = cube_project(a, pitch, hw * 0.82, header_y, cx, cy, unit).0;
            let bsz = (14.0 * scale).max(11.0);
            let hovered = cube.hover_close == Some(i);
            let bcol = if hovered {
                lin_rgba(0xe06c75, 0.98 * anim)
            } else {
                lin_rgba(0x000000, 0.42 * anim)
            };
            frame.cube_ui.push(UiInstance::rounded(
                btn_center[0] - bsz,
                btn_center[1] - bsz,
                bsz * 2.0,
                bsz * 2.0,
                4.0 * scale,
                bcol,
            ));
            close_rects.push((
                i,
                [
                    btn_center[0] - bsz * 1.15,
                    btn_center[1] - bsz * 1.15,
                    bsz * 2.3,
                    bsz * 2.3,
                ],
            ));
            let xw = ui_text_width(&st.font, "×");
            let xbase = btn_center[1] + st.font.cell_h * 0.5 - st.font.descent * 0.5;
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.cube_glyphs,
                btn_center[0] - xw * 0.5,
                xbase,
                "×",
                lin_rgba(0xffffff, 0.95 * anim),
                false,
                false,
            );

            // Title in the face header.
            let face_w = {
                let dx = corners[1][0] - corners[0][0];
                let dy = corners[1][1] - corners[0][1];
                (dx * dx + dy * dy).sqrt().max(1.0)
            };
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
            let title_pos = cube_project(a, pitch, 0.0, header_y, cx, cy, unit).0;
            let baseline = title_pos[1] + st.font.cell_h * 0.5 - st.font.descent * 0.5;
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.cube_glyphs,
                title_pos[0] - text_w * 0.5,
                baseline,
                &title,
                lin_rgba(data.fg, 0.96 * anim),
                selected,
                false,
            );
        }
        cube.face_hits = face_hits;
        cube.close_rects = close_rects;

        // Plus button + hints in 2D above the cube, clamped inside the window.
        let btn_label = format!("+ 新建标签页 ({})", n);
        let btn_w = (ui_text_width(&st.font, &btn_label) + 34.0 * scale).min(w - 16.0 * scale);
        let btn_h = 34.0 * scale;
        let btn_x = (w - btn_w) * 0.5;
        let max_btn_y = (h - btn_h - 12.0 * scale).max(12.0 * scale);
        let desired_y = cy + l * 0.50;
        let btn_y = desired_y.clamp(12.0 * scale, max_btn_y);
        let plus_rect = [btn_x, btn_y, btn_w, btn_h];
        cube.plus_rect = plus_rect;
        let hovered = cube.hover_plus;
        frame.cube_ui.push(UiInstance::rounded(
            btn_x,
            btn_y,
            btn_w,
            btn_h,
            btn_h * 0.5,
            lin_rgba(if hovered { 0x3b4354 } else { 0x323842 }, 0.96 * anim),
        ));
        frame.cube_ui.push(UiInstance::border(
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
            &mut frame.cube_glyphs,
            btn_x + (btn_w - label_w) * 0.5,
            label_baseline,
            &btn_label,
            lin_rgba(0xdcdfe4, 0.98 * anim),
            false,
            false,
        );

        let hint = "←/→ 或滚轮旋转 · 上下拖动倾斜 · Enter/点击切换 · × 删除标签 · 拖出窗口可撕下/移动到其他 rsko · Esc 关闭";
        let hint_w = ui_text_width(&st.font, hint);
        let hint_y = 22.0 * scale;
        let hint_baseline = hint_y + st.font.baseline;
        st.renderer.push_ui_text(
            &mut st.font,
            &mut frame.cube_glyphs,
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
