//! Encode PNG/JPEG/GIF/BMP images as DEC Sixel for rsko.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read;
use std::io::Write as _;
use std::path::Path;

use anyhow::{bail, Context, Result};
use clap::Args as ClapArgs;
use image::imageops::FilterType;
use image::DynamicImage;

const MAX_DIM: u32 = 8192;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_COLORS: usize = 255;
const TRANSPARENT: u8 = 255;
const BACKING_RGB: [u8; 3] = [28, 32, 40];

#[derive(ClapArgs, Debug, Clone)]
pub struct Args {
    /// Image file (PNG, JPEG, GIF, BMP), or '-' to read from stdin
    #[arg(value_name = "FILE")]
    pub file: String,

    /// Target width in pixels (aspect ratio preserved)
    #[arg(long, conflicts_with = "scale")]
    pub width: Option<u32>,

    /// Target height in pixels (aspect ratio preserved; with --width acts as a fit box)
    #[arg(long, conflicts_with = "scale")]
    pub height: Option<u32>,

    /// Scale factor (1.0 = original size)
    #[arg(long, conflicts_with_all = ["width", "height"])]
    pub scale: Option<f32>,

    /// Disable Floyd-Steinberg dithering
    #[arg(long)]
    pub no_dither: bool,
}

fn load_image(file: &str) -> Result<DynamicImage> {
    if file == "-" {
        let mut data = Vec::new();
        std::io::stdin()
            .read_to_end(&mut data)
            .context("failed to read image data from stdin")?;
        image::load_from_memory(&data).context("failed to decode image from stdin")
    } else {
        image::open(Path::new(file)).with_context(|| format!("failed to open image {file}"))
    }
}

fn target_dimensions(ow: u32, oh: u32, args: &Args) -> Result<(u32, u32)> {
    let (ow_f, oh_f) = (ow as f64, oh as f64);
    let (mut w, mut h) = if let Some(scale) = args.scale {
        if !scale.is_finite() || scale <= 0.0 {
            bail!("--scale must be a positive finite number");
        }
        let s = scale as f64;
        ((ow_f * s).round().max(1.0), (oh_f * s).round().max(1.0))
    } else if args.width.is_some() || args.height.is_some() {
        let sx = args.width.map(|v| v as f64 / ow_f);
        let sy = args.height.map(|v| v as f64 / oh_f);
        let s = match (sx, sy) {
            (Some(x), Some(y)) => x.min(y),
            (Some(x), None) => x,
            (None, Some(y)) => y,
            (None, None) => 1.0,
        };
        if !s.is_finite() || s <= 0.0 {
            bail!("--width/--height must be greater than zero");
        }
        ((ow_f * s).round().max(1.0), (oh_f * s).round().max(1.0))
    } else {
        (ow_f, oh_f)
    };
    if w > MAX_DIM as f64 || h > MAX_DIM as f64 || w * h > MAX_PIXELS as f64 {
        let s = (MAX_DIM as f64 / w)
            .min(MAX_DIM as f64 / h)
            .min((MAX_PIXELS as f64 / (w * h)).sqrt());
        w = (w * s).floor().max(1.0);
        h = (h * s).floor().max(1.0);
        eprintln!(
            "rsko-cli: image scaled down to {}x{} (rsko Sixel limit)",
            w as u32, h as u32
        );
    }
    Ok((w.round().max(1.0) as u32, h.round().max(1.0) as u32))
}

#[derive(Clone)]
struct Bucket {
    pixels: Vec<[u8; 3]>,
    min: [u8; 3],
    max: [u8; 3],
}

impl Bucket {
    fn new(pixels: Vec<[u8; 3]>) -> Self {
        let mut min = [255u8; 3];
        let mut max = [0u8; 3];
        for p in &pixels {
            for c in 0..3 {
                min[c] = min[c].min(p[c]);
                max[c] = max[c].max(p[c]);
            }
        }
        Self { pixels, min, max }
    }

    fn range(&self) -> [u8; 3] {
        [
            self.max[0].saturating_sub(self.min[0]),
            self.max[1].saturating_sub(self.min[1]),
            self.max[2].saturating_sub(self.min[2]),
        ]
    }

    fn max_range(&self) -> u8 {
        let r = self.range();
        r[0].max(r[1]).max(r[2])
    }

    fn average(&self) -> [u8; 3] {
        if self.pixels.is_empty() {
            return [0, 0, 0];
        }
        let mut sum = [0u64; 3];
        for p in &self.pixels {
            sum[0] += p[0] as u64;
            sum[1] += p[1] as u64;
            sum[2] += p[2] as u64;
        }
        let n = self.pixels.len() as u64;
        [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8]
    }
}

fn build_palette(samples: &[[u8; 3]], max_colors: usize) -> Vec<[u8; 3]> {
    if samples.is_empty() {
        return vec![[0, 0, 0]];
    }
    // Fast path for images with few distinct colors.
    let mut unique: Vec<[u8; 3]> = Vec::new();
    let mut seen: HashSet<[u8; 3]> = HashSet::new();
    let mut too_many = false;
    for &p in samples {
        if seen.insert(p) {
            unique.push(p);
            if unique.len() > max_colors {
                too_many = true;
                break;
            }
        }
    }
    if !too_many {
        return unique;
    }

    let mut buckets = vec![Bucket::new(samples.to_vec())];
    while buckets.len() < max_colors {
        let Some((idx, _)) = buckets
            .iter()
            .enumerate()
            .filter(|(_, b)| b.pixels.len() > 1 && b.max_range() > 0)
            .max_by_key(|(_, b)| (b.max_range() as u32) * (b.pixels.len() as u32))
        else {
            break;
        };
        let bucket = buckets.swap_remove(idx);
        let r = bucket.range();
        let channel = if r[0] >= r[1] && r[0] >= r[2] {
            0
        } else if r[1] >= r[2] {
            1
        } else {
            2
        };
        let mut pixels = bucket.pixels;
        pixels.sort_unstable_by_key(|p| p[channel]);
        let mid = pixels.len() / 2;
        let right = pixels.split_off(mid);
        buckets.push(Bucket::new(pixels));
        buckets.push(Bucket::new(right));
    }
    let mut palette: Vec<[u8; 3]> = buckets.iter().map(Bucket::average).collect();
    palette.sort_unstable();
    palette.dedup();
    if palette.len() > max_colors {
        palette.truncate(max_colors);
    }
    palette
}

fn nearest_index(palette: &[[u8; 3]], rgb: [u8; 3]) -> u8 {
    let mut best = 0usize;
    let mut best_d = u32::MAX;
    for (i, c) in palette.iter().enumerate() {
        let dr = rgb[0] as i32 - c[0] as i32;
        let dg = rgb[1] as i32 - c[1] as i32;
        let db = rgb[2] as i32 - c[2] as i32;
        // Perceptual-ish weights (green is most important).
        let d = (2 * dr * dr + 4 * dg * dg + 3 * db * db) as u32;
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best as u8
}

fn build_lut(palette: &[[u8; 3]]) -> Vec<u8> {
    let mut lut = vec![0u8; 32 * 32 * 32];
    for ri in 0..32u32 {
        for gi in 0..32u32 {
            for bi in 0..32u32 {
                let rgb = [
                    (ri * 8 + 4).min(255) as u8,
                    (gi * 8 + 4).min(255) as u8,
                    (bi * 8 + 4).min(255) as u8,
                ];
                let idx = nearest_index(palette, rgb);
                lut[((ri << 10) | (gi << 5) | bi) as usize] = idx;
            }
        }
    }
    lut
}

fn quantize_pixels(
    width: usize,
    height: usize,
    rgba: &[u8],
    palette: &[[u8; 3]],
    lut: &[u8],
    has_transparency: bool,
    dither: bool,
) -> Vec<u8> {
    let mut indices = vec![TRANSPARENT; width * height];
    if palette.len() == 1 && !has_transparency {
        indices.fill(0);
        return indices;
    }
    let mut cur = vec![[0.0f32; 3]; width + 2];
    let mut next = vec![[0.0f32; 3]; width + 2];
    let pal_len = palette.len() as u8;
    for y in 0..height {
        for e in next.iter_mut() {
            *e = [0.0; 3];
        }
        for x in 0..width {
            let p = &rgba[(y * width + x) * 4..(y * width + x) * 4 + 4];
            if has_transparency && p[3] < 128 {
                indices[y * width + x] = TRANSPARENT;
                cur[x + 1] = [0.0; 3];
                continue;
            }
            let mut rgb = if p[3] == 255 {
                [p[0] as f32, p[1] as f32, p[2] as f32]
            } else {
                let a = p[3] as u32;
                let inv = 255 - a;
                [
                    ((p[0] as u32 * a + BACKING_RGB[0] as u32 * inv) / 255) as f32,
                    ((p[1] as u32 * a + BACKING_RGB[1] as u32 * inv) / 255) as f32,
                    ((p[2] as u32 * a + BACKING_RGB[2] as u32 * inv) / 255) as f32,
                ]
            };
            if dither {
                for c in 0..3 {
                    rgb[c] = (rgb[c] + cur[x + 1][c]).clamp(0.0, 255.0);
                }
            }
            let ri = ((rgb[0] as u8) >> 3) as usize;
            let gi = ((rgb[1] as u8) >> 3) as usize;
            let bi = ((rgb[2] as u8) >> 3) as usize;
            let mut idx = lut[(ri << 10) | (gi << 5) | bi];
            if idx >= pal_len {
                idx = nearest_index(palette, [rgb[0] as u8, rgb[1] as u8, rgb[2] as u8]);
            }
            indices[y * width + x] = idx;
            if dither {
                let pal = palette[idx as usize];
                let err = [
                    rgb[0] - pal[0] as f32,
                    rgb[1] - pal[1] as f32,
                    rgb[2] - pal[2] as f32,
                ];
                for c in 0..3 {
                    let e = err[c];
                    cur[x + 2][c] += e * 7.0 / 16.0;
                    next[x][c] += e * 3.0 / 16.0;
                    next[x + 1][c] += e * 5.0 / 16.0;
                    next[x + 2][c] += e * 1.0 / 16.0;
                }
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }
    indices
}

fn push_rle(out: &mut Vec<u8>, ch: u8, count: usize) {
    if count == 0 {
        return;
    }
    if count >= 4 {
        out.extend_from_slice(format!("!{count}").as_bytes());
        out.push(ch);
    } else {
        for _ in 0..count {
            out.push(ch);
        }
    }
}

fn encode_indices(
    width: u32,
    height: u32,
    palette: &[[u8; 3]],
    indices: &[u8],
    transparent: bool,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = Vec::new();
    out.extend_from_slice(if transparent {
        b"\x1bP0;1;0q"
    } else {
        b"\x1bP0;0;0q"
    });
    let mut header = String::new();
    let _ = write!(header, "\"1;1;{width};{height}");
    out.extend_from_slice(header.as_bytes());
    for (i, c) in palette.iter().enumerate() {
        let r = (c[0] as u32 * 100 + 127) / 255;
        let g = (c[1] as u32 * 100 + 127) / 255;
        let b = (c[2] as u32 * 100 + 127) / 255;
        let _ = write!(out, "#{i};2;{r};{g};{b}");
    }
    let mut masks = vec![Vec::<u8>::new(); palette.len()];
    let mut used = vec![false; palette.len()];
    let mut y0 = 0usize;
    while y0 < h {
        let rows = (h - y0).min(6);
        for u in used.iter_mut() {
            *u = false;
        }
        for x in 0..w {
            for dy in 0..rows {
                let idx = indices[(y0 + dy) * w + x];
                if idx == TRANSPARENT {
                    continue;
                }
                let ci = idx as usize;
                if ci >= palette.len() {
                    continue;
                }
                if !used[ci] {
                    used[ci] = true;
                    masks[ci].clear();
                    masks[ci].resize(w, 0);
                }
                masks[ci][x] |= 1 << dy;
            }
        }
        for ci in 0..palette.len() {
            if !used[ci] {
                continue;
            }
            let m = &masks[ci];
            let Some(last) = m.iter().rposition(|&v| v != 0) else {
                continue;
            };
            let _ = write!(out, "#{ci}");
            let mut x = 0usize;
            while x <= last {
                let v = m[x];
                let mut n = 1usize;
                while x + n <= last && m[x + n] == v {
                    n += 1;
                }
                push_rle(&mut out, 0x3F + (v & 0x3F), n);
                x += n;
            }
            out.push(b'$');
        }
        y0 += 6;
        if y0 < h {
            out.push(b'-');
        }
    }
    out.extend_from_slice(b"\x1b\\");
    out
}

/// Encode straight-alpha RGBA pixels as a Sixel DCS sequence.
pub fn encode_rgba(width: u32, height: u32, rgba: &[u8], dither: bool) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!("image is empty");
    }
    if width > MAX_DIM || height > MAX_DIM || width as u64 * height as u64 > MAX_PIXELS {
        bail!("image dimensions exceed rsko Sixel limits ({MAX_DIM}px, {MAX_PIXELS} pixels)");
    }
    let want = width as usize * height as usize * 4;
    if rgba.len() < want {
        bail!("RGBA buffer too short");
    }
    let has_transparency = rgba[..want].chunks_exact(4).any(|p| p[3] < 128);
    let opaque_count = if has_transparency {
        rgba[..want].chunks_exact(4).filter(|p| p[3] >= 128).count()
    } else {
        width as usize * height as usize
    };
    if opaque_count == 0 {
        bail!("image has no opaque pixels");
    }
    let stride = (opaque_count / 65536).max(1);
    let mut samples = Vec::with_capacity((opaque_count / stride + 1).min(65537));
    let mut seen_opaque = 0usize;
    for p in rgba[..want].chunks_exact(4) {
        if has_transparency && p[3] < 128 {
            continue;
        }
        if seen_opaque % stride == 0 {
            // Blend semi-transparent pixels over the dark window backing so
            // the single-bit Sixel transparency looks natural.
            if p[3] < 255 {
                let a = p[3] as u32;
                let inv = 255 - a;
                samples.push([
                    ((p[0] as u32 * a + BACKING_RGB[0] as u32 * inv) / 255) as u8,
                    ((p[1] as u32 * a + BACKING_RGB[1] as u32 * inv) / 255) as u8,
                    ((p[2] as u32 * a + BACKING_RGB[2] as u32 * inv) / 255) as u8,
                ]);
            } else {
                samples.push([p[0], p[1], p[2]]);
            }
        }
        seen_opaque += 1;
    }
    let palette = build_palette(&samples, MAX_COLORS);
    if palette.is_empty() {
        bail!("image has no usable colors");
    }
    let lut = build_lut(&palette);
    let indices = quantize_pixels(
        width as usize,
        height as usize,
        &rgba[..want],
        &palette,
        &lut,
        has_transparency,
        dither,
    );
    Ok(encode_indices(
        width,
        height,
        &palette,
        &indices,
        has_transparency,
    ))
}

pub fn encode_args(args: &Args) -> Result<Vec<u8>> {
    let img = load_image(&args.file)?;
    let (ow, oh) = (img.width(), img.height());
    let (w, h) = target_dimensions(ow, oh, args)?;
    let rgba = if (w, h) == (ow, oh) {
        img.to_rgba8()
    } else {
        img.resize_exact(w, h, FilterType::Lanczos3).to_rgba8()
    };
    encode_rgba(w, h, rgba.as_raw(), !args.no_dither)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_opaque_blocks() {
        let rgba = vec![255, 0, 0, 255, 255, 0, 0, 255].repeat(2);
        let out = encode_rgba(2, 2, &rgba, false).unwrap();
        let s = String::from_utf8_lossy(&out);
        assert!(s.starts_with("\x1bP0;0;0q\"1;1;2;2"));
        assert!(s.contains("#0;2;100;0;0"));
        assert!(s.ends_with("\x1b\\"));
    }

    #[test]
    fn encodes_transparent_pixels_with_skip() {
        let mut rgba = vec![0u8; 2 * 4];
        rgba[0..4].copy_from_slice(&[0, 0, 0, 0]);
        rgba[4..8].copy_from_slice(&[255, 0, 0, 255]);
        let out = encode_rgba(2, 1, &rgba, false).unwrap();
        let s = String::from_utf8_lossy(&out);
        assert!(s.starts_with("\x1bP0;1;0q"));
        let body = s.split("\"1;1;2;1").nth(1).unwrap();
        let data = body.split("\x1b\\").next().unwrap();
        // Palette definition is followed by data with a skipped column and a
        // painted column; the painted column is encoded as '@' (bit 0 set).
        assert!(data.ends_with("?@$"));
    }

    #[test]
    fn palette_quantizes_gradient_to_limit() {
        let samples: Vec<[u8; 3]> = (0..=255).map(|v| [v, 255 - v, v / 2]).collect();
        let palette = build_palette(&samples, MAX_COLORS);
        assert!(!palette.is_empty());
        assert!(palette.len() <= MAX_COLORS);
        let lut = build_lut(&palette);
        assert_eq!(lut.len(), 32 * 32 * 32);
    }
}
