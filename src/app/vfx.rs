//! Neovide-style particle cursor VFX: railgun, torpedo and pixiedust.
//!
//! The particle physics mirror Neovide's `cursor_vfx.rs`: particles are spawned
//! along the path the cursor travelled, carry their own velocity/rotation and
//! lifetime, and fade out as they age. Positions are stored in physical pixels
//! relative to the top-left corner of the terminal grid; the renderer adds the
//! current smooth-scroll offset and clips everything to the grid viewport.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::f32::consts::{FRAC_PI_2, PI};

use crate::config::{Config, CursorVfxMode};

const MAX_PARTICLES: usize = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticleKind {
    Railgun,
    Torpedo,
    Pixiedust,
}

#[derive(Debug, Clone)]
pub struct Particle {
    pub pos: [f32; 2],
    vel: [f32; 2],
    rot: f32,
    pub life: f32,
    pub kind: ParticleKind,
}

/// PCG-style 64-bit state reduced to 32-bit outputs; seeded per process so
/// trails don't look identical every run.
struct Rng {
    state: u64,
    inc: u64,
}

impl Rng {
    fn new() -> Self {
        let nanos = web_time::SystemTime::now()
            .duration_since(web_time::SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x853c_49e6_748f_ea9b);
        Self {
            state: nanos ^ 0x853c_49e6_748f_ea9b,
            inc: (0xda3e_39cb_94b9_5bdbu64 << 1) | 1,
        }
    }

    fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    fn next_f32(&mut self) -> f32 {
        (self.next_u32() as f64 / 4_294_967_296.0) as f32
    }

    fn rand_dir(&mut self) -> [f32; 2] {
        [self.next_f32() * 2.0 - 1.0, self.next_f32() * 2.0 - 1.0]
    }

    fn rand_dir_normalized(&mut self) -> [f32; 2] {
        let mut v = self.rand_dir();
        let len = (v[0] * v[0] + v[1] * v[1]).sqrt();
        if len > 1e-5 {
            v[0] /= len;
            v[1] /= len;
            v
        } else {
            [1.0, 0.0]
        }
    }
}

pub struct VfxSystem {
    rng: Rng,
    particles: Vec<Particle>,
    reminders: [f32; 3],
    prev_center: Option<[f32; 2]>,
}

impl VfxSystem {
    pub fn new() -> Self {
        Self {
            rng: Rng::new(),
            particles: Vec::new(),
            reminders: [0.0; 3],
            prev_center: None,
        }
    }

    pub fn reset(&mut self) {
        self.particles.clear();
        self.reminders = [0.0; 3];
        self.prev_center = None;
    }

    /// True while any particle is still alive.
    pub fn is_active(&self) -> bool {
        !self.particles.is_empty()
    }

    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    /// Advance VFX by `dt` seconds and spawn particles when the cursor moves.
    ///
    /// `center` is the target cursor cell center in physical pixels relative to
    /// the top-left of the grid.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        dt: f32,
        center: [f32; 2],
        cfg: &Config,
        smooth: bool,
        cell_w: f32,
        cell_h: f32,
        cursor_visible: bool,
    ) {
        let modes = &cfg.cursor.vfx;
        if modes.is_empty() {
            self.particles.clear();
            self.prev_center = Some(center);
            return;
        }

        // Advance particles: position, rotation of velocity, lifetime.
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            p.life -= dt;
            if p.life <= 0.0 {
                self.particles.swap_remove(i);
            } else {
                p.pos[0] += p.vel[0] * dt;
                p.pos[1] += p.vel[1] * dt;
                let (s, c) = (p.rot * dt).sin_cos();
                let vx = p.vel[0] * c - p.vel[1] * s;
                let vy = p.vel[0] * s + p.vel[1] * c;
                p.vel = [vx, vy];
                i += 1;
            }
        }

        // First observation only records the position; never fire VFX on
        // startup or right after a reset.
        let Some(prev) = self.prev_center else {
            self.prev_center = Some(center);
            return;
        };

        let moved = (prev[0] - center[0]).abs() > 0.01 || (prev[1] - center[1]).abs() > 0.01;
        if !moved {
            return;
        }

        // Cursor is outside the grid view / hidden: remember the position so
        // returning to view does not replay a stale travel path.
        if !cursor_visible || !smooth {
            self.prev_center = Some(center);
            return;
        }

        let travel = [center[0] - prev[0], center[1] - prev[1]];
        let dist = (travel[0] * travel[0] + travel[1] * travel[1]).sqrt();
        let ch = cell_h.max(1.0);
        let speed_scale = (cell_w / 8.0).clamp(0.4, 4.0);
        let speed_base = cfg.cursor.vfx_particle_speed * speed_scale;
        let base_life = cfg.cursor.vfx_particle_lifetime;
        if dist > 0.05 && base_life > 0.0 {
            let modes = cfg.cursor.vfx.clone();
            for mode in modes {
                let (idx, kind) = match mode {
                    CursorVfxMode::Railgun => (0usize, ParticleKind::Railgun),
                    CursorVfxMode::Torpedo => (1usize, ParticleKind::Torpedo),
                    CursorVfxMode::Pixiedust => (2usize, ParticleKind::Pixiedust),
                };
                let f_count = (dist / ch) * cfg.cursor.vfx_particle_density + self.reminders[idx];
                let count = (f_count.floor() as usize).min(64);
                self.reminders[idx] = f_count - f_count.floor();
                for k in 0..count {
                    let t = (k + 1) as f32 / count as f32;
                    let (pos, vel, rot) = match kind {
                        ParticleKind::Railgun => {
                            let phase = t / PI * cfg.cursor.vfx_particle_phase * (dist / ch);
                            let dir = [phase.sin(), phase.cos()];
                            (
                                [prev[0] + travel[0] * t, prev[1] + travel[1] * t],
                                [dir[0] * 2.0 * speed_base, dir[1] * 2.0 * speed_base],
                                PI * cfg.cursor.vfx_particle_curl,
                            )
                        }
                        ParticleKind::Torpedo => {
                            let rnd = self.rng.rand_dir_normalized();
                            let td = [travel[0] / dist, travel[1] / dist];
                            let mut d = [rnd[0] - td[0] * 1.5, rnd[1] - td[1] * 1.5];
                            let l = (d[0] * d[0] + d[1] * d[1]).sqrt();
                            if l > 1e-4 {
                                d[0] /= l;
                                d[1] /= l;
                            } else {
                                d = [0.0, 1.0];
                            }
                            let r = self.rng.next_f32();
                            let pos = [
                                prev[0] + travel[0] * r,
                                prev[1] + travel[1] * r + cell_h * 0.5,
                            ];
                            let rot = (self.rng.next_f32() - 0.5)
                                * FRAC_PI_2
                                * cfg.cursor.vfx_particle_curl;
                            (pos, [d[0] * speed_base, d[1] * speed_base], rot)
                        }
                        ParticleKind::Pixiedust => {
                            let rnd = self.rng.rand_dir_normalized();
                            let dir = [rnd[0] * 0.5, 0.4 + rnd[1].abs()];
                            let r = self.rng.next_f32();
                            let pos = [
                                prev[0] + travel[0] * r,
                                prev[1] + travel[1] * r + cell_h * 0.5,
                            ];
                            let rot = (self.rng.next_f32() - 0.5)
                                * FRAC_PI_2
                                * cfg.cursor.vfx_particle_curl;
                            (
                                pos,
                                [dir[0] * 3.0 * speed_base, dir[1] * 3.0 * speed_base],
                                rot,
                            )
                        }
                    };
                    let life = t * base_life;
                    if life > 0.001 {
                        self.particles.push(Particle {
                            pos,
                            vel,
                            rot,
                            life,
                            kind,
                        });
                    }
                }
            }
            if self.particles.len() > MAX_PARTICLES {
                let excess = self.particles.len() - MAX_PARTICLES;
                self.particles.drain(0..excess);
            }
        }

        self.prev_center = Some(center);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(modes: Vec<CursorVfxMode>) -> Config {
        let mut c = Config::default();
        c.cursor.vfx = modes;
        c
    }

    #[test]
    fn default_vfx_contains_all_particle_modes() {
        let cfg = Config::default();
        assert_eq!(
            cfg.cursor.vfx,
            vec![
                CursorVfxMode::Railgun,
                CursorVfxMode::Torpedo,
                CursorVfxMode::Pixiedust
            ]
        );
    }

    #[test]
    fn particles_spawn_along_travel_and_die() {
        let cfg = cfg_with(vec![CursorVfxMode::Railgun, CursorVfxMode::Pixiedust]);
        let mut vfx = VfxSystem::new();
        vfx.update(0.0, [8.0, 9.0], &cfg, true, 8.0, 18.0, true);
        // 9 cells to the right => ~72px / 18px * 0.7 ≈ 2 particles per mode.
        vfx.update(0.016, [80.0, 9.0], &cfg, true, 8.0, 18.0, true);
        assert!(!vfx.particles().is_empty());
        assert!(vfx
            .particles()
            .iter()
            .any(|p| p.kind == ParticleKind::Railgun));
        assert!(vfx
            .particles()
            .iter()
            .any(|p| p.kind == ParticleKind::Pixiedust));
        for p in vfx.particles() {
            assert!(p.pos[0] >= 8.0 - 1.0 && p.pos[0] <= 80.0 + 1.0);
            assert!(p.life > 0.0);
        }
        // After enough time all particles expire and the system goes idle.
        for _ in 0..80 {
            vfx.update(0.02, [80.0, 9.0], &cfg, true, 8.0, 18.0, true);
        }
        assert!(vfx.particles().is_empty());
        assert!(!vfx.is_active());
    }

    #[test]
    fn hidden_cursor_does_not_spawn_but_particles_expire() {
        let cfg = cfg_with(vec![CursorVfxMode::Torpedo]);
        let mut vfx = VfxSystem::new();
        vfx.update(0.0, [8.0, 9.0], &cfg, true, 8.0, 18.0, true);
        vfx.update(0.016, [80.0, 9.0], &cfg, true, 8.0, 18.0, true);
        assert!(vfx.is_active());
        // While hidden no new effects fire.
        vfx.update(0.016, [150.0, 9.0], &cfg, true, 8.0, 18.0, false);
        let before = vfx.particles().len();
        vfx.update(0.016, [160.0, 9.0], &cfg, true, 8.0, 18.0, false);
        assert_eq!(vfx.particles().len(), before);
        for _ in 0..80 {
            vfx.update(0.02, [160.0, 9.0], &cfg, true, 8.0, 18.0, false);
        }
        assert!(!vfx.is_active());
    }

    #[test]
    fn disabled_or_instant_cursor_never_spawns() {
        let cfg = cfg_with(vec![]);
        let mut vfx = VfxSystem::new();
        vfx.update(0.0, [0.0, 0.0], &cfg, true, 8.0, 18.0, true);
        vfx.update(0.016, [80.0, 0.0], &cfg, true, 8.0, 18.0, true);
        assert!(!vfx.is_active());
        assert!(vfx.particles().is_empty());

        // smooth = false (instant jumps) must not leave particles either.
        let cfg = cfg_with(vec![CursorVfxMode::Railgun]);
        let mut vfx = VfxSystem::new();
        vfx.update(0.0, [0.0, 0.0], &cfg, false, 8.0, 18.0, true);
        vfx.update(0.016, [80.0, 0.0], &cfg, false, 8.0, 18.0, true);
        assert!(!vfx.is_active());
    }
}
