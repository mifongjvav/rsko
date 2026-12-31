//! Shared easing and spring helpers for the `ui.spring_animations` ("弹性动画")
//! mode. Normal animations use monotonic ease-out curves; when spring
//! animations are enabled, transforms use an overshooting back-out curve and
//! physical springs become under-damped so motions visibly bounce and settle.
//!
//! SPDX-License-Identifier: MPL-2.0

/// Classic easeOutBack overshoot constant (~10% overshoot past the target).
pub const BACK_OVERSHOOT: f32 = 1.70158;

/// Damping ratio used for spring-based animations in elastic mode.
pub const ELASTIC_ZETA: f32 = 0.55;

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Ease-out with a single overshoot past 1.0 followed by a settle back to 1.0.
pub fn ease_out_back(t: f32) -> f32 {
    ease_out_back_with(t, BACK_OVERSHOOT)
}

pub fn ease_out_back_with(t: f32, strength: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    let c1 = strength;
    let c3 = c1 + 1.0;
    1.0 + c3 * t * t * t + c1 * t * t
}

/// Progress for a 0 -> 1 animation: cubic ease-out normally, overshooting
/// back-out when elastic mode is enabled.
pub fn progress_out(t: f32, elastic: bool) -> f32 {
    if elastic {
        ease_out_back(t)
    } else {
        ease_out_cubic(t)
    }
}

/// Advance an under-damped spring (`zeta` < 1) analytically by `dt` seconds.
/// `omega` is the natural angular frequency (rad/s), `zeta` the damping ratio.
/// Returns the new `(value, velocity)`.
pub fn spring_step(
    value: f32,
    velocity: f32,
    target: f32,
    omega: f32,
    zeta: f32,
    dt: f32,
) -> (f32, f32) {
    if dt <= 0.0 {
        return (value, velocity);
    }
    let omega = omega.max(0.001);
    let zeta = zeta.clamp(0.0, 1.0);
    let d = value - target;
    if zeta < 0.999 {
        let wd = omega * (1.0 - zeta * zeta).sqrt();
        let decay = (-zeta * omega * dt).exp();
        let cos = (wd * dt).cos();
        let sin = (wd * dt).sin();
        let nd = decay * (d * cos + ((velocity + zeta * omega * d) / wd) * sin);
        let nv =
            decay * (velocity * cos - ((zeta * omega * velocity + omega * omega * d) / wd) * sin);
        return (target + nd, nv);
    }
    // Critically damped fallback.
    let decay = (-omega * dt).exp();
    let b = velocity + omega * d;
    (
        target + (d + b * dt) * decay,
        (velocity - omega * b * dt) * decay,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_out_overshoots_then_settles() {
        assert_eq!(ease_out_back(0.0), 0.0);
        let mid = ease_out_back(0.75);
        assert!(mid > 1.0, "mid={mid}");
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-6);
        assert_eq!(progress_out(0.5, false), ease_out_cubic(0.5));
        assert!(progress_out(0.75, true) > 1.0);
    }

    #[test]
    fn underdamped_spring_bounces_and_returns() {
        let (mut x, mut v) = (0.0f32, 0.0f32);
        let mut peaked_above = false;
        for _ in 0..200 {
            let (nx, nv) = spring_step(x, v, 1.0, 20.0, ELASTIC_ZETA, 0.005);
            x = nx;
            v = nv;
            if x > 1.02 {
                peaked_above = true;
            }
        }
        assert!(peaked_above, "spring should overshoot its target");
        assert!((x - 1.0).abs() < 1e-3, "x={x}");
        assert!(v.abs() < 0.05, "v={v}");
    }
}
