//! Material You style dynamic color: pick a seed color from album art and
//! build a full dark M3 scheme from it (tonal-spot variant, approximated in OKLCH).
use gpui::{Hsla, Rgba};

use crate::theme::{self, c, mix};

#[derive(Clone, Copy)]
pub struct Scheme {
    pub primary: Hsla,
    pub on_primary: Hsla,
    pub primary_container: Hsla,
    pub on_primary_container: Hsla,
    pub secondary_container: Hsla,
    pub on_secondary_container: Hsla,
    pub tertiary: Hsla,
    pub tertiary_container: Hsla,
    pub on_tertiary_container: Hsla,
    pub surface: Hsla,
    pub surface_container: Hsla,
    pub surface_container_highest: Hsla,
    pub on_surface: Hsla,
    pub on_surface_variant: Hsla,
    pub outline_variant: Hsla,
}

impl Scheme {
    /// The static baseline scheme (used before anything plays).
    pub fn baseline() -> Self {
        Self {
            primary: c(theme::PRIMARY),
            on_primary: c(theme::ON_PRIMARY),
            primary_container: c(theme::PRIMARY_CONTAINER),
            on_primary_container: c(theme::ON_PRIMARY_CONTAINER),
            secondary_container: c(theme::SECONDARY_CONTAINER),
            on_secondary_container: c(theme::ON_SECONDARY_CONTAINER),
            tertiary: c(theme::TERTIARY),
            tertiary_container: c(theme::TERTIARY_CONTAINER),
            on_tertiary_container: c(theme::ON_TERTIARY_CONTAINER),
            surface: c(theme::SURFACE),
            surface_container: c(theme::SURFACE_CONTAINER),
            surface_container_highest: c(theme::SURFACE_CONTAINER_HIGHEST),
            on_surface: c(theme::ON_SURFACE),
            on_surface_variant: c(theme::ON_SURFACE_VARIANT),
            outline_variant: c(theme::OUTLINE_VARIANT),
        }
    }

    /// Dark scheme from a seed hue (radians) and seed chroma (OKLCH).
    pub fn from_seed(hue: f32, chroma: f32) -> Self {
        // Muted art gives a muted theme; vivid art is capped to M3-like levels.
        let k = (chroma / 0.10).clamp(0.15, 1.0);
        let t = |l: f32, c: f32, h: f32| oklch(l, c * k, h);
        let n = |l: f32, c: f32| oklch(l, c * k.max(0.5), hue);
        let tert = hue + 60f32.to_radians();
        Self {
            primary: t(0.84, 0.11, hue),
            on_primary: t(0.30, 0.09, hue),
            primary_container: t(0.40, 0.10, hue),
            on_primary_container: t(0.93, 0.05, hue),
            secondary_container: t(0.38, 0.035, hue),
            on_secondary_container: t(0.92, 0.025, hue),
            tertiary: t(0.84, 0.08, tert),
            tertiary_container: t(0.40, 0.07, tert),
            on_tertiary_container: t(0.93, 0.04, tert),
            surface: n(0.18, 0.010),
            surface_container: n(0.235, 0.012),
            surface_container_highest: n(0.32, 0.014),
            on_surface: n(0.92, 0.010),
            on_surface_variant: n(0.83, 0.018),
            outline_variant: n(0.40, 0.018),
        }
    }

    pub fn lerp(&self, o: &Self, t: f32) -> Self {
        Self {
            primary: mix(self.primary, o.primary, t),
            on_primary: mix(self.on_primary, o.on_primary, t),
            primary_container: mix(self.primary_container, o.primary_container, t),
            on_primary_container: mix(self.on_primary_container, o.on_primary_container, t),
            secondary_container: mix(self.secondary_container, o.secondary_container, t),
            on_secondary_container: mix(self.on_secondary_container, o.on_secondary_container, t),
            tertiary: mix(self.tertiary, o.tertiary, t),
            tertiary_container: mix(self.tertiary_container, o.tertiary_container, t),
            on_tertiary_container: mix(self.on_tertiary_container, o.on_tertiary_container, t),
            surface: mix(self.surface, o.surface, t),
            surface_container: mix(self.surface_container, o.surface_container, t),
            surface_container_highest: mix(self.surface_container_highest, o.surface_container_highest, t),
            on_surface: mix(self.on_surface, o.on_surface, t),
            on_surface_variant: mix(self.on_surface_variant, o.on_surface_variant, t),
            outline_variant: mix(self.outline_variant, o.outline_variant, t),
        }
    }
}

// ------------------------------------------------------------ OKLab plumbing

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// sRGB (0..1) -> (L, C, h radians)
pub fn to_oklch(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    let ll = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let bb = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;
    (ll, (a * a + bb * bb).sqrt(), bb.atan2(a))
}

fn oklch_to_linear(l: f32, c: f32, h: f32) -> (f32, f32, f32) {
    let (a, b) = (c * h.cos(), c * h.sin());
    let l_ = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m_ = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s_ = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    (
        4.0767416621 * l_ - 3.3077115913 * m_ + 0.2309699292 * s_,
        -1.2684380046 * l_ + 2.6097574011 * m_ - 0.3413193965 * s_,
        -0.0041960863 * l_ - 0.7034186147 * m_ + 1.7076147010 * s_,
    )
}

/// OKLCH -> Hsla, reducing chroma until the color fits in sRGB.
pub fn oklch(l: f32, c: f32, h: f32) -> Hsla {
    let in_gamut = |(r, g, b): (f32, f32, f32)| [r, g, b].iter().all(|v| (-0.0001..=1.0001).contains(v));
    let mut c = c;
    if !in_gamut(oklch_to_linear(l, c, h)) {
        let (mut lo, mut hi) = (0.0, c);
        for _ in 0..16 {
            let mid = (lo + hi) / 2.0;
            if in_gamut(oklch_to_linear(l, mid, h)) { lo = mid } else { hi = mid }
        }
        c = lo;
    }
    let (r, g, b) = oklch_to_linear(l, c, h);
    let f = |v: f32| linear_to_srgb(v.clamp(0.0, 1.0));
    Rgba { r: f(r), g: f(g), b: f(b), a: 1.0 }.into()
}

pub fn hsla_to_oklch(color: Hsla) -> (f32, f32, f32) {
    let rgb = color.to_rgb();
    to_oklch(rgb.r, rgb.g, rgb.b)
}

// ------------------------------------------------------------ seed extraction

/// Pick a dominant, reasonably colorful hue from encoded image bytes.
/// Returns (hue radians, chroma).
pub fn seed_from_image(bytes: &[u8]) -> Option<(f32, f32)> {
    let img = image::load_from_memory(bytes).ok()?.thumbnail(48, 48).to_rgb8();

    const BINS: usize = 36;
    let mut weight = [0f32; BINS];
    let mut chroma_sum = [0f32; BINS];
    let mut vec_sum = [(0f32, 0f32); BINS];
    let mut total_c = 0.0;
    let mut n = 0.0;

    for p in img.pixels() {
        let (l, c, h) = to_oklch(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        total_c += c;
        n += 1.0;
        if c < 0.02 || !(0.2..=0.95).contains(&l) {
            continue;
        }
        // Prefer colorful, mid-lightness pixels.
        let w = c * (1.0 - (l - 0.6).abs());
        let bin = (((h + std::f32::consts::PI) / std::f32::consts::TAU) * BINS as f32) as usize % BINS;
        weight[bin] += w;
        chroma_sum[bin] += c * w;
        vec_sum[bin].0 += h.cos() * w;
        vec_sum[bin].1 += h.sin() * w;
    }
    if n == 0.0 {
        return None;
    }

    // Best bin, smoothed with its neighbours.
    let score = |i: usize| weight[(i + BINS - 1) % BINS] * 0.5 + weight[i] + weight[(i + 1) % BINS] * 0.5;
    let best = (0..BINS).max_by(|&a, &b| score(a).total_cmp(&score(b)))?;
    if weight[best] <= 0.0 {
        // Grayscale art: neutral theme with a hint of the baseline violet.
        return Some((300f32.to_radians(), 0.015));
    }
    let mut v = (0.0, 0.0);
    let mut cw = (0.0, 0.0);
    for i in [(best + BINS - 1) % BINS, best, (best + 1) % BINS] {
        v.0 += vec_sum[i].0;
        v.1 += vec_sum[i].1;
        cw.0 += chroma_sum[i];
        cw.1 += weight[i];
    }
    let hue = v.1.atan2(v.0);
    let chroma = (cw.0 / cw.1).max(total_c / n);
    Some((hue, chroma))
}

/// Seed for tracks without art: the color of their placeholder tile.
pub fn seed_from_color(color: Hsla) -> (f32, f32) {
    let (_, c, h) = hsla_to_oklch(color);
    (h, c.max(0.06))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn png(f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(64, 64, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn hue_deg(h: f32) -> f32 {
        h.to_degrees().rem_euclid(360.0)
    }

    #[test]
    fn picks_dominant_colorful_hue_over_dark_background() {
        // Mostly near-black art with an orange subject.
        let bytes = png(|x, _| if x < 20 { [240, 120, 30] } else { [12, 12, 14] });
        let (h, c) = seed_from_image(&bytes).unwrap();
        let (_, _, orange) = to_oklch(240.0 / 255.0, 120.0 / 255.0, 30.0 / 255.0);
        assert!((hue_deg(h) - hue_deg(orange)).abs() < 8.0, "hue {} vs {}", hue_deg(h), hue_deg(orange));
        assert!(c > 0.08);
    }

    #[test]
    fn grayscale_art_gives_low_chroma_seed() {
        let bytes = png(|x, y| { let v = ((x + y) * 2) as u8; [v, v, v] });
        let (_, c) = seed_from_image(&bytes).unwrap();
        assert!(c < 0.03);
    }

    #[test]
    fn baseline_hue_reproduces_baseline_primary() {
        let (_, c0, h) = hsla_to_oklch(crate::theme::c(crate::theme::PRIMARY));
        let s = Scheme::from_seed(h, c0);
        let (a, b) = (s.primary.to_rgb(), crate::theme::c(crate::theme::PRIMARY).to_rgb());
        for (x, y) in [(a.r, b.r), (a.g, b.g), (a.b, b.b)] {
            assert!((x - y).abs() < 0.06, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn scheme_colors_stay_in_gamut_for_all_hues() {
        for deg in (0..360).step_by(15) {
            let s = Scheme::from_seed((deg as f32).to_radians(), 0.2);
            for col in [s.primary, s.on_primary, s.surface, s.tertiary_container] {
                let r = col.to_rgb();
                assert!([r.r, r.g, r.b].iter().all(|v| (0.0..=1.0).contains(v)));
            }
        }
    }
}
