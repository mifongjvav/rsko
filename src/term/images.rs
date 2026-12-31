//! Sixel graphics: decode DEC Sixel streams into RGBA bitmaps and keep them
//! anchored to absolute terminal lines so they scroll with text/scrollback.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::sync::Arc;

const MAX_DIM: u32 = 8192;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_STORED_IMAGES: usize = 128;
const MAX_PLACEMENTS: usize = 256;
const MAX_IMAGE_BYTES: usize = 96 * 1024 * 1024;

/// Decoded RGBA8 image shared between the terminal store and the renderer.
#[derive(Debug)]
pub struct ImageData {
    /// Monotonic unique id (stable for the renderer texture cache).
    pub uid: u64,
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA8, `width * height * 4` bytes.
    pub rgba: Arc<Vec<u8>>,
}

impl ImageData {
    fn bytes(&self) -> usize {
        self.rgba.len()
    }
}

/// A displayed image anchored to an absolute terminal line + column cell.
#[derive(Clone, Debug)]
pub struct Placement {
    pub image: Arc<ImageData>,
    /// True for a placement belonging to the alternate screen buffer.
    pub alt: bool,
    /// Absolute line index of the top-left anchor cell.
    pub anchor_abs: usize,
    pub col: usize,
    pub offset_x: f32,
    pub offset_y: f32,
    pub dst_w: f32,
    pub dst_h: f32,
    /// Cell height (physical px) when the image was placed, so font zoom can
    /// scale the image along with the terminal cells.
    pub base_cell_h: f32,
    /// Source crop rectangle in image pixels.
    pub src_x: f32,
    pub src_y: f32,
    pub src_w: f32,
    pub src_h: f32,
    pub z: i32,
}

/// Geometry/context needed to interpret Sixel placement.
#[derive(Clone, Copy, Debug)]
pub struct ImageCtx {
    pub cursor_col: usize,
    pub cell_h: f32,
    pub anchor_abs: usize,
    pub alt: bool,
}

pub struct Images {
    images: Vec<Arc<ImageData>>,
    placements: Vec<Placement>,
    next_uid: u64,
    total_bytes: usize,
}

impl Images {
    pub fn new() -> Self {
        Self {
            images: Vec::new(),
            placements: Vec::new(),
            next_uid: 1,
            total_bytes: 0,
        }
    }

    pub fn placements(&self) -> &[Placement] {
        &self.placements
    }

    pub fn clear(&mut self) {
        self.images.clear();
        self.placements.clear();
        self.total_bytes = 0;
    }

    /// Clear placements belonging to the alternate screen buffer.
    pub fn clear_alt(&mut self) {
        let before = self.placements.len();
        self.placements.retain(|p| !p.alt);
        if self.placements.len() != before {
            self.prune_images();
        }
    }

    /// Clear main-screen placements (ED 2).
    pub fn clear_main_display(&mut self) {
        let before = self.placements.len();
        self.placements.retain(|p| p.alt);
        if self.placements.len() != before {
            self.prune_images();
        }
    }

    fn prune_images(&mut self) {
        let placements = &self.placements;
        self.images
            .retain(|img| placements.iter().any(|p| p.image.uid == img.uid));
        self.total_bytes = self.images.iter().map(|i| i.bytes()).sum();
    }

    fn enforce_limits(&mut self) {
        while self.placements.len() > MAX_PLACEMENTS {
            self.placements.remove(0);
        }
        loop {
            let over = self.images.len() > MAX_STORED_IMAGES || self.total_bytes > MAX_IMAGE_BYTES;
            if !over {
                break;
            }
            let placements = &self.placements;
            let idx = self
                .images
                .iter()
                .position(|img| !placements.iter().any(|p| p.image.uid == img.uid));
            if let Some(idx) = idx {
                let img = self.images.remove(idx);
                self.total_bytes = self.total_bytes.saturating_sub(img.bytes());
                continue;
            }
            if !self.placements.is_empty() {
                self.placements.remove(0);
                continue;
            }
            let img = self.images.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(img.bytes());
        }
    }

    fn store_rgba(&mut self, width: u32, height: u32, rgba: Vec<u8>) -> Arc<ImageData> {
        let uid = self.next_uid;
        self.next_uid += 1;
        let bytes = rgba.len();
        let data = Arc::new(ImageData {
            uid,
            width,
            height,
            rgba: Arc::new(rgba),
        });
        self.total_bytes += bytes;
        self.images.push(data.clone());
        self.enforce_limits();
        data
    }

    /// Decode a Sixel stream and place the resulting image at the cursor.
    /// Returns the number of terminal rows the image spans so the terminal can
    /// advance the cursor to the line below the image (auto newline).
    pub fn sixel(&mut self, data: &[u8], background: u8, ctx: ImageCtx) -> Option<usize> {
        let Ok((w, h, rgba)) = decode_sixel(data, background) else {
            return None;
        };
        let image = self.store_rgba(w, h, rgba);
        self.placements.push(Placement {
            image,
            alt: ctx.alt,
            anchor_abs: ctx.anchor_abs,
            col: ctx.cursor_col,
            offset_x: 0.0,
            offset_y: 0.0,
            dst_w: w as f32,
            dst_h: h as f32,
            base_cell_h: ctx.cell_h.max(1.0),
            src_x: 0.0,
            src_y: 0.0,
            src_w: w as f32,
            src_h: h as f32,
            z: 0,
        });
        self.enforce_limits();
        let rows = (h as f32 / ctx.cell_h.max(1.0)).ceil().max(1.0) as usize;
        Some(rows)
    }
}

fn validate_dimensions(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || w > MAX_DIM || h > MAX_DIM || w as u64 * h as u64 > MAX_PIXELS {
        return Err("image dimensions out of range".to_string());
    }
    Ok(())
}

// -------------------------------------------------------------------------
// Sixel decoder
// -------------------------------------------------------------------------

struct SixelCanvas {
    w: usize,
    h: usize,
    pixels: Vec<u8>,
    bg: [u8; 4],
}

impl SixelCanvas {
    fn new(bg: [u8; 4]) -> Self {
        Self {
            w: 0,
            h: 0,
            pixels: Vec::new(),
            bg,
        }
    }

    fn ensure(&mut self, w: usize, h: usize) -> bool {
        let w = w.min(MAX_DIM as usize);
        let h = h.min(MAX_DIM as usize);
        if w == 0 || h == 0 {
            return true;
        }
        if w as u64 * h as u64 > MAX_PIXELS {
            return false;
        }
        if w <= self.w && h <= self.h {
            return true;
        }
        let nw = self.w.max(w);
        let nh = self.h.max(h);
        let mut next = vec![0u8; nw * nh * 4];
        for row in 0..nh {
            for col in 0..nw {
                let px = if row < self.h && col < self.w {
                    let src = (row * self.w + col) * 4;
                    [
                        self.pixels[src],
                        self.pixels[src + 1],
                        self.pixels[src + 2],
                        self.pixels[src + 3],
                    ]
                } else {
                    self.bg
                };
                let d = (row * nw + col) * 4;
                next[d..d + 4].copy_from_slice(&px);
            }
        }
        self.w = nw;
        self.h = nh;
        self.pixels = next;
        true
    }

    fn set(&mut self, x: usize, y: usize, color: [u8; 4]) {
        if x >= MAX_DIM as usize || y >= MAX_DIM as usize {
            return;
        }
        if !self.ensure(x + 1, y + 1) {
            return;
        }
        let idx = (y * self.w + x) * 4;
        self.pixels[idx..idx + 4].copy_from_slice(&color);
    }
}

fn sixel_hls_to_rgb(h: f32, l: f32, s: f32) -> [u8; 3] {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let l = (l / 100.0).clamp(0.0, 1.0);
    let s = (s / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let to_u8 = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to_u8(r), to_u8(g), to_u8(b)]
}

fn decode_sixel(data: &[u8], background: u8) -> Result<(u32, u32, Vec<u8>), String> {
    let mut palette = [[0u8, 0, 0, 255]; 1024];
    let transparent_bg = background != 0;
    let bg = if transparent_bg {
        [0, 0, 0, 0]
    } else {
        palette[0]
    };
    let mut canvas = SixelCanvas::new(bg);
    let mut color_idx = 0usize;
    let mut x = 0usize;
    let mut y = 0usize;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut i = 0usize;
    let n = data.len();
    let read_num = |data: &[u8], i: &mut usize| -> Option<i64> {
        let start = *i;
        while *i < data.len() && data[*i].is_ascii_digit() {
            *i += 1;
        }
        if *i == start {
            None
        } else {
            std::str::from_utf8(&data[start..*i]).ok()?.parse().ok()
        }
    };
    while i < n {
        match data[i] {
            b'"' => {
                i += 1;
                let mut vals = [0i64; 4];
                for v in vals.iter_mut() {
                    *v = read_num(data, &mut i).unwrap_or(0);
                    if i < n && data[i] == b';' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                if vals[2] > 0 && vals[3] > 0 {
                    let _ = canvas.ensure(vals[2] as usize, vals[3] as usize);
                }
            }
            b'#' => {
                i += 1;
                let pc = read_num(data, &mut i).unwrap_or(0);
                if i < n && data[i] == b';' {
                    i += 1;
                    let pu = read_num(data, &mut i).unwrap_or(0);
                    let mut vals = [0i64; 3];
                    for v in vals.iter_mut() {
                        if i < n && data[i] == b';' {
                            i += 1;
                        }
                        *v = read_num(data, &mut i).unwrap_or(0);
                    }
                    if (pc as usize) < palette.len() {
                        let rgb = if pu == 1 {
                            sixel_hls_to_rgb(vals[0] as f32, vals[1] as f32, vals[2] as f32)
                        } else {
                            [
                                ((vals[0].clamp(0, 100) as f32) * 2.55).round() as u8,
                                ((vals[1].clamp(0, 100) as f32) * 2.55).round() as u8,
                                ((vals[2].clamp(0, 100) as f32) * 2.55).round() as u8,
                            ]
                        };
                        palette[pc as usize] = [rgb[0], rgb[1], rgb[2], 255];
                    }
                }
                if (pc as usize) < palette.len() {
                    color_idx = pc as usize;
                }
            }
            b'!' => {
                i += 1;
                let count = read_num(data, &mut i).unwrap_or(1).clamp(1, 8192) as usize;
                if i >= n {
                    break;
                }
                let b = data[i];
                i += 1;
                if (0x3F..=0x7E).contains(&b) {
                    let bits = b - 0x3F;
                    for _ in 0..count {
                        for dy in 0..6 {
                            if bits & (1 << dy) != 0 {
                                canvas.set(x, y + dy, palette[color_idx]);
                                max_x = max_x.max(x + 1);
                                max_y = max_y.max(y + dy + 1);
                            }
                        }
                        x += 1;
                    }
                }
            }
            b'$' => {
                x = 0;
                i += 1;
            }
            b'-' => {
                x = 0;
                y += 6;
                i += 1;
            }
            b'?'..=b'~' => {
                let bits = data[i] - 0x3F;
                i += 1;
                for dy in 0..6 {
                    if bits & (1 << dy) != 0 {
                        canvas.set(x, y + dy, palette[color_idx]);
                        max_x = max_x.max(x + 1);
                        max_y = max_y.max(y + dy + 1);
                    }
                }
                x += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    if max_x == 0 || max_y == 0 {
        return Err("empty sixel image".into());
    }
    validate_dimensions(max_x as u32, max_y as u32)?;
    let w = max_x.min(canvas.w);
    let h = max_y.min(canvas.h);
    let mut out = vec![0u8; w * h * 4];
    for row in 0..h {
        let src = &canvas.pixels[row * canvas.w * 4..row * canvas.w * 4 + w * 4];
        out[row * w * 4..(row + 1) * w * 4].copy_from_slice(src);
    }
    Ok((w as u32, h as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixel_decodes_basic_blocks_and_palette() {
        // 6x6 red block: define color 1 as RGB 100,0,0 then draw 2 columns
        // wide (repeat 2) full-height sixel '~' (bits 0..5 set).
        let mut data = Vec::new();
        data.extend_from_slice(b"\"1;1;12;6#1;2;100;0;0!2~");
        let (w, h, rgba) = decode_sixel(&data, 1).unwrap();
        assert_eq!((w, h), (2, 6));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(rgba.len(), 2 * 6 * 4);
    }

    #[test]
    fn sixel_places_image_at_cursor() {
        let mut images = Images::new();
        let ctx = ImageCtx {
            cursor_col: 2,
            cell_h: 16.0,
            anchor_abs: 5,
            alt: false,
        };
        let rows = images.sixel(b"\"1;1;12;6#1;2;100;0;0!2~", 1, ctx);
        assert_eq!(rows, Some(1));
        assert_eq!(images.placements().len(), 1);
        let p = &images.placements()[0];
        assert_eq!((p.image.width, p.image.height), (2, 6));
        assert_eq!((p.col, p.anchor_abs), (2, 5));
        assert_eq!(p.base_cell_h, 16.0);
        images.clear_alt();
        assert_eq!(images.placements().len(), 1);
        images.clear_main_display();
        assert!(images.placements().is_empty());
    }
}
