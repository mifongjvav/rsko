//! Browser (wasm32) font backend: measures and rasterizes glyphs with the
//! HTML Canvas 2D API so the web build works with the browser's installed
//! fonts without bundling a font file or a native FreeType port.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

use crate::config::FontConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontSelection {
    pub face: u32,
    pub synth_bold: bool,
    pub synth_italic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShapedGlyph {
    pub glyph_id: u32,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone)]
pub struct RasterGlyph {
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub pixels: Vec<u8>,
    pub is_color: bool,
}

impl RasterGlyph {
    pub fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            left: 0,
            top: 0,
            pixels: Vec::new(),
            is_color: false,
        }
    }
}

fn css_family(cfg: &FontConfig) -> String {
    let mut parts = Vec::new();
    for name in std::iter::once(&cfg.family).chain(cfg.fallback.iter()) {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        parts.push(format!("\"{escaped}\""));
    }
    parts.push("ui-monospace".into());
    parts.push("SFMono-Regular".into());
    parts.push("Menlo".into());
    parts.push("Consolas".into());
    parts.push("Liberation Mono".into());
    parts.push("monospace".into());
    parts.join(", ")
}

pub struct FontEngine {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    family_css: String,
    weight: u16,
    shape_cache: HashMap<(u32, u32, String), Arc<[ShapedGlyph]>>,
    pub px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strike_offset: f32,
    pub primary_face_name: String,
}

impl FontEngine {
    pub fn new(cfg: &FontConfig, scale_factor: f32) -> Result<Self> {
        let window = web_sys::window().ok_or_else(|| anyhow!("browser window unavailable"))?;
        let document = window
            .document()
            .ok_or_else(|| anyhow!("browser document unavailable"))?;
        let canvas: HtmlCanvasElement = document
            .create_element("canvas")
            .map_err(|_| anyhow!("cannot create font canvas"))?
            .dyn_into()
            .map_err(|_| anyhow!("font canvas has unexpected type"))?;
        canvas.set_width(8);
        canvas.set_height(8);
        let options: JsValue = js_sys::Object::new().into();
        let _ = js_sys::Reflect::set(
            &options,
            &JsValue::from_str("willReadFrequently"),
            &JsValue::TRUE,
        );
        let ctx: CanvasRenderingContext2d = canvas
            .get_context_with_context_options("2d", &options)
            .map_err(|_| anyhow!("cannot create 2d context"))?
            .ok_or_else(|| anyhow!("2d context unavailable"))?
            .dyn_into()
            .map_err(|_| anyhow!("2d context has unexpected type"))?;
        let mut engine = Self {
            canvas,
            ctx,
            family_css: String::new(),
            weight: cfg.weight,
            shape_cache: HashMap::new(),
            px: 14.0,
            cell_w: 8.0,
            cell_h: 18.0,
            baseline: 14.0,
            ascent: 13.0,
            descent: 4.0,
            underline_offset: 2.0,
            underline_thickness: 1.0,
            strike_offset: 4.0,
            primary_face_name: cfg.family.clone(),
        };
        engine.reconfigure(cfg, scale_factor)?;
        Ok(engine)
    }

    pub fn reconfigure(&mut self, cfg: &FontConfig, scale_factor: f32) -> Result<()> {
        self.family_css = css_family(cfg);
        self.weight = cfg.weight;
        self.shape_cache.clear();
        let px_int = ((cfg.size * scale_factor).round() as u32).max(1);
        self.px = px_int as f32;
        self.primary_face_name = cfg.family.clone();
        let font = format!("{} {}px {}", self.weight, px_int, self.family_css);
        self.ctx.set_font(&font);
        let metrics = self
            .ctx
            .measure_text("M")
            .map_err(|_| anyhow!("measure_text failed"))?;
        let adv = metrics.width() as f32;
        self.cell_w = adv.round().clamp(1.0, self.px * 2.0);
        self.cell_h = (self.px * cfg.line_height).round().max(self.px + 2.0);
        let mut ascent = metrics.font_bounding_box_ascent() as f32;
        let mut descent = metrics.font_bounding_box_descent() as f32;
        if !ascent.is_finite() || ascent <= 0.0 {
            ascent = self.px * 0.9;
        }
        if !descent.is_finite() || descent <= 0.0 {
            descent = self.px * 0.25;
        }
        self.ascent = ascent.max(self.px * 0.7);
        self.descent = descent.max(self.px * 0.15);
        let content = self.ascent + self.descent;
        let extra = self.cell_h - content;
        self.baseline = if extra >= 0.0 {
            (extra * 0.5 + self.ascent).round()
        } else {
            (self.cell_h - self.descent).round()
        };
        self.underline_offset = (self.px * 0.13).round().clamp(1.0, self.cell_h * 0.3);
        self.underline_thickness = (self.px * 0.07).round().clamp(1.0, 3.0);
        self.strike_offset = (self.px * 0.30).round();
        Ok(())
    }

    pub fn select_font(&mut self, _ch: char, bold: bool, italic: bool) -> FontSelection {
        FontSelection {
            face: (bold as u32) | ((italic as u32) << 1),
            synth_bold: false,
            synth_italic: false,
        }
    }

    pub fn shape_run(
        &mut self,
        face_idx: u32,
        text: &str,
        cell_count: usize,
    ) -> Arc<[ShapedGlyph]> {
        if text.is_empty() || cell_count == 0 {
            return Arc::from([]);
        }
        let key = (face_idx, cell_count as u32, text.to_string());
        if let Some(hit) = self.shape_cache.get(&key) {
            return hit.clone();
        }
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return Arc::from([]);
        }
        let mut pen_x = 0.0f32;
        let mut out = Vec::with_capacity(chars.len());
        for &ch in &chars {
            out.push(ShapedGlyph {
                glyph_id: ch as u32,
                x: pen_x,
                y: 0.0,
            });
            pen_x += crate::term::char_cell_width(ch) as f32 * self.cell_w;
        }
        let arc: Arc<[ShapedGlyph]> = out.into();
        if self.shape_cache.len() >= 2048 {
            self.shape_cache.clear();
        }
        self.shape_cache.insert(key, arc.clone());
        arc
    }

    pub fn rasterize(
        &mut self,
        face_idx: u32,
        glyph_id: u32,
        synth_bold: bool,
        synth_italic: bool,
    ) -> RasterGlyph {
        let Some(ch) = char::from_u32(glyph_id) else {
            return RasterGlyph::empty();
        };
        if ch.is_control() {
            return RasterGlyph::empty();
        }
        let bold = face_idx & 1 != 0 || synth_bold;
        let italic = face_idx & 2 != 0 || synth_italic;
        let weight = if bold { 700 } else { self.weight };
        let style = if italic { "italic" } else { "normal" };
        let font = format!("{style} {weight} {}px {}", self.px, self.family_css);
        self.ctx.set_font(&font);
        let mut text_buf = [0u8; 4];
        let text = ch.encode_utf8(&mut text_buf);
        let measured_w = self
            .ctx
            .measure_text(text)
            .map(|m| m.width() as f32)
            .unwrap_or(self.cell_w);
        let w = (measured_w.max(2.0 * self.cell_w) + 6.0).ceil().max(8.0) as u32;
        let h = (self.cell_h + 6.0).ceil().max(8.0) as u32;
        self.canvas.set_width(w);
        self.canvas.set_height(h);
        self.ctx.set_font(&font);
        self.ctx.set_fill_style_str("#ffffff");
        self.ctx.set_text_baseline("alphabetic");
        self.ctx.clear_rect(0.0, 0.0, w as f64, h as f64);
        let pad_x = 3.0f32;
        let pad_y = 3.0f32;
        let baseline = pad_y + self.baseline;
        let _ = self.ctx.fill_text(text, pad_x as f64, baseline as f64);
        let Ok(image) = self.ctx.get_image_data(0.0, 0.0, w as f64, h as f64) else {
            return RasterGlyph::empty();
        };
        let data = image.data();
        let (iw, ih) = (image.width() as usize, image.height() as usize);
        if data.0.len() < iw * ih * 4 {
            return RasterGlyph::empty();
        }
        let mut min_x = iw;
        let mut max_x = 0usize;
        let mut min_y = ih;
        let mut max_y = 0usize;
        let mut is_color = false;
        for y in 0..ih {
            for x in 0..iw {
                let off = (y * iw + x) * 4;
                let r = data.0[off];
                let g = data.0[off + 1];
                let b = data.0[off + 2];
                let a = data.0[off + 3];
                if a != 0 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x + 1);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y + 1);
                    if r != 255 || g != 255 || b != 255 {
                        is_color = true;
                    }
                }
            }
        }
        if min_x >= max_x || min_y >= max_y {
            return RasterGlyph::empty();
        }
        let gw = (max_x - min_x) as u32;
        let gh = (max_y - min_y) as u32;
        let mut pixels = vec![0u8; (gw * gh * 4) as usize];
        for y in 0..gh as usize {
            let src_y = min_y + y;
            for x in 0..gw as usize {
                let src = (src_y * iw + (min_x + x)) * 4;
                let dst = (y * gw as usize + x) * 4;
                let a = data.0[src + 3];
                if a == 0 {
                    continue;
                }
                let (r, g, b) = if is_color {
                    (data.0[src], data.0[src + 1], data.0[src + 2])
                } else {
                    (255, 255, 255)
                };
                pixels[dst] = r;
                pixels[dst + 1] = g;
                pixels[dst + 2] = b;
                pixels[dst + 3] = a;
            }
        }
        let left = min_x as i32 - pad_x.round() as i32;
        let top = baseline.round() as i32 - min_y as i32;
        RasterGlyph {
            width: gw,
            height: gh,
            left,
            top,
            pixels,
            is_color,
        }
    }

    pub fn families_hint(&self) -> String {
        format!(
            "{} (primary), browser canvas fallback",
            self.primary_face_name
        )
    }
}

impl Drop for FontEngine {
    fn drop(&mut self) {
        let _ = &self.canvas;
    }
}
