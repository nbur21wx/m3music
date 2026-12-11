//! Material 3 dark color scheme (baseline-violet seed) plus motion helpers.
use std::f32::consts::TAU;

use gpui::{Hsla, rgb};

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub const SURFACE: u32 = 0x141218;
pub const SURFACE_CONTAINER: u32 = 0x211F26;
pub const SURFACE_CONTAINER_HIGHEST: u32 = 0x36343B;
pub const ON_SURFACE: u32 = 0xE6E0E9;
pub const ON_SURFACE_VARIANT: u32 = 0xCAC4D0;
pub const OUTLINE_VARIANT: u32 = 0x49454F;

pub const PRIMARY: u32 = 0xD0BCFF;
pub const ON_PRIMARY: u32 = 0x381E72;
pub const PRIMARY_CONTAINER: u32 = 0x4F378B;
pub const ON_PRIMARY_CONTAINER: u32 = 0xEADDFF;

pub const SECONDARY_CONTAINER: u32 = 0x4A4458;
pub const ON_SECONDARY_CONTAINER: u32 = 0xE8DEF8;

pub const TERTIARY: u32 = 0xEFB8C8;
pub const TERTIARY_CONTAINER: u32 = 0x633B48;
pub const ON_TERTIARY_CONTAINER: u32 = 0xFFD8E4;

/// Container/on-container pairs used to give tiles varied, expressive color.
pub const TILE_PALETTE: [(u32, u32); 5] = [
    (PRIMARY_CONTAINER, ON_PRIMARY_CONTAINER),
    (TERTIARY_CONTAINER, ON_TERTIARY_CONTAINER),
    (SECONDARY_CONTAINER, ON_SECONDARY_CONTAINER),
    (0x00513B, 0x8DF7C9), // green container
    (0x5C4200, 0xFFDEA6), // amber container
];

pub fn tile_colors(seed: u32) -> (Hsla, Hsla) {
    let (bg, fg) = TILE_PALETTE[seed as usize % TILE_PALETTE.len()];
    (c(bg), c(fg))
}

/// M3 Expressive motion springs.
/// - `spatial`: underdamped, overshoots a little (shape/size/position changes).
/// - `effects`: critically damped, no overshoot (color/opacity changes).
#[derive(Clone, Copy)]
pub struct Spring {
    pub value: f32,
    velocity: f32,
    pub target: f32,
    stiffness: f32,
    damping: f32,
}

impl Spring {
    pub fn spatial(v: f32) -> Self {
        // damping ratio ~0.6
        Self { value: v, velocity: 0.0, target: v, stiffness: 700.0, damping: 32.0 }
    }

    pub fn effects(v: f32) -> Self {
        // damping ratio 1.0
        Self { value: v, velocity: 0.0, target: v, stiffness: 1600.0, damping: 80.0 }
    }

    /// Very underdamped (ratio ~0.3): overshoots and rings, for audio-reactive motion.
    pub fn bouncy(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 600.0, damping: 15.0 }
    }

    /// Critically damped, ~0.25s: smooths wheel scrolling in lists.
    pub fn scroll(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 380.0, damping: 39.0 }
    }

    /// Soft spring for scrolling (barely underdamped).
    pub fn gentle(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 140.0, damping: 21.0 }
    }

    /// Slow, no-overshoot spring (~1s) for theme-wide color transitions.
    pub fn slow(v: f32) -> Self {
        Self { value: v, velocity: 0.0, target: v, stiffness: 30.0, damping: 11.0 }
    }

    /// Advance by `dt` seconds using fixed sub-steps so motion is identical
    /// at 60Hz, 120Hz, or after a dropped frame.
    pub fn step(&mut self, dt: f32) {
        const SUB: f32 = 1.0 / 480.0;
        let mut left = dt;
        while left > 0.0 {
            let h = left.min(SUB);
            let accel = self.stiffness * (self.target - self.value) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            left -= h;
        }
        if self.settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }
    }

    /// Jump straight to the target (used when reduced motion is on).
    pub fn snap(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
    }

    pub fn settled(&self) -> bool {
        (self.target - self.value).abs() < 0.0005 && self.velocity.abs() < 0.0005
    }
}

/// Lay an M3 state layer (`over` at `amount` opacity) on top of `base`.
pub fn state_layer(base: Hsla, over: Hsla, amount: f32) -> Hsla {
    if amount <= 0.0 {
        return base;
    }
    base.blend(over.opacity(amount.min(1.0)))
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Interpolate two colors (t clamped, since spatial springs can overshoot).
pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let (a, b) = (a.to_rgb(), b.to_rgb());
    gpui::Rgba { r: lerp(a.r, b.r, t), g: lerp(a.g, b.g, t), b: lerp(a.b, b.b, t), a: lerp(a.a, b.a, t) }
        .into()
}

/// Frequency/damping spring with an exact closed-form step (the `spr` model:
/// frequency in Hz, damping ratio < 1 underdamped, 1 critical). Used for the
/// lyrics word/letter effects, where goals move every frame.
#[derive(Clone, Copy)]
pub struct Spr {
    pub p: f32,
    v: f32,
    pub g: f32,
    f: f32,
    d: f32,
}

impl Spr {
    pub fn new(p: f32, hz: f32, damping: f32) -> Self {
        Self { p, v: 0.0, g: p, f: hz, d: damping }
    }

    pub fn snap(&mut self) {
        self.p = self.g;
        self.v = 0.0;
    }

    pub fn step(&mut self, dt: f32) -> f32 {
        let (d, f, o) = (self.d, self.f * TAU, self.p - self.g);
        if d >= 1.0 {
            let q = (-f * dt).exp();
            let w = dt * q;
            self.p = o * (q + w * f) + self.v * w + self.g;
            self.v = self.v * (q - w * f) - o * (w * f * f);
        } else {
            let q = (-d * f * dt).exp();
            let c = (1.0 - d * d).sqrt();
            let (j, i) = (dt * f * c).sin_cos();
            let z = j / c;
            let y = j / (f * c);
            self.p = (o * (i + z * d) + self.v * y) * q + self.g;
            self.v = (self.v * (i - z * d) - o * (z * f)) * q;
        }
        self.p
    }

    pub fn settled(&self) -> bool {
        self.v * self.v < 1e-4 && (self.p - self.g).powi(2) < 1e-6
    }
}

/// Smooth curve through `(time, value)` keys (eased between keys), for 0..1 progress.
pub fn curve(keys: &[(f32, f32)], t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    for w in keys.windows(2) {
        let ((t0, v0), (t1, v1)) = (w[0], w[1]);
        if t <= t1 {
            let x = ((t - t0) / (t1 - t0).max(1e-6)).clamp(0.0, 1.0);
            return lerp(v0, v1, x * x * (3.0 - 2.0 * x));
        }
    }
    keys.last().map_or(0.0, |k| k.1)
}
