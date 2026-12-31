//! Tab overview (previously called the cube): iOS-style stacked cards
//! (default) or the original KDE-style 3D cube/prism as a switchable style.
//!
//! Tabs show live rendered terminal previews captured via offscreen scene
//! passes. Dragging scrolls the stack / rotates the cube; clicking a card or
//! face switches to it; `+` creates tabs and `×` closes them inside the
//! overview. `Ctrl+Shift+Left/Right` plays a direct content rotation in place.

use std::collections::{HashMap, HashSet};
use web_time::Instant;

use winit::event::ElementState;
use winit::keyboard::{Key as WinitKey, NamedKey};

use super::anim;
use super::render::ui_text_width;
use super::*;
use crate::config::OverviewStyle;
use crate::renderer::{lin_rgba, premul, CubeFaceDraw, Frame, UiInstance};

const CUBE_FOV_DEG: f32 = 45.0;
const CUBE_VIEW_TILT: f32 = 0.35;
const CUBE_VIEW_PITCH: f32 = 0.26;
const CUBE_PITCH_LIMIT: f32 = 0.65;
const CUBE_FACE_GAP: f32 = 0.12;
const CUBE_NEAR: f32 = 0.15;
const CUBE_ZOOM_MIN: f32 = 0.45;
const CUBE_ZOOM_MAX: f32 = 1.35;
const CUBE_TAU: f32 = std::f32::consts::TAU;
const DELETE_ANIM_SECS: f32 = 0.16;
const APPEAR_ANIM_SECS: f32 = 0.20;
const SHIFT_ANIM_SECS: f32 = 0.28;

#[derive(Clone, Copy, Debug)]
pub struct ClosingItem {
    pub key: u64,
    pub start: Instant,
    pub style: OverviewStyle,
    pub old_index: usize,
    pub old_scroll: f32,
    pub cube_corners: Option<[[f32; 2]; 4]>,
}

#[derive(Clone, Copy, Debug)]
pub struct ShiftAnim {
    pub key: u64,
    pub start: Instant,
    pub amount: f32,
    /// Hold the old slot for this long before sliding to the new slot.
    pub delay: f32,
}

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
    /// Smooth wheel zoom factor for the cube camera.
    pub zoom: f32,
    pub zoom_target: f32,
    pub zoom_vel: f32,
    /// Horizontal scroll position (in card indices) for the stack style.
    pub stack_scroll: f32,
    pub stack_scroll_vel: f32,
    /// Index into `App::tabs` currently selected/facing the viewer.
    pub selected: usize,
    pub drag: Option<CubeDrag>,
    pub hover_close: Option<usize>,
    pub hover_face: Option<usize>,
    pub hover_plus: bool,
    pub face_hits: Vec<CubeFaceHit>,
    pub close_rects: Vec<(usize, [f32; 4])>,
    pub plus_rect: [f32; 4],
    /// Top-right overview style toggle hit rect + hover flag.
    pub style_rect: [f32; 4],
    pub hover_style: bool,
    /// Closing-card/face ghost animations.
    pub closing: Vec<ClosingItem>,
    /// Pause layout/rotation springs briefly while the delete ghost fades.
    pub anim_hold_until: Option<Instant>,
    /// Smooth card shifting after deletion in stack style.
    pub shift_anims: Vec<ShiftAnim>,
    /// New-card pop-in animations + pending previews.
    pub appear: Vec<(u64, Instant)>,
    pub appear_pending: HashSet<u64>,
    /// Last projected screen corners per tab (for cube-style delete ghosts).
    pub last_face_quads: HashMap<u64, [[f32; 2]; 4]>,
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
            zoom: 1.0,
            zoom_target: 1.0,
            zoom_vel: 0.0,
            stack_scroll: 0.0,
            stack_scroll_vel: 0.0,
            selected: 0,
            drag: None,
            hover_close: None,
            hover_face: None,
            hover_plus: false,
            face_hits: Vec::new(),
            close_rects: Vec::new(),
            plus_rect: [0.0; 4],
            style_rect: [0.0; 4],
            hover_style: false,
            closing: Vec::new(),
            anim_hold_until: None,
            shift_anims: Vec::new(),
            appear: Vec::new(),
            appear_pending: HashSet::new(),
            last_face_quads: HashMap::new(),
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
        self.zoom = 1.0;
        self.zoom_target = 1.0;
        self.zoom_vel = 0.0;
        self.stack_scroll = self.selected as f32;
        self.stack_scroll_vel = 0.0;
        self.drag = None;
        self.pending_switch = None;
        self.transient_switch = false;
        self.drag_outside = false;
        self.hover_close = None;
        self.hover_face = None;
        self.hover_plus = false;
        self.hover_style = false;
        self.style_rect = [0.0; 4];
        self.closing.clear();
        self.anim_hold_until = None;
        self.shift_anims.clear();
        self.appear.clear();
        self.appear_pending.clear();
        self.last_face_quads.clear();
        self.last_tick = Instant::now();
    }
}

/// Angular spacing between adjacent faces and the apothem (distance from the
/// cube axis to each face plane) in units of face half-width. Mirrors KDE's
/// cube effect: full-aspect faces placed around the axis with a small gap.
fn cube_prism(count: usize) -> (f32, f32) {
    match count {
        0 | 1 => (CUBE_TAU, 0.20),
        2 => (std::f32::consts::PI, 1.0),
        n => {
            let step = CUBE_TAU / n as f32;
            (
                step,
                (std::f32::consts::PI / n as f32).tan().recip() + CUBE_FACE_GAP,
            )
        }
    }
}

fn cube_target_angle(idx: usize, count: usize) -> f32 {
    let (step, _) = cube_prism(count);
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

/// Perspective camera + cube layout. World units are face half-widths: each
/// face is 2 x (2 * aspect) world units so the live preview keeps the window's
/// aspect ratio, like KDE Plasma's cube effect.
struct CubeView {
    w: f32,
    h: f32,
    cx: f32,
    cy: f32,
    focal: f32,
    cam_d: f32,
    hh: f32,
    d: f32,
    /// Subpixel projection jitter for TAA (pixels, applied only to face clip
    /// positions so 2D UI/buttons and hit testing stay perfectly stable).
    jitter: [f32; 2],
}

impl CubeView {
    fn new(
        w: f32,
        h: f32,
        cx: f32,
        cy: f32,
        fit_scale: f32,
        zoom: f32,
        count: usize,
        jitter: [f32; 2],
    ) -> Self {
        let (_, apothem) = cube_prism(count);
        let tan_half = (CUBE_FOV_DEG * 0.5).to_radians().tan();
        let focal = (h * 0.5) / tan_half;
        let hh = h / w.max(1.0);
        let t_over = hh / tan_half;
        // KDE-like camera distance: pull back for face displacement and leave
        // enough room for the header hint / bottom button overlay. The extra
        // 1.55 radius factor keeps multi-tab cubes from overflowing when the
        // selected face is yawed and pitched.
        let k = (0.93 * fit_scale * zoom.clamp(CUBE_ZOOM_MIN, CUBE_ZOOM_MAX)).clamp(0.05, 2.0);
        let cam_d = apothem * 1.55 + t_over / k;
        Self {
            w,
            h,
            cx,
            cy,
            focal,
            cam_d,
            hh,
            d: apothem,
            jitter,
        }
    }

    /// Fullscreen variant used by the direct tab-content rotation: at yaw 0
    /// the front face exactly covers the whole window (like KDE's cube "close"
    /// camera state), with adjacent faces 90 degrees around the axis.
    fn fullscreen(w: f32, h: f32) -> Self {
        let d = 1.0 + CUBE_FACE_GAP;
        let tan_half = (CUBE_FOV_DEG * 0.5).to_radians().tan();
        let focal = (h * 0.5) / tan_half;
        let hh = h / w.max(1.0);
        let t_over = hh / tan_half;
        Self {
            w,
            h,
            cx: w * 0.5,
            cy: h * 0.5,
            focal,
            cam_d: d + t_over,
            hh,
            d,
            jitter: [0.0, 0.0],
        }
    }

    /// Project a local face point (x right, y down, both centered) after yaw
    /// around Y then pitch around X. Returns screen pixels and view depth.
    fn project(&self, a: f32, pitch: f32, lx: f32, ly: f32) -> ([f32; 2], f32) {
        let (sa, ca) = a.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        let x1 = ca * lx + self.d * sa;
        let z1 = sa * lx - self.d * ca;
        let y2 = ly * cp - z1 * sp;
        let z2 = ly * sp + z1 * cp;
        let depth = (z2 + self.cam_d).max(CUBE_NEAR);
        let sx = self.cx + self.focal * x1 / depth;
        let sy = self.cy + self.focal * y2 / depth;
        ([sx, sy], depth)
    }

    /// Homogeneous clip-space position matching `project`; wgpu divides by w,
    /// which also makes the texture/lighting attributes perspective-correct.
    fn clip(&self, a: f32, pitch: f32, lx: f32, ly: f32) -> [f32; 4] {
        let (p, depth) = self.project(a, pitch, lx, ly);
        let ndc_x = 2.0 * p[0] / self.w.max(1.0) - 1.0;
        let ndc_y = 1.0 - 2.0 * p[1] / self.h.max(1.0);
        let jx = 2.0 * self.jitter[0] / self.w.max(1.0);
        let jy = -2.0 * self.jitter[1] / self.h.max(1.0);
        [(ndc_x + jx) * depth, (ndc_y + jy) * depth, 0.0, depth]
    }
}

fn halton(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0f32;
    let mut r = 0.0f32;
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}

/// Halton (2,3) subpixel jitter in pixels centered around zero.
pub(super) fn taa_jitter(index: u32) -> [f32; 2] {
    let i = index + 1;
    [halton(i, 2) - 0.5, halton(i, 3) - 0.5]
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    (dx * dx + dy * dy).sqrt()
}

fn quad_area(c: &[[f32; 2]; 4]) -> f32 {
    let mut area = 0.0f32;
    for i in 0..4 {
        let a = c[i];
        let b = c[(i + 1) % 4];
        area += a[0] * b[1] - b[0] * a[1];
    }
    area * 0.5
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
    active: bool,
}

/// Direct in-place tab content rotation triggered by Ctrl+Shift+Left/Right.
#[derive(Debug, Clone)]
pub struct TabRotate {
    pub from: u64,
    pub to: u64,
    pub delta: isize,
    pub start: Instant,
}

const TAB_ROTATE_SECS: f32 = 0.26;

impl App {
    pub(super) fn cube_motion_animating(&self) -> bool {
        if self.cube.drag.is_some()
            || (self.overview_style == OverviewStyle::Cube && self.cube.pending_switch.is_some())
        {
            return true;
        }
        let target_anim = if self.cube.open { 1.0 } else { 0.0 };
        let anim = (self.cube.anim - target_anim).abs() > 0.002;
        let fx = !self.cube.closing.is_empty()
            || self.cube.anim_hold_until.is_some()
            || !self.cube.shift_anims.is_empty()
            || !self.cube.appear.is_empty();
        if self.overview_style == OverviewStyle::Stack {
            anim || fx
                || (self.cube.stack_scroll - self.cube.selected as f32).abs() > 0.0008
                || self.cube.stack_scroll_vel.abs() > 0.01
        } else {
            anim || fx
                || (self.cube.angle - self.cube.target_angle).abs() > 0.0008
                || self.cube.angle_vel.abs() > 0.01
                || (self.cube.pitch - self.cube.target_pitch).abs() > 0.0008
                || self.cube.pitch_vel.abs() > 0.01
                || (self.cube.zoom - self.cube.zoom_target).abs() > 0.0008
                || self.cube.zoom_vel.abs() > 0.01
        }
    }

    pub(super) fn cube_animating(&self) -> bool {
        self.cube_motion_animating() || self.taa_frames_left > 0
    }

    pub(super) fn update_cube(&mut self, now: Instant) {
        let elastic = self.config.ui.spring_animations;
        let dt = now
            .saturating_duration_since(self.cube.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.cube.last_tick = now;
        self.cube
            .closing
            .retain(|c| now.saturating_duration_since(c.start).as_secs_f32() < DELETE_ANIM_SECS);
        self.cube.shift_anims.retain(|s| {
            now.saturating_duration_since(s.start).as_secs_f32() < s.delay + SHIFT_ANIM_SECS
        });
        let holding = self.cube.anim_hold_until.is_some_and(|until| now < until);
        if self.cube.anim_hold_until.is_some() && !holding {
            self.cube.anim_hold_until = None;
        }
        self.cube.appear.retain(|(_, start)| {
            now.saturating_duration_since(*start).as_secs_f32() < APPEAR_ANIM_SECS
        });
        if !self.cube.open {
            self.cube.closing.clear();
            self.cube.anim_hold_until = None;
            self.cube.shift_anims.clear();
            self.cube.appear.clear();
            self.cube.appear_pending.clear();
            self.cube.last_face_quads.clear();
        }
        let target_anim = if self.cube.open { 1.0 } else { 0.0 };
        if dt > 0.0 {
            let k = 1.0 - (-dt * 18.0).exp();
            self.cube.anim += (target_anim - self.cube.anim) * k;
            if (self.cube.anim - target_anim).abs() < 0.002 {
                self.cube.anim = target_anim;
            }
            if elastic {
                let (z, v) = anim::spring_step(
                    self.cube.zoom,
                    self.cube.zoom_vel,
                    self.cube.zoom_target,
                    16.0,
                    anim::ELASTIC_ZETA,
                    dt,
                );
                self.cube.zoom = z;
                self.cube.zoom_vel = v;
                if (self.cube.zoom - self.cube.zoom_target).abs() < 0.0006
                    && self.cube.zoom_vel.abs() < 0.01
                {
                    self.cube.zoom = self.cube.zoom_target;
                    self.cube.zoom_vel = 0.0;
                }
            } else {
                self.cube.zoom_vel = 0.0;
                let zk = 1.0 - (-dt * 16.0).exp();
                self.cube.zoom += (self.cube.zoom_target - self.cube.zoom) * zk;
                if (self.cube.zoom - self.cube.zoom_target).abs() < 0.0006 {
                    self.cube.zoom = self.cube.zoom_target;
                }
            }
            if self.cube.drag.is_none() && !holding {
                if self.overview_style == OverviewStyle::Stack {
                    let target = self.cube.selected as f32;
                    let damping = if elastic { 15.0 } else { 26.0 };
                    let acc = -200.0 * (self.cube.stack_scroll - target)
                        - damping * self.cube.stack_scroll_vel;
                    self.cube.stack_scroll_vel =
                        (self.cube.stack_scroll_vel + acc * dt).clamp(-40.0, 40.0);
                    self.cube.stack_scroll += self.cube.stack_scroll_vel * dt;
                    if (self.cube.stack_scroll - target).abs() < 0.0008
                        && self.cube.stack_scroll_vel.abs() < 0.01
                    {
                        self.cube.stack_scroll = target;
                        self.cube.stack_scroll_vel = 0.0;
                    }
                } else {
                    let stiffness = 190.0f32;
                    let damping = if elastic { 14.0f32 } else { 26.0f32 };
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
                    let pitch_damping = if elastic { 11.0 } else { 22.0 };
                    let pacc = -140.0 * (self.cube.pitch - self.cube.target_pitch)
                        - pitch_damping * self.cube.pitch_vel;
                    self.cube.pitch_vel = (self.cube.pitch_vel + pacc * dt).clamp(-30.0, 30.0);
                    self.cube.pitch = (self.cube.pitch + self.cube.pitch_vel * dt)
                        .clamp(-CUBE_PITCH_LIMIT, CUBE_PITCH_LIMIT);
                    if (self.cube.pitch - self.cube.target_pitch).abs() < 0.0006
                        && self.cube.pitch_vel.abs() < 0.01
                    {
                        self.cube.pitch = self.cube.target_pitch;
                        self.cube.pitch_vel = 0.0;
                    }
                }
            }
        }
        if self.cube.open && self.cube.drag.is_none() && self.overview_style == OverviewStyle::Cube
        {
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
        if self.tab_rotate.is_some() {
            self.finish_tab_rotate();
        }
        if self.cube.open {
            self.cube.open = false;
            self.cube.pending_switch = None;
            self.cube.transient_switch = false;
            self.cube.drag = None;
            self.cube.drag_outside = false;
            self.cube.stack_scroll_vel = 0.0;
            self.cube.hover_style = false;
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
        let style = self.overview_style;
        self.cube.open = true;
        self.cube.selected = idx.min(n.saturating_sub(1));
        self.cube.pending_switch = None;
        self.cube.transient_switch = false;
        if !was_open {
            self.cube.anim = 0.0;
            self.cube.stack_scroll = idx as f32;
            self.cube.stack_scroll_vel = 0.0;
            if style == OverviewStyle::Cube {
                self.cube.angle = target - 0.35;
                self.cube.angle_vel = 0.0;
                self.cube.pitch = 0.02;
                self.cube.target_pitch = CUBE_VIEW_PITCH;
                self.cube.pitch_vel = 0.0;
            } else {
                self.cube.angle = target;
                self.cube.angle_vel = 0.0;
                self.cube.pitch = CUBE_VIEW_PITCH;
                self.cube.target_pitch = CUBE_VIEW_PITCH;
                self.cube.pitch_vel = 0.0;
            }
            self.cube.zoom = 1.0;
            self.cube.zoom_target = 1.0;
            self.cube.zoom_vel = 0.0;
        }
        self.cube.target_angle = target;
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        self.cube.hover_close = None;
        self.cube.hover_face = None;
        self.cube.hover_plus = false;
        self.cube.hover_style = false;
        self.last_preview_update = super::instant_ago(Duration::from_secs(5));
        self.preview_cursor = idx.min(self.tabs.len().saturating_sub(1));
        self.preview_dirty.clear();
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Reset spring/scroll/camera state when the overview style is toggled or
    /// reloaded from config.
    pub(super) fn reset_overview_style_motion(&mut self) {
        let n = self.tabs.len().max(1);
        let selected = self.cube.selected.min(n.saturating_sub(1));
        let target = cube_target_angle(selected, n);
        self.cube.selected = selected;
        self.cube.stack_scroll = selected as f32;
        self.cube.stack_scroll_vel = 0.0;
        self.cube.angle = target;
        self.cube.target_angle = target;
        self.cube.angle_vel = 0.0;
        self.cube.pitch = if self.overview_style == OverviewStyle::Cube {
            0.02
        } else {
            CUBE_VIEW_PITCH
        };
        self.cube.target_pitch = if self.overview_style == OverviewStyle::Cube {
            0.02
        } else {
            CUBE_VIEW_PITCH
        };
        self.cube.pitch_vel = 0.0;
        self.cube.zoom = 1.0;
        self.cube.zoom_target = 1.0;
        self.cube.zoom_vel = 0.0;
        self.cube.drag = None;
        self.cube.pending_switch = None;
        self.cube.transient_switch = false;
        self.cube.drag_outside = false;
        self.cube.closing.clear();
        self.cube.anim_hold_until = None;
        self.cube.shift_anims.clear();
        self.cube.appear.clear();
        self.cube.appear_pending.clear();
        self.cube.last_face_quads.clear();
        self.taa_frames_left = 0;
        self.taa_was_moving = false;
        self.taa_frame = 0;
        self.taa_reset_pending = false;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn toggle_overview_style(&mut self) {
        self.overview_style = match self.overview_style {
            OverviewStyle::Stack => OverviewStyle::Cube,
            OverviewStyle::Cube => OverviewStyle::Stack,
        };
        self.reset_overview_style_motion();
        if self.cube.open {
            // Quick pop/fade transition when switching styles while open.
            self.cube.anim = self.cube.anim.min(0.78);
            self.cube.last_tick = Instant::now();
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn cube_close(&mut self) {
        self.cube.open = false;
        self.cube.pending_switch = None;
        self.cube.transient_switch = false;
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.stack_scroll_vel = 0.0;
        self.cube.hover_style = false;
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
        if self.overview_style == OverviewStyle::Cube {
            let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
            self.cube.target_angle = target;
        }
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
        let next = if self.overview_style == OverviewStyle::Stack {
            (cur as isize + delta).clamp(0, (n - 1) as isize) as usize
        } else {
            (cur as isize + delta).rem_euclid(n as isize) as usize
        };
        self.cube_set_selected(next);
    }

    /// Ctrl+Shift+Left/Right: rotate the terminal content directly to the
    /// neighbouring tab (no cube chrome), then activate that tab.
    pub(super) fn switch_tab_rotate(&mut self, delta: isize) {
        let n = self.tabs.len();
        if n < 2 {
            return;
        }
        if self.cube.open {
            self.cube_select_step(delta);
            return;
        }
        if self.tab_rotate.is_some() {
            self.finish_tab_rotate();
        }
        let cur = self.tab_index(self.active_tab).unwrap_or(0);
        let next = ((cur as isize + delta).rem_euclid(n as isize)) as usize;
        let from = self.active_tab;
        let to = self.tabs[next];
        if from == to {
            return;
        }
        let now = Instant::now();
        // Make sure both faces have fresh live previews before the rotation
        // starts (the animation itself only samples those two textures).
        self.render_preview_for_tab(from, now);
        self.render_preview_for_tab(to, now);
        self.tab_rotate = Some(TabRotate {
            from,
            to,
            delta,
            start: Instant::now(),
        });
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn update_tab_rotate(&mut self, now: Instant) {
        let done = self.tab_rotate.as_ref().is_some_and(|rot| {
            now.saturating_duration_since(rot.start).as_secs_f32() >= TAB_ROTATE_SECS
        });
        if done {
            self.finish_tab_rotate();
        }
    }

    pub(super) fn finish_tab_rotate(&mut self) {
        let Some(rot) = self.tab_rotate.take() else {
            return;
        };
        if self.active_tab == rot.from
            && self.tabs.contains(&rot.from)
            && self.tabs.contains(&rot.to)
        {
            self.activate_tab(rot.to);
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    /// Render one animation frame of the direct tab-content rotation: two
    /// fullscreen-sized adjacent faces rotating around a vertical axis.
    pub(super) fn render_tab_rotate_frame(&mut self, now: Instant) {
        let Some(rot) = self.tab_rotate.as_ref() else {
            return;
        };
        let from = rot.from;
        let to = rot.to;
        let delta = rot.delta;
        let start = rot.start;
        let workspace_no = self.tab_index(to).map(|i| i + 1).unwrap_or(1);
        let workspace_total = self.tabs.len();
        let cfg = self.config.clone();
        self.taa_reset_pending = false;
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let (win_w, win_h) = st.renderer.size();
        if win_w == 0 || win_h == 0 {
            return;
        }
        let w = win_w as f32;
        let h = win_h as f32;
        let t =
            (now.saturating_duration_since(start).as_secs_f32() / TAB_ROTATE_SECS).clamp(0.0, 1.0);
        let elastic = cfg.ui.spring_animations;
        let e = if elastic {
            anim::ease_out_back(t)
        } else {
            anim::ease_in_out_cubic(t)
        };
        let view = CubeView::fullscreen(w, h);
        let hh = view.hh;
        // Current face rotates out in the opposite direction; target rotates in.
        let a_cur = -delta as f32 * e * std::f32::consts::FRAC_PI_2;
        let a_tgt = delta as f32 * (1.0 - e) * std::f32::consts::FRAC_PI_2;
        let pts = [(-1.0f32, -hh), (1.0, -hh), (1.0, hh), (-1.0, hh)];

        let mut faces: Vec<(u64, f32, f32, [[f32; 4]; 4], [[f32; 4]; 4])> = Vec::new();
        for (key, a) in [(from, a_cur), (to, a_tgt)] {
            let (_, depth) = view.project(a, 0.0, 0.0, 0.0);
            let mut clip = [[0.0f32; 4]; 4];
            for (ci, (lx, ly)) in pts.iter().enumerate() {
                clip[ci] = view.clip(a, 0.0, *lx, *ly);
            }
            // Neutral direction shading; content stays crisp and borderless.
            let shade = (0.72 + 0.28 * a.cos().max(0.0)).clamp(0.55, 1.0);
            let mut tint = [[0.0f32; 4]; 4];
            for (ci, t) in tint.iter_mut().enumerate() {
                let top = ci < 2;
                let s = (shade + if top { 0.025 } else { -0.025 }).clamp(0.45, 1.0);
                *t = [s * 1.01, s, s * 0.985, 1.0];
            }
            faces.push((key, a, depth, clip, tint));
        }
        faces.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));

        let transparent = st.renderer.is_transparent();
        let opacity = if transparent {
            self.config.window.opacity.clamp(0.1, 1.0)
        } else {
            1.0
        };
        let bg = lin_rgba(st.term.theme.background, opacity);
        let mut frame = Frame::default();
        // Keep the window's opacity during the transition: leave the clear
        // transparent so faces carry the terminal alpha without stacking a
        // second opaque background underneath them.
        frame.clear = if transparent {
            [0.0, 0.0, 0.0, 0.0]
        } else {
            premul(bg)
        };
        frame.anti_alias = true;
        for (key, _a, _depth, clip, tint) in faces {
            frame.cube_faces.push(CubeFaceDraw {
                key,
                clip,
                tint,
                selected: 0.0,
                alpha: 1.0,
                header_h: 0.0,
                chrome: 0.0,
                shape: [0.0; 4],
            });
        }
        let scale = st.scale_factor.clamp(0.75, 2.5);
        let badge = format!("工作区 {workspace_no} / {workspace_total}");
        draw_workspace_badge(
            st,
            &mut frame,
            &badge,
            w * 0.5,
            h - 46.0 * scale,
            scale,
            1.0,
        );
        super::render::draw_custom_titlebar(st, &cfg, &mut frame);
        if let Err(e) = st.renderer.render(&frame) {
            log::error!("render error: {e:#}");
        }
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_create_tab(&mut self) {
        let Some(new_id) = self.create_tab() else {
            return;
        };
        self.cube.appear_pending.insert(new_id);
        let n = self.tabs.len();
        let idx = n - 1;
        self.cube.open = true;
        self.cube.transient_switch = false;
        self.cube.selected = idx;
        if self.overview_style == OverviewStyle::Cube {
            let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
            self.cube.target_angle = target;
        }
        self.cube.pending_switch = None;
        self.last_preview_update = super::instant_ago(Duration::from_secs(5));
        self.preview_cursor = idx;
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn cube_close_tab(&mut self, idx: usize) {
        let old_selected = self.cube.selected;
        let old_scroll = self.cube.stack_scroll;
        let old_style = self.overview_style;
        let Some(&id) = self.tabs.get(idx) else {
            return;
        };
        let old_key = id;
        let cube_corners = self.cube.last_face_quads.get(&old_key).copied();
        let shifted_keys: Vec<u64> = self.tabs.iter().skip(idx + 1).copied().collect();
        self.close_tab(id);
        if self.quit_requested || self.tabs.is_empty() {
            return;
        }
        let now = Instant::now();
        let hold_until = now + std::time::Duration::from_secs_f32(DELETE_ANIM_SECS);
        self.cube.anim_hold_until = Some(
            self.cube
                .anim_hold_until
                .map_or(hold_until, |old| old.max(hold_until)),
        );
        self.cube.closing.push(ClosingItem {
            key: old_key,
            start: now,
            style: old_style,
            old_index: idx,
            old_scroll,
            cube_corners,
        });
        if old_style == OverviewStyle::Stack {
            for key in shifted_keys {
                if self.tabs.contains(&key) {
                    self.cube.shift_anims.push(ShiftAnim {
                        key,
                        start: now,
                        amount: 1.0,
                        delay: DELETE_ANIM_SECS,
                    });
                }
            }
        }
        self.cube.appear_pending.remove(&old_key);
        self.cube.appear.retain(|(k, _)| *k != old_key);
        self.cube.last_face_quads.remove(&old_key);
        let n = self.tabs.len();
        // Keep the overview highlight where the user expects it:
        // - deleting the highlighted tab selects the next tab at the same slot
        //   (or the new last tab when deleting the last one);
        // - closing a different tab (e.g. via face ×) keeps the highlighted tab
        //   selected, shifting its index if an earlier tab was removed.
        let selected = if idx == old_selected {
            idx.min(n - 1)
        } else if idx < old_selected {
            (old_selected - 1).min(n - 1)
        } else {
            old_selected.min(n - 1)
        };
        self.cube.selected = selected;
        if self.overview_style == OverviewStyle::Cube {
            let target = nearest_angle(cube_target_angle(selected, n), self.cube.angle);
            self.cube.target_angle = target;
        } else if idx < old_selected {
            // A tab before the highlighted one was removed: keep the same
            // visual card under the cursor while the layout shifts.
            self.cube.stack_scroll = (self.cube.stack_scroll - 1.0).max(0.0);
            self.cube.stack_scroll_vel = 0.0;
        } else {
            // Keep the old scroll during the short delete hold; the spring
            // (and delayed ShiftAnims) smoothly switch after the ghost fades.
            self.cube.stack_scroll_vel = 0.0;
        }
        self.cube.pending_switch = None;
        self.last_preview_update = super::instant_ago(Duration::from_secs(5));
        self.preview_cursor = selected;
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
                let idx = self.cube.selected.min(self.tabs.len().saturating_sub(1));
                self.cube_close_tab(idx);
            }
            WinitKey::Character(s) => match s.as_str() {
                "n" | "N" | "+" | "=" => self.cube_create_tab(),
                "x" | "X" => {
                    let idx = self.cube.selected;
                    self.cube_close_tab(idx);
                }
                "s" | "S" => self.toggle_overview_style(),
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
                if self.overview_style == OverviewStyle::Stack {
                    let w = win_size.0.max(1.0);
                    let step = (w * 0.62 * 0.64).max(80.0);
                    let max_scroll = self.tabs.len().saturating_sub(1) as f32;
                    self.cube.stack_scroll =
                        (self.cube.stack_scroll - dx / step).clamp(-0.30, max_scroll + 0.30);
                    self.cube.stack_scroll_vel = 0.0;
                    self.cube.selected =
                        self.cube.stack_scroll.round().clamp(0.0, max_scroll) as usize;
                } else {
                    if invert_y {
                        dy = -dy;
                    }
                    // Dragging left rotates clockwise, dragging right
                    // counter-clockwise (invert via cube_invert_x).
                    let angle = self.cube.angle + dx * 0.006;
                    self.cube.angle = angle;
                    self.cube.target_angle = angle;
                    self.cube.angle_vel = 0.0;
                    let pitch =
                        (self.cube.pitch + dy * 0.005).clamp(-CUBE_PITCH_LIMIT, CUBE_PITCH_LIMIT);
                    self.cube.pitch = pitch;
                    self.cube.target_pitch = pitch;
                    self.cube.pitch_vel = 0.0;
                }
            }
            need_redraw = true;
        } else {
            let prev = (
                self.cube.hover_close,
                self.cube.hover_face,
                self.cube.hover_plus,
                self.cube.hover_style,
            );
            let hover_style = rect_contains(self.cube.style_rect, x, y);
            let mut hover_close = None;
            if !hover_style {
                for &(idx, rect) in &self.cube.close_rects {
                    if rect_contains(rect, x, y) {
                        hover_close = Some(idx);
                        break;
                    }
                }
            }
            let mut hover_face = None;
            if !hover_style && hover_close.is_none() && !rect_contains(self.cube.plus_rect, x, y) {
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
            self.cube.hover_style = hover_style;
            if prev
                != (
                    self.cube.hover_close,
                    self.cube.hover_face,
                    self.cube.hover_plus,
                    self.cube.hover_style,
                )
            {
                need_redraw = true;
            }
            if let Some(w) = &self.window {
                let icon = if hover_close.is_some() || hover_plus || hover_style {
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
                if rect_contains(self.cube.style_rect, x, y) {
                    self.toggle_overview_style();
                    return;
                }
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
                        if self.overview_style == OverviewStyle::Stack {
                            let max_scroll = n.saturating_sub(1) as f32;
                            let idx =
                                self.cube.stack_scroll.round().clamp(0.0, max_scroll) as usize;
                            self.cube.selected = idx;
                            self.cube.stack_scroll_vel = 0.0;
                        } else {
                            let (step, _) = cube_prism(n);
                            let raw = (CUBE_VIEW_TILT - self.cube.angle) / step;
                            let idx = (raw.round() as isize).rem_euclid(n as isize) as usize;
                            self.cube.selected = idx;
                            self.cube.target_angle =
                                nearest_angle(cube_target_angle(idx, n), self.cube.angle);
                            self.cube.angle_vel = 0.0;
                            self.cube.target_pitch = self.cube.pitch;
                        }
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
        if delta_y.abs() > 0.001 {
            if self.overview_style == OverviewStyle::Stack {
                let delta = if delta_y > 0.0 { -1 } else { 1 };
                self.cube_select_step(delta);
            } else {
                let factor = (delta_y * 0.12).exp();
                let z = (self.cube.zoom_target * factor).clamp(CUBE_ZOOM_MIN, CUBE_ZOOM_MAX);
                self.cube.zoom_target = z;
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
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
        if self.overview_style == OverviewStyle::Cube {
            let target = nearest_angle(cube_target_angle(idx, n), self.cube.angle);
            self.cube.target_angle = target;
        } else {
            self.cube.stack_scroll = self
                .cube
                .stack_scroll
                .clamp(-0.3, (n.saturating_sub(1)) as f32 + 0.3);
        }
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
        if self.overview_style == OverviewStyle::Stack {
            let was_open = self.cube.open;
            let id = self.tabs[target_idx];
            self.activate_tab(id);
            self.cube.selected = target_idx;
            if was_open {
                self.cube.pending_switch = None;
                self.cube.last_tick = Instant::now();
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            return;
        }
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
            self.cube.zoom = 1.0;
            self.cube.zoom_target = 1.0;
            self.cube.zoom_vel = 0.0;
        }
        self.cube.pending_switch = Some(target_idx);
        self.cube.drag = None;
        self.cube.drag_outside = false;
        self.cube.last_tick = Instant::now();
        self.last_preview_update = super::instant_ago(Duration::from_secs(5));
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    pub(super) fn draw_cube_overlay(
        &mut self,
        frame: &mut Frame,
        cfg: &Config,
        now: Instant,
        jitter: [f32; 2],
    ) {
        if self.cube.anim <= 0.001 && !self.cube.open {
            self.cube.face_hits.clear();
            self.cube.close_rects.clear();
            self.cube.plus_rect = [0.0; 4];
            self.cube.style_rect = [0.0; 4];
            return;
        }
        let anim = self.cube.anim.clamp(0.0, 1.0);
        if anim <= 0.001 || self.tabs.is_empty() {
            return;
        }
        let elastic = cfg.ui.spring_animations;
        let geom_anim = if elastic {
            anim::ease_out_back(anim)
        } else {
            anim
        };
        frame.cube_blur = anim;
        let style = self.overview_style;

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
                    active: id == self.active_tab,
                });
            }
        }
        let n = tab_ids.len();
        while faces_data.len() < n {
            faces_data.push(FaceData {
                title: cfg.window.title.clone(),
                fg: 0xdcdfe4,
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

        if style == OverviewStyle::Stack {
            let cube = &mut self.cube;
            draw_stack_overview(
                frame,
                cube,
                st,
                &tab_ids,
                &faces_data,
                anim,
                geom_anim,
                elastic,
                scale,
                now,
            );
            return;
        }

        // Layout: hint line at the top, new-tab pill anchored near the bottom,
        // and the cube fitted inside the space in between.
        let hint_y = st.titlebar_h + 16.0 * scale;
        let top_margin = hint_y + st.font.cell_h + 10.0 * scale;
        let btn_label = format!("+ 新建标签页 ({})", n);
        let btn_h = (34.0 * scale).min((h - 8.0 * scale).max(18.0));
        let btn_margin_y = (10.0 * scale).min(h * 0.03).max(4.0);
        let btn_y = (h - btn_h - btn_margin_y).max(btn_margin_y);
        let avail_w = (w - 24.0 * scale).max(40.0);
        let avail_h = ((btn_y - 10.0 * scale) - top_margin).max(40.0);
        let fit_scale = (avail_h / h).min(avail_w / w).clamp(0.08, 1.0);
        let cx = w * 0.5;
        let cy = top_margin + avail_h * 0.5;
        let zoom = self.cube.zoom * (0.82 + 0.18 * geom_anim);
        let view = CubeView::new(w, h, cx, cy, fit_scale, zoom, n, jitter);
        let hh = view.hh;
        let d = view.d;
        // Front-face size fraction (at yaw 0) used for shadow sizing.
        let front_frac =
            (view.hh / (CUBE_FOV_DEG * 0.5).to_radians().tan()) / (view.cam_d - d).max(CUBE_NEAR);
        let vis_w = w * front_frac;
        let vis_h = h * front_frac;

        let cube = &mut self.cube;
        let angle = cube.angle;
        let pitch = cube.pitch;
        let (step, _) = cube_prism(n);

        // Soft ground shadow + tighter contact shadow behind the cube.
        let shadow_w = vis_w * 0.86;
        let shadow_h = vis_h * 0.20;
        frame.cube_ui_bg.push(UiInstance::glow(
            cx - shadow_w * 0.5 + vis_w * 0.015,
            cy + vis_h * 0.36,
            shadow_w,
            shadow_h,
            shadow_h * 0.5,
            lin_rgba(0x000000, 0.40 * anim),
            36.0 * scale,
        ));
        frame.cube_ui_bg.push(UiInstance::glow(
            cx - vis_w * 0.28,
            cy + vis_h * 0.415,
            vis_w * 0.56,
            vis_h * 0.05,
            vis_h * 0.025,
            lin_rgba(0x000000, 0.32 * anim),
            18.0 * scale,
        ));

        struct ProjectedFace {
            idx: usize,
            a: f32,
            facing: f32,
            depth: f32,
            corners: [[f32; 2]; 4],
            clip: [[f32; 4]; 4],
            face_w_px: f32,
            face_h_px: f32,
        }

        let mut faces: Vec<ProjectedFace> = Vec::with_capacity(n);
        for i in 0..n {
            let a = i as f32 * step + angle;
            let pts = [(-1.0f32, -hh), (1.0f32, -hh), (1.0f32, hh), (-1.0f32, hh)];
            let mut corners = [[0.0f32; 2]; 4];
            let mut clip = [[0.0f32; 4]; 4];
            let mut min_depth = f32::MAX;
            for (ci, (lx, ly)) in pts.iter().enumerate() {
                let (p, depth) = view.project(a, pitch, *lx, *ly);
                corners[ci] = p;
                clip[ci] = view.clip(a, pitch, *lx, *ly);
                min_depth = min_depth.min(depth);
            }
            if min_depth <= CUBE_NEAR + 0.001 || quad_area(&corners).abs() < 0.75 {
                continue;
            }
            let (_, depth) = view.project(a, pitch, 0.0, 0.0);
            let (sa, ca) = a.sin_cos();
            let (_, cp) = pitch.sin_cos();
            let facing = view.cam_d * ca * cp - d;
            let face_w_px =
                ((dist2(corners[0], corners[1]) + dist2(corners[3], corners[2])) * 0.5).max(1.0);
            let face_h_px =
                ((dist2(corners[0], corners[3]) + dist2(corners[1], corners[2])) * 0.5).max(1.0);
            let _ = sa;
            faces.push(ProjectedFace {
                idx: i,
                a,
                facing,
                depth,
                corners,
                clip,
                face_w_px,
                face_h_px,
            });
        }
        // Painter's algorithm: far faces first, near faces last. Both sides of
        // every face are drawn (KDE's cube uses NoCulling), so tabs on the far
        // side remain visible through the gaps between faces.
        faces.sort_by(|a, b| {
            b.depth
                .partial_cmp(&a.depth)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let light = {
            let v = [-0.35f32, -0.55f32, -0.76f32];
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / len, v[1] / len, v[2] / len]
        };
        let (sp, cp) = pitch.sin_cos();

        cube.last_face_quads.retain(|k, _| tab_ids.contains(k));
        let appear_now = now;
        let holding = cube.anim_hold_until.is_some_and(|until| now < until);
        let mut face_hits: Vec<CubeFaceHit> = Vec::new();
        let mut close_rects: Vec<(usize, [f32; 4])> = Vec::new();
        for f in &faces {
            let data = &faces_data[f.idx];
            let selected = !holding && f.idx == cube.selected;
            let front_side = f.facing > 0.0;
            let dragged = cube
                .drag
                .as_ref()
                .is_some_and(|d| d.dragging_tab && d.face == Some(f.idx));
            let (sa, ca) = f.a.sin_cos();
            let normal = [sa, ca * sp, -ca * cp];
            let lit_n = if front_side {
                normal
            } else {
                [-normal[0], -normal[1], -normal[2]]
            };
            let ndl = (lit_n[0] * light[0] + lit_n[1] * light[1] + lit_n[2] * light[2]).max(0.0);
            // Game-like neutral global illumination: sky hemisphere ambient +
            // key light, with deeper/occluded back faces much darker. No
            // coloured accent light.
            let sky = (0.5 - 0.5 * lit_n[1]).clamp(0.0, 1.0);
            let mut base = if front_side {
                0.34 + 0.16 * sky + 0.62 * ndl
            } else {
                0.24 + 0.08 * sky + 0.36 * ndl
            };
            if selected {
                base += 0.03;
            }
            if dragged {
                // Dragged tab dims while being torn out / moved.
                base *= 0.40;
            }
            let mut tint = [[0.0f32; 4]; 4];
            for (ci, t) in tint.iter_mut().enumerate() {
                let top = ci < 2;
                let left = ci == 0 || ci == 3;
                let mut s =
                    base + if top { 0.04 } else { -0.045 } + if left { 0.02 } else { -0.02 };
                s = s.clamp(0.12, 1.08);
                *t = [s * 1.01, s, s * 0.985, 1.0];
            }
            let header_px = (30.0 * scale).min(f.face_h_px * 0.22).max(14.0 * scale);
            let header_h = (header_px / f.face_h_px).clamp(0.02, 0.30);
            let appear_alpha = cube
                .appear
                .iter()
                .find(|(k, _)| *k == tab_ids[f.idx])
                .map(|(_, start)| {
                    anim::progress_out(
                        (appear_now.saturating_duration_since(*start).as_secs_f32()
                            / APPEAR_ANIM_SECS)
                            .clamp(0.0, 1.0),
                        elastic,
                    )
                    .clamp(0.0, 1.0)
                })
                .unwrap_or(1.0);
            cube.last_face_quads.insert(tab_ids[f.idx], f.corners);
            let alpha = anim * appear_alpha * if dragged { 0.72 } else { 1.0 };
            frame.cube_faces.push(CubeFaceDraw {
                key: tab_ids[f.idx],
                clip: f.clip,
                tint,
                selected: if selected { 1.0 } else { 0.0 },
                alpha,
                header_h,
                chrome: 1.0,
                shape: [0.0; 4],
            });
            face_hits.push(CubeFaceHit {
                index: f.idx,
                corners: f.corners,
            });

            // Header text / close button only on outward-facing, non-dragged
            // faces. Back sides show just the mirrored preview.
            if !front_side || dragged || f.face_w_px < 24.0 * scale {
                continue;
            }

            let header_y = -hh + hh * header_h;
            let (_, center_depth) = view.project(f.a, pitch, 0.0, header_y);
            let px_per_unit = (view.focal / center_depth.max(CUBE_NEAR)).max(0.01);

            // Close button near the top-right of the header.
            let bsz = (11.0 * scale).min(header_px * 0.36).max(6.5);
            let show_close = f.face_w_px > bsz * 4.5;
            if show_close {
                let inset_px = header_px * 0.58;
                let lx_btn = 1.0 - inset_px / px_per_unit;
                let (btn_center, _) = view.project(f.a, pitch, lx_btn, header_y);
                let hovered = cube.hover_close == Some(f.idx);
                let bcol = if hovered {
                    lin_rgba(0xe06c75, 0.98 * anim)
                } else {
                    lin_rgba(0x000000, 0.44 * anim)
                };
                frame.cube_ui.push(UiInstance::rounded(
                    btn_center[0] - bsz,
                    btn_center[1] - bsz,
                    bsz * 2.0,
                    bsz * 2.0,
                    bsz * 0.45,
                    bcol,
                ));
                close_rects.push((
                    f.idx,
                    [
                        btn_center[0] - bsz * 1.15,
                        btn_center[1] - bsz * 1.15,
                        bsz * 2.3,
                        bsz * 2.3,
                    ],
                ));
                let xw = ui_text_width(&st.font, "×");
                let xbase = btn_center[1] - st.font.cell_h * 0.5 + st.font.baseline;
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
            }

            // Title centered in the space left of the close button.
            let reserved_px = if show_close {
                header_px * 0.58 + bsz + 4.0 * scale
            } else {
                0.0
            };
            let budget = (f.face_w_px - reserved_px - 8.0 * scale).max(0.0);
            let max_cells = (budget / st.font.cell_w.max(1.0)).floor() as usize;
            if max_cells >= 3 {
                let prefix = if data.active { "● " } else { "" };
                let title = truncate_cells(&format!("{prefix}{}", data.title), max_cells);
                if !title.is_empty() {
                    let lx_title = -reserved_px / f.face_w_px.max(1.0);
                    let (title_pos, _) = view.project(f.a, pitch, lx_title, header_y);
                    let text_w = ui_text_width(&st.font, &title);
                    let baseline = title_pos[1] - st.font.cell_h * 0.5 + st.font.baseline;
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
            }
        }
        // Closing cube-face ghosts shrink/fade and drift up.
        for ghost in cube.closing.clone() {
            let Some(corners) = ghost.cube_corners else {
                continue;
            };
            if ghost.style != OverviewStyle::Cube {
                continue;
            }
            let t = (now.saturating_duration_since(ghost.start).as_secs_f32() / DELETE_ANIM_SECS)
                .clamp(0.0, 1.0);
            let ease = anim::progress_out(t, elastic);
            let shrink = 1.0 - 0.08 * ease;
            let cxm = (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]) * 0.25;
            let cym = (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]) * 0.25;
            let lift = 10.0 * scale * ease;
            let mut clip = [[0.0f32; 4]; 4];
            for (i, p) in corners.iter().enumerate() {
                let sx = cxm + (p[0] - cxm) * shrink;
                let sy = cym + (p[1] - cym) * shrink - lift;
                clip[i] = [2.0 * sx / w - 1.0, 1.0 - 2.0 * sy / h, 0.0, 1.0];
            }
            let alpha = anim * (1.0 - t).powi(2).max(0.0);
            frame.cube_faces.push(CubeFaceDraw {
                key: ghost.key,
                clip,
                tint: [[1.0, 1.0, 1.0, 1.0]; 4],
                selected: 0.0,
                alpha,
                header_h: 0.0,
                chrome: 0.0,
                shape: [0.0; 4],
            });
        }

        cube.face_hits = face_hits;
        cube.close_rects = close_rects;

        // Plus button anchored inside the window.
        let btn_w =
            (ui_text_width(&st.font, &btn_label) + 34.0 * scale).min((w - 16.0 * scale).max(40.0));
        let btn_x = (w - btn_w) * 0.5;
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
            lin_rgba(if hovered { 0xcfd3da } else { 0x767d8b }, 0.95 * anim),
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

        let shown_idx = if cube.drag.is_some() {
            let raw = (CUBE_VIEW_TILT - cube.angle) / step;
            (raw.round() as isize).rem_euclid(n as isize) as usize
        } else {
            cube.selected.min(n.saturating_sub(1))
        };
        let osd = format!("工作区 {} / {}", shown_idx + 1, n);
        let osd_y = (btn_y - 34.0 * scale).max(st.titlebar_h + 44.0 * scale);
        draw_workspace_badge(st, frame, &osd, w * 0.5, osd_y, scale, anim);

        let style_reserved = draw_style_toggle(frame, st, cube, style, scale, anim);
        let hint_limit = (w - 2.0 * (style_reserved + 6.0 * scale)).max(120.0 * scale);
        let hint_full = "概览 · ←/→ 旋转 · 滚轮缩放 · 拖动倾斜 · Enter/点击切换 · × 删除 · 拖出撕下/移动 · S 样式 · Esc 关闭";
        let hint_short = "概览 · ←/→ · 滚轮缩放 · 拖动 · Enter 切换 · × 删除 · S 样式 · Esc";
        let hint_candidates = [hint_full, hint_short];
        let mut hint = hint_full;
        for candidate in hint_candidates {
            if ui_text_width(&st.font, candidate) <= hint_limit {
                hint = candidate;
                break;
            }
        }
        let hint_w = ui_text_width(&st.font, hint);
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
        let _ = now;
    }
}

/// Top-right overview style toggle pill. Returns the reserved horizontal
/// width so the top hint line can avoid overlapping it.
fn draw_style_toggle(
    frame: &mut Frame,
    st: &mut State,
    cube: &mut CubeState,
    style: OverviewStyle,
    scale: f32,
    anim: f32,
) -> f32 {
    let (win_w, _) = st.renderer.size();
    let w = win_w as f32;
    let label = match style {
        OverviewStyle::Stack => "概览样式：堆叠",
        OverviewStyle::Cube => "概览样式：立方体",
    };
    let text_w = ui_text_width(&st.font, label);
    let h = 24.0 * scale;
    let bw = text_w + 20.0 * scale;
    let x = (w - bw - 12.0 * scale).max(4.0 * scale);
    let y = st.titlebar_h + 10.0 * scale;
    cube.style_rect = [x, y, bw, h];
    let hovered = cube.hover_style;
    let theme = st.term.theme.clone();
    frame.cube_ui.push(UiInstance::rounded(
        x,
        y,
        bw,
        h,
        h * 0.5,
        lin_rgba(if hovered { 0x3b4354 } else { 0x20242c }, 0.88 * anim),
    ));
    frame.cube_ui.push(UiInstance::border(
        x,
        y,
        bw,
        h,
        h * 0.5,
        1.0 * scale,
        lin_rgba(if hovered { 0xcfd3da } else { 0x5d6675 }, 0.85 * anim),
    ));
    let baseline = y + (h - st.font.cell_h) * 0.5 + st.font.baseline;
    st.renderer.push_ui_text(
        &mut st.font,
        &mut frame.cube_glyphs,
        x + (bw - text_w) * 0.5,
        baseline,
        label,
        lin_rgba(theme.foreground, 0.90 * anim),
        false,
        false,
    );
    bw + 16.0 * scale
}

/// iOS-style stacked tab overview: live rounded preview cards in a
/// horizontal overlapping carousel with perspective scaling.
#[allow(clippy::too_many_arguments)]
fn draw_stack_overview(
    frame: &mut Frame,
    cube: &mut CubeState,
    st: &mut State,
    tab_ids: &[u64],
    faces_data: &[FaceData],
    anim: f32,
    geom_anim: f32,
    elastic: bool,
    scale: f32,
    now: Instant,
) {
    let n = tab_ids.len();
    if n == 0 {
        return;
    }
    let (win_w, win_h) = st.renderer.size();
    let w = win_w as f32;
    let h = win_h as f32;
    if w <= 0.0 || h <= 0.0 {
        return;
    }

    let hint_y = st.titlebar_h + 16.0 * scale;
    let top_margin = hint_y + st.font.cell_h + 10.0 * scale;
    let btn_label = format!("+ 新建标签页 ({})", n);
    let btn_h = (34.0 * scale).min((h - 8.0 * scale).max(18.0));
    let btn_margin_y = (10.0 * scale).min(h * 0.03).max(4.0);
    let btn_y = (h - btn_h - btn_margin_y).max(btn_margin_y);
    let osd_y = (btn_y - 26.0 * scale - 8.0 * scale).max(top_margin + 40.0 * scale);
    let card_top = top_margin + 30.0 * scale;
    let card_bottom = (osd_y - 10.0 * scale).max(card_top + 40.0 * scale);
    let avail_h = (card_bottom - card_top).max(40.0);
    let card_frac = ((avail_h * 0.94) / h).clamp(0.18, 0.62);
    let card_w = card_frac * w;
    let card_h = card_frac * h;
    let cx = w * 0.5;
    let cy = card_top + avail_h * 0.5;

    let mut shift_map: HashMap<u64, f32> = HashMap::new();
    for sh in &cube.shift_anims {
        let elapsed = now.saturating_duration_since(sh.start).as_secs_f32();
        let t = ((elapsed - sh.delay) / SHIFT_ANIM_SECS).clamp(0.0, 1.0);
        let rem = sh.amount * (1.0 - anim::progress_out(t, elastic));
        if rem > 0.0001 {
            *shift_map.entry(sh.key).or_insert(0.0) += rem;
        }
    }
    let mut appear_map: HashMap<u64, f32> = HashMap::new();
    for &(key, start) in &cube.appear {
        let t =
            (now.saturating_duration_since(start).as_secs_f32() / APPEAR_ANIM_SECS).clamp(0.0, 1.0);
        appear_map.insert(key, t);
    }

    let card_geom = |d: f32| -> (f32, f32, f32, f32, f32) {
        let ad = d.abs();
        let depth_scale = 1.0 / (1.0 + 0.18 * ad);
        let spread = if ad <= 1.0 {
            0.64 * ad
        } else {
            0.64 * ad - 0.08 * ad * (ad - 1.0).min(2.0)
        };
        let offset = spread * card_w * d.signum();
        let pop = 0.88 + 0.12 * geom_anim;
        let sc = depth_scale * pop;
        let cw = card_w * sc;
        let ch = card_h * sc;
        let x = cx + offset;
        let y = cy + ad.min(2.0) * 7.0 * scale + (1.0 - geom_anim) * 30.0 * scale;
        (x, y, cw, ch, sc)
    };

    // (index, d, x, y, cw, ch, sc, appear_ease)
    let mut items: Vec<(usize, f32, f32, f32, f32, f32, f32, f32)> = Vec::new();
    let scroll = cube.stack_scroll;
    for i in 0..n {
        let key = tab_ids[i];
        let shift = shift_map.get(&key).copied().unwrap_or(0.0);
        let d = i as f32 - scroll + shift;
        let ad = d.abs();
        if ad > 3.4 {
            continue;
        }
        let (appear_ease, appear_s) = match appear_map.get(&key).copied() {
            Some(t) => {
                let e = anim::progress_out(t, elastic);
                (e.clamp(0.0, 1.0), 0.86 + 0.14 * e)
            }
            None => (1.0, 1.0),
        };
        let (x, y0, cw0, ch0, sc0) = card_geom(d);
        let cw = cw0 * appear_s;
        let ch = ch0 * appear_s;
        let sc = sc0 * appear_s;
        let y = y0 + (1.0 - appear_ease) * 16.0 * scale;
        items.push((i, d, x, y, cw, ch, sc, appear_ease));
    }
    items.sort_by(|a, b| {
        b.1.abs()
            .partial_cmp(&a.1.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    // Soft card shadows underneath the whole stack.
    for &(i, d, x, y, cw, ch, sc, appear_ease) in &items {
        let ad = d.abs();
        let depth_alpha = (1.0 - 0.12 * ad.min(2.0)).clamp(0.6, 1.0);
        let dragged = cube
            .drag
            .as_ref()
            .is_some_and(|dr| dr.dragging_tab && dr.face == Some(i));
        let a = if dragged {
            0.18 * anim * appear_ease
        } else {
            0.46 * anim * depth_alpha * appear_ease
        };
        let radius = 16.0 * scale * sc;
        frame.cube_ui_bg.push(UiInstance::glow(
            x - cw * 0.5,
            y - ch * 0.5 + 10.0 * scale * sc,
            cw,
            ch,
            radius,
            lin_rgba(0x000000, a),
            (24.0 * scale * sc).max(6.0),
        ));
    }

    let mut face_hits: Vec<CubeFaceHit> = Vec::new();
    let mut close_rects: Vec<(usize, [f32; 4])> = Vec::new();
    for &(i, d, x, y, cw, ch, sc, appear_ease) in &items {
        let ad = d.abs();
        let data = &faces_data[i];
        let holding = cube.anim_hold_until.is_some_and(|until| now < until);
        let selected = !holding && i == cube.selected;
        let dragged = cube
            .drag
            .as_ref()
            .is_some_and(|dr| dr.dragging_tab && dr.face == Some(i));
        let shade = if dragged {
            0.40
        } else if selected {
            1.0
        } else {
            1.0 - 0.08 * (ad.min(2.0) / 2.0)
        };
        let tint = [[shade, shade * 0.998, shade * 0.99, 1.0]; 4];
        let depth_alpha = (1.0 - 0.10 * ad.min(2.0)).clamp(0.65, 1.0);
        let alpha = anim * depth_alpha * appear_ease * if dragged { 0.72 } else { 1.0 };
        let x0 = x - cw * 0.5;
        let y0 = y - ch * 0.5;
        let x1 = x + cw * 0.5;
        let y1 = y + ch * 0.5;
        let ndc = |sx: f32, sy: f32| [2.0 * sx / w - 1.0, 1.0 - 2.0 * sy / h, 0.0, 1.0];
        let clip = [ndc(x0, y0), ndc(x1, y0), ndc(x1, y1), ndc(x0, y1)];
        let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let radius_px = (16.0 * scale * sc).max(3.0);
        frame.cube_faces.push(CubeFaceDraw {
            key: tab_ids[i],
            clip,
            tint,
            selected: if selected { 1.0 } else { 0.0 },
            alpha,
            header_h: 0.0,
            chrome: 0.0,
            shape: [radius_px, cw.max(1.0), ch.max(1.0), scale * sc],
        });
        face_hits.push(CubeFaceHit { index: i, corners });

        // Card title pill above the card (truncated to card width).
        if !dragged && ad < 2.7 {
            let pill_y = y0 - 30.0 * scale;
            let max_cells = ((cw * 0.84) / st.font.cell_w.max(1.0)).floor() as usize;
            if max_cells >= 4 && pill_y > st.titlebar_h + 8.0 * scale {
                let prefix = if data.active { "● " } else { "" };
                let title = truncate_cells(&format!("{prefix}{}", data.title), max_cells);
                if !title.is_empty() {
                    draw_workspace_badge(
                        st,
                        frame,
                        &title,
                        x,
                        pill_y,
                        scale,
                        anim * depth_alpha * appear_ease * 0.95,
                    );
                }
            }
        }

        // Close button only on the selected card (avoids side-card buttons
        // floating over the centre card in the shared UI pass).
        if selected && !dragged && cw > 64.0 * scale && ch > 48.0 * scale {
            let bsz = (10.5 * scale * sc.sqrt()).max(7.0);
            let pad = (13.0 * scale * sc).max(8.0);
            let bx = x1 - pad - bsz;
            let by = y0 + pad + bsz;
            let hovered = cube.hover_close == Some(i);
            let bcol = if hovered {
                lin_rgba(0xe06c75, 0.98 * anim)
            } else {
                lin_rgba(0x000000, 0.44 * anim)
            };
            frame.cube_ui.push(UiInstance::rounded(
                bx - bsz,
                by - bsz,
                bsz * 2.0,
                bsz * 2.0,
                bsz * 0.5,
                bcol,
            ));
            close_rects.push((i, [bx - bsz * 1.2, by - bsz * 1.2, bsz * 2.4, bsz * 2.4]));
            let xw = ui_text_width(&st.font, "×");
            let xbase = by - st.font.cell_h * 0.5 + st.font.baseline;
            st.renderer.push_ui_text(
                &mut st.font,
                &mut frame.cube_glyphs,
                bx - xw * 0.5,
                xbase,
                "×",
                lin_rgba(0xffffff, 0.95 * anim),
                false,
                false,
            );
        }
    }
    // Closing-card ghosts fly upward, shrink and fade while the remaining
    // cards slide into place.
    for ghost in cube.closing.clone() {
        if ghost.style != OverviewStyle::Stack {
            continue;
        }
        let t = (now.saturating_duration_since(ghost.start).as_secs_f32() / DELETE_ANIM_SECS)
            .clamp(0.0, 1.0);
        let ease = anim::progress_out(t, elastic);
        let d = ghost.old_index as f32 - ghost.old_scroll;
        let (x, y0, cw0, ch0, _sc) = card_geom(d);
        let shrink = 1.0 - 0.08 * ease;
        let cw = cw0 * shrink;
        let ch = ch0 * shrink;
        let x0 = x - cw * 0.5;
        let y0 = y0 - ch * 0.5 - 10.0 * scale * ease;
        let x1 = x0 + cw;
        let y1 = y0 + ch;
        let ndc = |sx: f32, sy: f32| [2.0 * sx / w - 1.0, 1.0 - 2.0 * sy / h, 0.0, 1.0];
        let clip = [ndc(x0, y0), ndc(x1, y0), ndc(x1, y1), ndc(x0, y1)];
        let alpha = anim * (1.0 - t).powi(2).max(0.0);
        let radius_px = (16.0 * scale * shrink).max(2.0);
        frame.cube_faces.push(CubeFaceDraw {
            key: ghost.key,
            clip,
            tint: [[1.0, 1.0, 1.0, 1.0]; 4],
            selected: 0.0,
            alpha,
            header_h: 0.0,
            chrome: 0.0,
            shape: [radius_px, cw.max(1.0), ch.max(1.0), scale * shrink],
        });
    }

    cube.face_hits = face_hits;
    cube.close_rects = close_rects;

    // Plus button, workspace OSD, hint, style toggle.
    let btn_w =
        (ui_text_width(&st.font, &btn_label) + 34.0 * scale).min((w - 16.0 * scale).max(40.0));
    let btn_x = (w - btn_w) * 0.5;
    cube.plus_rect = [btn_x, btn_y, btn_w, btn_h];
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
        lin_rgba(if hovered { 0xcfd3da } else { 0x767d8b }, 0.95 * anim),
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

    let shown_idx = cube.selected.min(n.saturating_sub(1));
    let osd = format!("工作区 {} / {}", shown_idx + 1, n);
    draw_workspace_badge(st, frame, &osd, w * 0.5, osd_y, scale, anim);

    let style_reserved = draw_style_toggle(frame, st, cube, OverviewStyle::Stack, scale, anim);
    let hint_limit = (w - 2.0 * (style_reserved + 6.0 * scale)).max(120.0 * scale);
    let hint_full = "概览 · ←/→/滚轮切换 · 拖动浏览 · Enter/点击切换 · × 删除 · 拖出撕下/移动 · S 样式 · Esc 关闭";
    let hint_short = "概览 · ←/→ 切换 · 拖动浏览 · Enter 打开 · × 删除 · S 样式 · Esc";
    let mut hint = hint_full;
    for candidate in [hint_full, hint_short] {
        if ui_text_width(&st.font, candidate) <= hint_limit {
            hint = candidate;
            break;
        }
    }
    let hint_w = ui_text_width(&st.font, hint);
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
}

/// Draw a compact centered workspace-number OSD pill on top of the cube /
/// rotation frame (uses the full-window overlay pass).
fn draw_workspace_badge(
    st: &mut State,
    frame: &mut Frame,
    text: &str,
    cx: f32,
    y: f32,
    scale: f32,
    alpha: f32,
) {
    let text_w = ui_text_width(&st.font, text);
    let h = 26.0 * scale;
    let w = text_w + 24.0 * scale;
    let x = cx - w * 0.5;
    let theme = st.term.theme.clone();
    frame.cube_ui.push(UiInstance::rounded(
        x,
        y,
        w,
        h,
        h * 0.5,
        lin_rgba(0x14161a, 0.82 * alpha),
    ));
    frame.cube_ui.push(UiInstance::border(
        x,
        y,
        w,
        h,
        h * 0.5,
        1.0 * scale,
        lin_rgba(0xffffff, 0.18 * alpha),
    ));
    let baseline = y + (h - st.font.cell_h) * 0.5 + st.font.baseline;
    st.renderer.push_ui_text(
        &mut st.font,
        &mut frame.cube_glyphs,
        x + (w - text_w) * 0.5,
        baseline,
        text,
        lin_rgba(theme.foreground, 0.95 * alpha),
        false,
        false,
    );
}

pub(super) fn truncate_cells(text: &str, max_cells: usize) -> String {
    if max_cells == 0 {
        return String::new();
    }
    let total: usize = text
        .chars()
        .map(|c| crate::term::char_cell_width(c).max(1) as usize)
        .sum();
    if total <= max_cells {
        return text.to_string();
    }
    if max_cells <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut cells = 0usize;
    for ch in text.chars() {
        let cw = crate::term::char_cell_width(ch).max(1) as usize;
        if cells + cw + 1 > max_cells {
            break;
        }
        out.push(ch);
        cells += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_face_keeps_window_aspect() {
        // Front face projected without yaw/pitch must have the same width and
        // height proportions as the terminal window (no vertical squashing).
        let (w, h) = (954.0f32, 1030.0f32);
        let view = CubeView::new(w, h, w * 0.5, h * 0.5, 0.8, 1.0, 4, [0.0, 0.0]);
        let p = |lx, ly| view.project(0.0, 0.0, lx, ly).0;
        let tl = p(-1.0, -view.hh);
        let tr = p(1.0, -view.hh);
        let bl = p(-1.0, view.hh);
        let face_w = dist2(tl, tr);
        let face_h = dist2(tl, bl);
        let ratio = face_w / face_h;
        let expected = w / h;
        assert!(
            (ratio - expected).abs() < 1e-3,
            "face ratio {ratio} != window ratio {expected}"
        );
        let frac = face_h / h;
        assert!(
            (0.45..0.85).contains(&frac),
            "front face should leave room for overlay UI, got {frac}"
        );
    }

    #[test]
    fn cube_clip_matches_projection() {
        let (w, h) = (800.0f32, 600.0f32);
        let view = CubeView::new(w, h, 400.0, 300.0, 0.7, 1.0, 5, [0.0, 0.0]);
        for (lx, ly) in [(-1.0, -view.hh), (1.0, view.hh)] {
            let (p, depth) = view.project(0.8, 0.2, lx, ly);
            let clip = view.clip(0.8, 0.2, lx, ly);
            assert!((clip[3] - depth).abs() < 1e-5);
            let ndc_x = clip[0] / clip[3];
            let ndc_y = clip[1] / clip[3];
            assert!((ndc_x - (2.0 * p[0] / w - 1.0)).abs() < 1e-4);
            assert!((ndc_y - (1.0 - 2.0 * p[1] / h)).abs() < 1e-4);
        }
    }

    #[test]
    fn cube_back_faces_are_facing_away() {
        let (w, h) = (800.0f32, 600.0f32);
        let (step, _) = cube_prism(4);
        let view = CubeView::new(w, h, 400.0, 300.0, 0.7, 1.0, 4, [0.0, 0.0]);
        let (_, cp) = 0.26f32.sin_cos();
        let facing = |i: usize| {
            let a = i as f32 * step;
            view.cam_d * a.cos() * cp - view.d
        };
        assert!(facing(0) > 0.0, "front face must face the camera");
        assert!(facing(2) < 0.0, "back face must be double-sided/visible");
    }
}
