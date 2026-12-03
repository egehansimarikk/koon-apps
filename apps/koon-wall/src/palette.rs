//! Dominant / accent colour extraction.
//!
//! 1. The image is downsampled to at most [`SAMPLE_SIZE`] px per side and
//!    translucent pixels are dropped.
//! 2. **Median cut** splits the pixels into [`CLUSTERS`] boxes whose means seed
//! 3. a few rounds of **k-means** in RGB. Everything is deterministic.
//! 4. The largest cluster is the *dominant* colour (background tint); the
//!    most colourful sizeable cluster is the *accent*.
//! 5. **Contrast clamping** darkens the background/surface and lifts the
//!    accent until it reaches WCAG AA (4.5:1) against both the background and
//!    the dark text drawn on accent buttons.

use koon_ipc::ThemePalette;

pub type Rgb = [u8; 3];

/// Longest side after downsampling.
pub const SAMPLE_SIZE: u32 = 128;
/// Number of colour clusters.
pub const CLUSTERS: usize = 8;
const KMEANS_ROUNDS: usize = 6;
/// Minimum WCAG contrast of the accent against the background and `ON_ACCENT`.
pub const MIN_CONTRAST: f32 = 4.5;

/// Kōon Sky Blue, used when an image has no usable accent.
pub const SKY_BLUE: Rgb = [0x38, 0xbd, 0xf8];
/// Text colour on accent buttons (`koon_ui::theme::ON_ACCENT`).
pub const ON_ACCENT: Rgb = [0x0b, 0x0f, 0x19];

const BG_LIGHTNESS: f32 = 0.06;
const SURFACE_LIGHTNESS: f32 = 0.11;
const MAX_TINT_SATURATION: f32 = 0.35;
const MIN_ACCENT_SATURATION: f32 = 0.45;
const MAX_ACCENT_LIGHTNESS: f32 = 0.85;

/// A colour cluster and its share of the sampled pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Swatch {
    pub color: Rgb,
    pub share: f32,
}

/// The extracted palette.
#[derive(Debug, Clone, PartialEq)]
pub struct Extracted {
    /// Clusters, largest first.
    pub swatches: Vec<Swatch>,
    pub dominant: Rgb,
    /// `None` when no cluster is colourful enough.
    pub raw_accent: Option<Rgb>,
    pub accent: Rgb,
    pub surface: Rgb,
    pub bg: Rgb,
}

impl Extracted {
    pub fn to_theme(&self, wallpaper: &str) -> ThemePalette {
        ThemePalette {
            accent_hex: to_hex(self.accent),
            surface_hex: to_hex(self.surface),
            bg_hex: to_hex(self.bg),
            wallpaper: wallpaper.to_owned(),
        }
    }
}

// ---------------------------------------------------------------------------
// Colour maths
// ---------------------------------------------------------------------------

pub fn to_hex([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

pub fn from_hex(hex: &str) -> Option<Rgb> {
    let h = hex.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// WCAG relative luminance (0 = black, 1 = white).
pub fn relative_luminance([r, g, b]: Rgb) -> f32 {
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// WCAG contrast ratio (1–21).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// RGB → (hue 0–360, saturation 0–1, lightness 0–1).
pub fn rgb_to_hsl([r, g, b]: Rgb) -> (f32, f32, f32) {
    let (r, g, b) = (f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s.clamp(0.0, 1.0), l)
}

pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> Rgb {
    let (s, l) = (s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - (hp.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to8 = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to8(r), to8(g), to8(b)]
}

// ---------------------------------------------------------------------------
// Quantisation
// ---------------------------------------------------------------------------

type Center = [f32; 3];

fn mean(pixels: &[Rgb]) -> Center {
    let n = pixels.len().max(1) as f32;
    let mut sum = [0f32; 3];
    for p in pixels {
        for c in 0..3 {
            sum[c] += f32::from(p[c]);
        }
    }
    sum.map(|s| s / n)
}

/// Median cut into at most `k` boxes; returns the box means.
pub fn median_cut(pixels: &[Rgb], k: usize) -> Vec<Center> {
    if pixels.is_empty() || k == 0 {
        return Vec::new();
    }
    let mut boxes: Vec<Vec<Rgb>> = vec![pixels.to_vec()];
    while boxes.len() < k {
        // Split the box with the widest channel range.
        let widest = boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| b.len() > 1)
            .map(|(i, b)| {
                let range = (0..3)
                    .map(|c| {
                        let (lo, hi) =
                            b.iter().fold((255u8, 0u8), |(lo, hi), p| (lo.min(p[c]), hi.max(p[c])));
                        (hi - lo, c)
                    })
                    .max()
                    .unwrap_or((0, 0));
                (range, i)
            })
            .max_by_key(|&((range, _), _)| range);
        let Some(((range, channel), index)) = widest else { break };
        if range == 0 {
            break;
        }
        let mut b = boxes.swap_remove(index);
        b.sort_unstable_by_key(|p| (p[channel], p[0], p[1], p[2]));
        let upper = b.split_off(b.len() / 2);
        boxes.push(b);
        boxes.push(upper);
    }
    boxes.iter().map(|b| mean(b)).collect()
}

fn dist2(p: Rgb, c: &Center) -> f32 {
    (0..3).map(|i| (f32::from(p[i]) - c[i]).powi(2)).sum()
}

/// Refines `centers` with k-means; returns clusters, largest first.
pub fn kmeans(pixels: &[Rgb], mut centers: Vec<Center>, rounds: usize) -> Vec<Swatch> {
    if pixels.is_empty() || centers.is_empty() {
        return Vec::new();
    }
    let mut counts = vec![0usize; centers.len()];
    for round in 0..=rounds {
        let mut sums = vec![[0f64; 3]; centers.len()];
        counts.iter_mut().for_each(|c| *c = 0);
        for &p in pixels {
            let nearest = centers
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| dist2(p, a).total_cmp(&dist2(p, b)))
                .map_or(0, |(i, _)| i);
            counts[nearest] += 1;
            for c in 0..3 {
                sums[nearest][c] += f64::from(p[c]);
            }
        }
        if round == rounds {
            break;
        }
        for (i, center) in centers.iter_mut().enumerate() {
            if counts[i] > 0 {
                *center = sums[i].map(|s| (s / counts[i] as f64) as f32);
            }
        }
    }
    let total = pixels.len() as f32;
    let mut swatches: Vec<Swatch> = centers
        .iter()
        .zip(&counts)
        .filter(|(_, n)| **n > 0)
        .map(|(c, n)| Swatch {
            color: c.map(|v| v.round().clamp(0.0, 255.0) as u8),
            share: *n as f32 / total,
        })
        .collect();
    swatches.sort_by(|a, b| b.share.total_cmp(&a.share).then_with(|| a.color.cmp(&b.color)));
    swatches
}

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// The most colourful sizeable cluster, if any.
pub fn pick_accent(swatches: &[Swatch]) -> Option<Rgb> {
    swatches
        .iter()
        .filter(|s| s.share >= 0.01)
        .filter_map(|s| {
            let (_, sat, l) = rgb_to_hsl(s.color);
            (sat >= 0.15 && (0.08..=0.95).contains(&l))
                .then(|| (sat * s.share.sqrt() * (1.0 - (l - 0.55).abs()), s.color))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c)
}

/// Lifts `accent` (saturation ≥ 0.45, then lightness) until it reaches
/// [`MIN_CONTRAST`] against `bg` and [`ON_ACCENT`].
pub fn clamp_accent(accent: Rgb, bg: Rgb) -> Rgb {
    let ok = |c: Rgb| contrast_ratio(c, bg) >= MIN_CONTRAST && contrast_ratio(c, ON_ACCENT) >= MIN_CONTRAST;
    let (h, s, l) = rgb_to_hsl(accent);
    let s = s.max(MIN_ACCENT_SATURATION);
    let l = l.min(MAX_ACCENT_LIGHTNESS);
    let start = hsl_to_rgb(h, s, l);
    if ok(start) {
        return start;
    }
    // Contrast against dark colours grows with lightness: binary search the
    // smallest lightness that passes.
    let (mut lo, mut hi) = (l, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if ok(hsl_to_rgb(h, s, mid)) { hi = mid } else { lo = mid }
    }
    hsl_to_rgb(h, s, hi)
}

/// Dark background/surface tints in the dominant hue.
pub fn tints(dominant: Rgb) -> (Rgb, Rgb) {
    let (h, s, _) = rgb_to_hsl(dominant);
    let s = s.min(MAX_TINT_SATURATION);
    (hsl_to_rgb(h, s, BG_LIGHTNESS), hsl_to_rgb(h, s, SURFACE_LIGHTNESS))
}

/// Builds the palette from opaque pixels.
pub fn from_pixels(pixels: &[Rgb]) -> Extracted {
    let swatches = kmeans(pixels, median_cut(pixels, CLUSTERS), KMEANS_ROUNDS);
    let dominant = swatches.first().map_or([0x0b, 0x0f, 0x19], |s| s.color);
    let (bg, surface) = tints(dominant);
    let raw_accent = pick_accent(&swatches);
    let accent = match raw_accent {
        Some(a) => clamp_accent(a, bg),
        None => SKY_BLUE,
    };
    Extracted { swatches, dominant, raw_accent, accent, surface, bg }
}

/// Downsamples `image` and extracts its palette.
pub fn from_image(image: &image::DynamicImage) -> Extracted {
    let small = if image.width() > SAMPLE_SIZE || image.height() > SAMPLE_SIZE {
        image.thumbnail(SAMPLE_SIZE, SAMPLE_SIZE).to_rgba8()
    } else {
        image.to_rgba8()
    };
    let pixels: Vec<Rgb> = small.pixels().filter(|p| p[3] >= 128).map(|p| [p[0], p[1], p[2]]).collect();
    from_pixels(&pixels)
}

/// Decodes an image file and extracts its palette (blocking).
pub fn from_path(path: &std::path::Path) -> Result<Extracted, String> {
    let image = image::ImageReader::open(path)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("{}: {e}", path.display()))?
        .decode()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(from_image(&image))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(color: Rgb, n: usize) -> Vec<Rgb> {
        vec![color; n]
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(to_hex(SKY_BLUE), "#38bdf8");
        assert_eq!(from_hex("#38BDF8"), Some(SKY_BLUE));
        assert_eq!(from_hex("38bdf8"), Some(SKY_BLUE));
        assert_eq!(from_hex("#38bdf"), None);
        assert_eq!(from_hex("#gggggg"), None);
    }

    #[test]
    fn contrast_reference_values() {
        assert!((contrast_ratio([255; 3], [0; 3]) - 21.0).abs() < 0.01);
        assert!((contrast_ratio([0; 3], [255; 3]) - 21.0).abs() < 0.01);
        assert!((contrast_ratio([119; 3], [255; 3]) - 4.48).abs() < 0.02);
        assert_eq!(contrast_ratio(SKY_BLUE, SKY_BLUE), 1.0);
        assert!(relative_luminance([255; 3]) > 0.999);
    }

    #[test]
    fn hsl_roundtrip() {
        for c in [SKY_BLUE, [255, 0, 0], [12, 200, 90], [128, 128, 128], [0, 0, 0], [250, 250, 5]] {
            let (h, s, l) = rgb_to_hsl(c);
            let back = hsl_to_rgb(h, s, l);
            for i in 0..3 {
                assert!(back[i].abs_diff(c[i]) <= 1, "{c:?} -> {back:?}");
            }
        }
        let (h, s, l) = rgb_to_hsl([255, 0, 0]);
        assert_eq!((h, s, l), (0.0, 1.0, 0.5));
    }

    #[test]
    fn solid_image_is_its_own_dominant() {
        let p = from_pixels(&solid([200, 40, 40], 500));
        assert_eq!(p.dominant, [200, 40, 40]);
        assert_eq!(p.swatches.len(), 1);
        assert_eq!(p.raw_accent, Some([200, 40, 40]));
    }

    #[test]
    fn two_colour_shares() {
        let mut px = solid([20, 30, 60], 750);
        px.extend(solid([240, 160, 20], 250));
        let p = from_pixels(&px);
        assert_eq!(p.swatches.len(), 2);
        assert_eq!(p.swatches[0].color, [20, 30, 60]);
        assert!((p.swatches[0].share - 0.75).abs() < 1e-6);
        assert!((p.swatches[1].share - 0.25).abs() < 1e-6);
        // The orange is far more colourful than the navy: it becomes the accent.
        assert_eq!(p.raw_accent, Some([240, 160, 20]));
        let (h_dom, _, _) = rgb_to_hsl(p.dominant);
        let (h_bg, _, l_bg) = rgb_to_hsl(p.bg);
        assert!((h_dom - h_bg).abs() < 8.0, "background keeps the dominant hue");
        assert!(l_bg < 0.08);
    }

    #[test]
    fn kmeans_separates_noisy_clusters() {
        let mut px = Vec::new();
        for i in 0..200u8 {
            px.push([10 + i % 7, 200 - i % 5, 30]);
            px.push([220, 20 + i % 9, 200 - i % 3]);
        }
        let swatches = kmeans(&px, median_cut(&px, 2), 6);
        assert_eq!(swatches.len(), 2);
        assert!(swatches.iter().all(|s| (s.share - 0.5).abs() < 1e-6));
    }

    #[test]
    fn grey_image_falls_back_to_sky_blue() {
        let mut px = solid([40, 40, 40], 400);
        px.extend(solid([200, 200, 200], 400));
        let p = from_pixels(&px);
        assert_eq!(p.raw_accent, None);
        assert_eq!(p.accent, SKY_BLUE);
        assert_eq!(p.to_theme("").accent_hex, "#38bdf8");
    }

    #[test]
    fn empty_input_is_safe() {
        let p = from_pixels(&[]);
        assert!(p.swatches.is_empty());
        assert_eq!(p.accent, SKY_BLUE);
    }

    #[test]
    fn dark_accent_is_lifted_to_aa_contrast() {
        let navy = [30, 27, 120];
        let (bg, _) = tints([10, 10, 20]);
        assert!(contrast_ratio(navy, bg) < MIN_CONTRAST);
        let lifted = clamp_accent(navy, bg);
        assert!(contrast_ratio(lifted, bg) >= MIN_CONTRAST);
        assert!(contrast_ratio(lifted, ON_ACCENT) >= MIN_CONTRAST);
        let (h0, _, _) = rgb_to_hsl(navy);
        let (h1, s1, _) = rgb_to_hsl(lifted);
        assert!((h0 - h1).abs() < 6.0, "hue preserved");
        assert!(s1 >= MIN_ACCENT_SATURATION - 0.02);
    }

    #[test]
    fn bright_accent_is_kept() {
        let (bg, _) = tints([11, 15, 25]);
        let kept = clamp_accent(SKY_BLUE, bg);
        for i in 0..3 {
            assert!(kept[i].abs_diff(SKY_BLUE[i]) <= 1);
        }
    }

    #[test]
    fn every_extracted_palette_meets_contrast() {
        let samples: [&[Rgb]; 4] = [
            &[[5, 5, 80], [0, 0, 40], [60, 0, 90]],
            &[[255, 255, 0], [250, 250, 250], [230, 230, 120]],
            &[[120, 10, 10], [20, 0, 0], [200, 30, 30]],
            &[[0, 90, 40], [0, 50, 20], [30, 140, 70]],
        ];
        for colors in samples {
            let px: Vec<Rgb> = colors.iter().flat_map(|c| solid(*c, 100)).collect();
            let p = from_pixels(&px);
            assert!(contrast_ratio(p.accent, p.bg) >= MIN_CONTRAST, "{p:?}");
            assert!(contrast_ratio(p.accent, ON_ACCENT) >= MIN_CONTRAST, "{p:?}");
            assert!(relative_luminance(p.bg) < 0.02 && relative_luminance(p.surface) < 0.03);
        }
    }

    #[test]
    fn extraction_is_deterministic() {
        let px: Vec<Rgb> = (0..4000u32)
            .map(|i| [(i * 37 % 256) as u8, (i * 91 % 256) as u8, (i * 13 % 256) as u8])
            .collect();
        assert_eq!(from_pixels(&px), from_pixels(&px));
    }

    #[test]
    fn image_pipeline_skips_transparent_pixels() {
        let mut img = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 255, 0, 0]));
        for x in 0..32 {
            for y in 0..64 {
                img.put_pixel(x, y, image::Rgba([220, 40, 120, 255]));
            }
        }
        let p = from_image(&image::DynamicImage::ImageRgba8(img));
        assert_eq!(p.swatches.len(), 1);
        assert_eq!(p.dominant, [220, 40, 120]);
    }
}
