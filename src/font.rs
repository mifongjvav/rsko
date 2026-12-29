//! Font discovery, shaping (ligatures) and FreeType rasterization.
//!
//! Shaping is done with rustybuzz (HarfBuzz algorithm) and rasterization with
//! FreeType using light hinting, matching the crisp look of Kitty/foot. Glyph
//! runs are stretched onto the cell grid so ligatures keep exact terminal cell
//! widths.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, bail, Result};
use fontdb::{Database, Family, Query, Style, Weight};
use freetype_sys as ft;
use rustybuzz::{Direction, Feature, UnicodeBuffer};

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
    /// Horizontal offset in pixels from the start of the shaped run.
    pub x: f32,
    /// Vertical offset in pixels (positive = down) relative to the baseline.
    pub y: f32,
}

#[derive(Debug, Clone)]
pub struct RasterGlyph {
    pub width: u32,
    pub height: u32,
    /// Bitmap left bearing in pixels relative to the pen position.
    pub left: i32,
    /// Bitmap top in pixels above the baseline (positive = up).
    pub top: i32,
    /// RGBA8, straight alpha. For grayscale glyphs RGB is 255 and alpha is
    /// coverage.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hinting {
    None,
    Slight,
    Normal,
}

#[derive(Debug, Clone)]
struct FeatureSpec {
    tag: [u8; 4],
    value: u32,
}

enum FaceData {
    /// Shared (memory-mapped) font bytes owned by fontdb's cache; keeping the
    /// Arc alive keeps the mapping valid without copying tens of megabytes.
    Shared(std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>),
    Owned(Vec<u8>),
}

impl FaceData {
    #[inline]
    fn bytes(&self) -> &[u8] {
        match self {
            FaceData::Shared(arc) => arc.as_ref().as_ref(),
            FaceData::Owned(vec) => vec.as_slice(),
        }
    }
}

struct LoadedFace {
    data: FaceData,
    face_index: u32,
    face: ft::FT_Face,
    upem: f32,
    scalable: bool,
}

impl Drop for LoadedFace {
    fn drop(&mut self) {
        unsafe {
            if !self.face.is_null() {
                ft::FT_Done_Face(self.face);
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct StyleFace {
    face: u32,
    synth_bold: bool,
    synth_italic: bool,
}

impl Default for StyleFace {
    fn default() -> Self {
        Self {
            face: 0,
            synth_bold: false,
            synth_italic: false,
        }
    }
}

pub struct FontEngine {
    lib: ft::FT_Library,
    db: Database,
    faces: Vec<LoadedFace>,
    loaded_by_id: HashMap<fontdb::ID, u32>,
    primary_family: String,
    fallback_families: Vec<String>,
    primary_styles: [StyleFace; 4],
    fallback_style_cache: HashMap<(String, u8), Option<StyleFace>>,
    char_cache: HashMap<(char, u8), FontSelection>,
    /// Shaped-run cache keyed by `(face, cell_count)` then run text. Color is
    /// not part of shaping, so rainbow/per-cell-colored output (lolcat etc.)
    /// reuses the same shaped glyphs instead of re-running HarfBuzz per cell.
    shape_cache: HashMap<(u32, u32), HashMap<Box<str>, Arc<[ShapedGlyph]>>>,
    base_weight: u16,
    hinting: Hinting,
    features: Vec<FeatureSpec>,

    /// Physical pixel size actually used for rasterization (rounded to int).
    pub px: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Baseline offset from the top of a line cell.
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strike_offset: f32,
    pub primary_face_name: String,
}

// FreeType face handles are only used from the main thread.
unsafe impl Send for LoadedFace {}

impl FontEngine {
    pub fn new(cfg: &FontConfig, scale_factor: f32) -> Result<Self> {
        let mut lib: ft::FT_Library = std::ptr::null_mut();
        let err = unsafe { ft::FT_Init_FreeType(&mut lib) };
        if err != 0 || lib.is_null() {
            bail!("FreeType initialization failed (error {err})");
        }

        let mut db = Database::new();
        db.load_system_fonts();
        if db.len() == 0 {
            unsafe { ft::FT_Done_FreeType(lib) };
            bail!("no system fonts found; install a monospace font (e.g. Cascadia Code)");
        }

        let mut engine = FontEngine {
            lib,
            db,
            faces: Vec::new(),
            loaded_by_id: HashMap::new(),
            primary_family: String::new(),
            fallback_families: Vec::new(),
            primary_styles: [StyleFace::default(); 4],
            fallback_style_cache: HashMap::new(),
            char_cache: HashMap::new(),
            shape_cache: HashMap::new(),
            base_weight: 400,
            hinting: Hinting::Slight,
            features: Vec::new(),
            px: 1.0,
            cell_w: 8.0,
            cell_h: 16.0,
            baseline: 12.0,
            ascent: 12.0,
            descent: 3.0,
            underline_offset: 2.0,
            underline_thickness: 1.0,
            strike_offset: 4.0,
            primary_face_name: String::new(),
        };
        engine.configure(cfg, scale_factor)?;
        Ok(engine)
    }

    /// Reuse this engine's FreeType library and already-scanned font database
    /// at a new config/scale. Used by a forked client/server window process so
    /// it skips system font discovery.
    pub fn reconfigure(&mut self, cfg: &FontConfig, scale_factor: f32) -> Result<()> {
        self.configure(cfg, scale_factor)
    }

    fn configure(&mut self, cfg: &FontConfig, scale_factor: f32) -> Result<()> {
        self.faces.clear();
        self.loaded_by_id.clear();
        self.fallback_style_cache.clear();
        self.char_cache.clear();
        self.shape_cache.clear();
        self.primary_family = cfg.family.clone();
        self.fallback_families = cfg.fallback.clone();
        self.primary_styles = [StyleFace::default(); 4];
        self.primary_face_name.clear();
        let hinting = match cfg.hinting.as_str() {
            "none" => Hinting::None,
            "normal" => Hinting::Normal,
            _ => Hinting::Slight,
        };

        let mut features: Vec<FeatureSpec> = Vec::new();
        // Explicit defaults; custom features below override these.
        if cfg.ligatures {
            features.push(FeatureSpec {
                tag: *b"liga",
                value: 1,
            });
            features.push(FeatureSpec {
                tag: *b"clig",
                value: 1,
            });
            features.push(FeatureSpec {
                tag: *b"calt",
                value: 1,
            });
        } else {
            for tag in [b"liga", b"clig", b"calt", b"dlig", b"rlig"] {
                features.push(FeatureSpec {
                    tag: *tag,
                    value: 0,
                });
            }
        }
        for raw in &cfg.features {
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            let (value, name) = if let Some(rest) = s.strip_prefix('-') {
                (0u32, rest)
            } else if let Some(rest) = s.strip_prefix('+') {
                (1u32, rest)
            } else if let Some((name, val)) = s.split_once('=') {
                (val.parse::<u32>().unwrap_or(1), name)
            } else {
                (1u32, s)
            };
            let mut tag = [b' '; 4];
            for (i, b) in name.bytes().take(4).enumerate() {
                tag[i] = b;
            }
            // Later features override earlier ones with the same tag in
            // rustybuzz, but be explicit and remove duplicates first.
            features.retain(|f| f.tag != tag);
            features.push(FeatureSpec { tag, value });
        }

        let px_int = ((cfg.size * scale_factor).round() as u32).max(1);
        let px = px_int as f32;
        self.hinting = hinting;
        self.features = features;
        self.base_weight = cfg.weight;
        self.px = px;
        // Resolve primary family, falling back to the generic monospace family.
        let mut family = cfg.family.clone();
        if self.family_faces(&family).is_empty() {
            let q = Query {
                families: &[Family::Name(&cfg.family), Family::Monospace],
                weight: Weight(cfg.weight),
                style: Style::Normal,
                stretch: fontdb::Stretch::Normal,
            };
            if let Some(id) = self.db.query(&q) {
                if let Some(info) = self.db.face(id) {
                    if let Some((name, _)) = info.families.first() {
                        family = name.clone();
                    }
                }
            }
        }
        if self.family_faces(&family).is_empty() {
            // Try well-known monospace families before scanning all faces.
            #[cfg(windows)]
            const MONO_CANDIDATES: &[&str] = &[
                "Cascadia Mono",
                "Cascadia Code",
                "Consolas",
                "Lucida Console",
                "Courier New",
            ];
            #[cfg(not(windows))]
            const MONO_CANDIDATES: &[&str] = &[
                "DejaVu Sans Mono",
                "Liberation Mono",
                "Noto Sans Mono",
                "Noto Sans Mono CJK SC",
                "Courier New",
            ];
            for cand in MONO_CANDIDATES {
                if !self.family_faces(cand).is_empty() {
                    family = (*cand).to_string();
                    break;
                }
            }
        }
        if self.family_faces(&family).is_empty() {
            // Then any installed monospaced face.
            if let Some(info) = self.db.faces().find(|f| f.monospaced) {
                if let Some((name, _)) = info.families.first() {
                    family = name.clone();
                }
            }
        }
        if self.family_faces(&family).is_empty() {
            // Last resort: use any face.
            if let Some(info) = self.db.faces().next() {
                if let Some((name, _)) = info.families.first() {
                    family = name.clone();
                }
            }
        }
        if self.family_faces(&family).is_empty() {
            bail!("no usable fonts found");
        }
        self.primary_family = family.clone();

        // If the requested family is not a Nerd Font variant, automatically
        // prefer its installed Nerd-patched sibling for PUA icon fallback
        // (e.g. "Cascadia Code" -> "Cascadia Code NF"). This keeps Nerd Font
        // prompt icons crisp and consistent even with a non-NF primary font.
        let mut nf_fallbacks: Vec<String> = Vec::new();
        for base in [cfg.family.as_str(), family.as_str()] {
            for suffix in [" NF", " Nerd Font Mono", " Nerd Font"] {
                let cand = format!("{base}{suffix}");
                if cand == cfg.family || cand == family {
                    continue;
                }
                if !self.family_faces(&cand).is_empty()
                    && !self.fallback_families.contains(&cand)
                    && !nf_fallbacks.contains(&cand)
                {
                    nf_fallbacks.push(cand);
                }
            }
        }
        for cand in nf_fallbacks.into_iter().rev() {
            self.fallback_families.insert(0, cand);
        }

        log::info!(
            "font family requested {:?}, using {:?} at {}px (fallbacks: {})",
            cfg.family,
            family,
            px_int,
            self.fallback_families.join(", ")
        );

        // Select the four primary faces: normal, bold, italic, bold+italic.
        let styles: [(bool, bool, u16); 4] = [
            (false, false, cfg.weight),
            (true, false, 700),
            (false, true, cfg.weight),
            (true, true, 700),
        ];
        let mut primary_styles = [StyleFace::default(); 4];
        for (idx, (bold, italic, target_weight)) in styles.iter().enumerate() {
            let sf = self
                .pick_style_in_family(&family, *target_weight, *italic, *bold)
                .ok_or_else(|| anyhow!("unable to load primary font family {family:?}"))?;
            primary_styles[idx] = sf;
        }
        self.primary_styles = primary_styles;

        // Font-wide metrics from the primary regular face.
        let normal = self.primary_styles[0];
        self.compute_metrics(cfg, normal.face)?;
        self.primary_face_name = family.clone();
        Ok(())
    }

    fn family_faces<'a>(&'a self, family: &str) -> Vec<fontdb::FaceInfo> {
        self.db
            .faces()
            .filter(|f| {
                f.families
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(family))
            })
            .cloned()
            .collect()
    }

    /// Pick the best face in an exact family for the requested weight/style.
    fn pick_style_in_family(
        &mut self,
        family: &str,
        target_weight: u16,
        want_italic: bool,
        want_bold: bool,
    ) -> Option<StyleFace> {
        let faces = self.family_faces(family);
        if faces.is_empty() {
            return None;
        }
        let has_italic = faces.iter().any(|f| f.style != Style::Normal);
        let synth_italic = want_italic && !has_italic;
        let mut pool: Vec<&fontdb::FaceInfo> = faces
            .iter()
            .filter(|f| {
                if want_italic && has_italic {
                    f.style != Style::Normal
                } else if !want_italic && !synth_italic {
                    f.style == Style::Normal
                } else {
                    true
                }
            })
            .collect();
        if pool.is_empty() {
            pool = faces.iter().collect();
        }
        // Prefer normal (non-italic) faces when not asking for italic.
        if !want_italic {
            let normal_pool: Vec<&fontdb::FaceInfo> = pool
                .iter()
                .copied()
                .filter(|f| f.style == Style::Normal)
                .collect();
            if !normal_pool.is_empty() {
                pool = normal_pool;
            }
        }
        let best = pool
            .into_iter()
            .min_by_key(|f| {
                let dw = (f.weight.0 as i32 - target_weight as i32).abs();
                let style_penalty = if want_italic && f.style == Style::Normal {
                    2000
                } else if !want_italic && f.style != Style::Normal {
                    500
                } else {
                    0
                };
                dw + style_penalty
            })?
            .clone();
        let synth_bold = want_bold && best.weight.0 < 550;
        let face = self
            .load_face_id(best.id)
            .or_else(|e| {
                log::warn!("failed to load face {}: {e:#}", best.post_script_name);
                Err(e)
            })
            .ok()?;
        Some(StyleFace {
            face,
            synth_bold,
            synth_italic,
        })
    }

    fn load_face_id(&mut self, id: fontdb::ID) -> Result<u32> {
        if let Some(&idx) = self.loaded_by_id.get(&id) {
            return Ok(idx);
        }
        // Memory-map font files instead of copying them into the heap; fonts
        // like Cascadia Code NF are ~2.5 MiB each and several faces/variants
        // are typically loaded. SAFETY: font files on disk are not modified
        // while rsko runs (same assumption as fontdb's mmap cache).
        let shared = unsafe { self.db.make_shared_face_data(id) };
        let info = self
            .db
            .face(id)
            .cloned()
            .ok_or_else(|| anyhow!("font face metadata unavailable"))?;
        let face_index = info.index;
        let (data, ptr, len) = if let Some((arc, _)) = shared {
            let (ptr, len) = {
                let bytes: &[u8] = arc.as_ref().as_ref();
                (bytes.as_ptr(), bytes.len())
            };
            (FaceData::Shared(arc), ptr, len)
        } else {
            match &info.source {
                fontdb::Source::SharedFile(_, arc) => {
                    let arc = arc.clone();
                    let (ptr, len) = {
                        let bytes: &[u8] = arc.as_ref().as_ref();
                        (bytes.as_ptr(), bytes.len())
                    };
                    (FaceData::Shared(arc), ptr, len)
                }
                fontdb::Source::File(path) => {
                    let bytes = std::fs::read(path)
                        .map_err(|e| anyhow!("cannot read font {}: {e}", path.display()))?;
                    let ptr = bytes.as_ptr();
                    let len = bytes.len();
                    (FaceData::Owned(bytes), ptr, len)
                }
                fontdb::Source::Binary(arc) => {
                    let bytes: Vec<u8> = arc.as_ref().as_ref().to_vec();
                    let ptr = bytes.as_ptr();
                    let len = bytes.len();
                    (FaceData::Owned(bytes), ptr, len)
                }
            }
        };
        let mut face: ft::FT_Face = std::ptr::null_mut();
        let err = unsafe {
            ft::FT_New_Memory_Face(
                self.lib,
                ptr,
                len as ft::FT_Long,
                face_index as ft::FT_Long,
                &mut face,
            )
        };
        if err != 0 || face.is_null() {
            bail!("FT_New_Memory_Face failed with error {err}");
        }
        // The Arc / Vec in `data` keeps `ptr` valid for the lifetime of the face.
        let loaded = LoadedFace {
            data,
            face_index,
            face,
            upem: unsafe { (*face).units_per_EM as f32 },
            scalable: unsafe {
                ((*face).face_flags & (ft::FT_FACE_FLAG_SCALABLE as ft::FT_Long)) != 0
            },
        };
        let px_int = self.px.round().max(1.0) as u32;
        let err = unsafe {
            if loaded.scalable {
                ft::FT_Set_Pixel_Sizes(loaded.face, 0, px_int)
            } else {
                // Bitmap-only fonts (e.g. Noto Color Emoji): select the first
                // available strike; it will be scaled by the renderer if needed.
                ft::FT_Select_Size(loaded.face, 0)
            }
        };
        if err != 0 {
            log::warn!("could not set pixel size on face (error {err}); trying default strike");
        }
        let idx = self.faces.len() as u32;
        self.faces.push(loaded);
        self.loaded_by_id.insert(id, idx);
        Ok(idx)
    }

    fn compute_metrics(&mut self, cfg: &FontConfig, face_idx: u32) -> Result<()> {
        let face = self.faces[face_idx as usize].face;
        let (ascender, descender, upem) = unsafe {
            let rec = &*face;
            let metrics = (*rec.size).metrics;
            (
                metrics.ascender as f32 / 64.0,
                metrics.descender as f32 / 64.0,
                rec.units_per_EM as f32,
            )
        };
        // Measure the advance of 'M' in font units (unhinted, unscaled).
        let m_index = self.glyph_index_face(face_idx, 'M');
        let adv_units = unsafe {
            let slot = (*face).glyph;
            let flags = ft::FT_LOAD_NO_SCALE | ft::FT_LOAD_NO_HINTING;
            let e = ft::FT_Load_Glyph(face, m_index as ft::FT_UInt, flags);
            if e == 0 {
                (*slot).advance.x as f32
            } else {
                upem * 0.6
            }
        };
        let px = self.px;
        let adv_px = if upem > 0.0 {
            adv_units * px / upem
        } else {
            px * 0.6
        };
        self.cell_w = adv_px.round().clamp(1.0, px * 2.0);
        self.cell_h = (px * cfg.line_height).round().max(px + 2.0);
        self.ascent = ascender.max(px * 0.7);
        self.descent = (-descender).max(px * 0.15);
        let content = self.ascent + self.descent;
        let extra = self.cell_h - content;
        self.baseline = if extra >= 0.0 {
            (extra * 0.5 + self.ascent).round()
        } else {
            (self.cell_h - self.descent).round()
        };
        self.underline_offset = (px * 0.13).round().clamp(1.0, self.cell_h * 0.3);
        self.underline_thickness = (px * 0.07).round().clamp(1.0, 3.0);
        self.strike_offset = (px * 0.30).round();
        log::info!(
            "metrics: cell {:.1}x{:.1}, baseline {:.1}, ascent {:.1}, descent {:.1}",
            self.cell_w,
            self.cell_h,
            self.baseline,
            self.ascent,
            self.descent
        );
        Ok(())
    }

    #[inline]
    pub fn style_bits(bold: bool, italic: bool) -> u8 {
        (bold as u8) | ((italic as u8) << 1)
    }

    #[inline]
    fn glyph_index_face(&self, face_idx: u32, ch: char) -> u32 {
        let face = self.faces[face_idx as usize].face;
        unsafe { ft::FT_Get_Char_Index(face, ch as u32 as ft::FT_ULong) as u32 }
    }

    /// Choose the font face for a character, honoring primary font, fallback
    /// chain and an exhaustive system scan as a last resort.
    pub fn select_font(&mut self, ch: char, bold: bool, italic: bool) -> FontSelection {
        let bits = Self::style_bits(bold, italic);
        if let Some(&sel) = self.char_cache.get(&(ch, bits)) {
            return sel;
        }
        let sf = self.select_style_face(ch, bits);
        let sel = FontSelection {
            face: sf.face,
            synth_bold: sf.synth_bold,
            synth_italic: sf.synth_italic,
        };
        self.char_cache.insert((ch, bits), sel);
        sel
    }

    fn select_style_face(&mut self, ch: char, bits: u8) -> StyleFace {
        let bold = bits & 1 != 0;
        let italic = bits & 2 != 0;
        let primary = self.primary_styles[bits as usize];
        if self.glyph_index_face(primary.face, ch) != 0 {
            return primary;
        }
        // Configured fallback families, in order.
        let families = self.fallback_families.clone();
        let target_weight = if bold { 700 } else { self.base_weight };
        for family in families {
            let key = (family.clone(), bits);
            let cached = match self.fallback_style_cache.get(&key).copied() {
                Some(v) => v,
                None => {
                    let v = self.pick_style_in_family(&family, target_weight, italic, bold);
                    self.fallback_style_cache.insert(key, v);
                    v
                }
            };
            if let Some(sf) = cached {
                if self.glyph_index_face(sf.face, ch) != 0 {
                    return sf;
                }
            }
        }
        // Last resort: scan every installed face (cached per character/style).
        let mut ids: Vec<fontdb::ID> = self
            .db
            .faces()
            .filter(|f| f.monospaced)
            .map(|f| f.id)
            .collect();
        ids.extend(self.db.faces().filter(|f| !f.monospaced).map(|f| f.id));
        for id in ids {
            if let Ok(face_idx) = self.load_face_id(id) {
                if self.glyph_index_face(face_idx, ch) != 0 {
                    return StyleFace {
                        face: face_idx,
                        synth_bold: bold,
                        synth_italic: italic,
                    };
                }
            }
        }
        primary
    }

    /// Shape a run of text belonging to a single face so it spans exactly
    /// `cell_count` terminal cells. Handles GSUB/GPOS (ligatures, kerning).
    pub fn shape_run(
        &mut self,
        face_idx: u32,
        text: &str,
        cell_count: usize,
    ) -> Arc<[ShapedGlyph]> {
        if text.is_empty() || cell_count == 0 {
            return Arc::from([]);
        }
        let cc = cell_count.min(u32::MAX as usize) as u32;
        let cacheable = text.len() <= 128;
        if cacheable {
            if let Some(map) = self.shape_cache.get(&(face_idx, cc)) {
                if let Some(hit) = map.get(text) {
                    return hit.clone();
                }
            }
        }
        let loaded = match self.faces.get(face_idx as usize) {
            Some(f) => f,
            None => return Arc::from([]),
        };
        let rb_face = match rustybuzz::Face::from_slice(loaded.data.bytes(), loaded.face_index) {
            Some(f) => f,
            None => return Arc::from([]),
        };
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(Direction::LeftToRight);
        buffer.guess_segment_properties();
        let features: Vec<Feature> = self
            .features
            .iter()
            .map(|f| Feature::new(rustybuzz::ttf_parser::Tag::from_bytes(&f.tag), f.value, ..))
            .collect();
        let shaped = rustybuzz::shape(&rb_face, &features, buffer);
        let infos = shaped.glyph_infos();
        let positions = shaped.glyph_positions();
        if infos.is_empty() {
            return Arc::from([]);
        }
        let total_adv: i64 = positions.iter().map(|p| p.x_advance as i64).sum();
        let font_scale = self.px / loaded.upem.max(1.0);
        if total_adv <= 0 {
            return Arc::from([]);
        }
        let x_scale = (cell_count as f32 * self.cell_w) / (total_adv as f32 * font_scale);
        let mut pen_x = 0.0f32;
        let mut out = Vec::with_capacity(infos.len());
        for (info, pos) in infos.iter().zip(positions.iter()) {
            out.push(ShapedGlyph {
                glyph_id: info.glyph_id,
                x: (pen_x + pos.x_offset as f32) * font_scale * x_scale,
                y: -(pos.y_offset as f32) * font_scale,
            });
            pen_x += pos.x_advance as f32;
        }
        let out: Arc<[ShapedGlyph]> = out.into();
        if cacheable {
            let map = self.shape_cache.entry((face_idx, cc)).or_default();
            if map.len() >= 1024 {
                map.clear();
            }
            map.insert(text.into(), out.clone());
        }
        out
    }

    fn load_flags(&self) -> ft::FT_Int32 {
        let target = match self.hinting {
            Hinting::None => ft::FT_LOAD_DEFAULT,
            Hinting::Slight => ft::FT_LOAD_TARGET_LIGHT,
            Hinting::Normal => ft::FT_LOAD_TARGET_NORMAL,
        };
        let mut flags = target | ft::FT_LOAD_COLOR;
        if self.hinting == Hinting::None {
            flags |= ft::FT_LOAD_NO_HINTING;
        }
        flags
    }

    /// Rasterize a glyph via FreeType. The returned bitmap uses straight RGBA.
    pub fn rasterize(
        &mut self,
        face_idx: u32,
        glyph_id: u32,
        synth_bold: bool,
        synth_italic: bool,
    ) -> RasterGlyph {
        let loaded = match self.faces.get(face_idx as usize) {
            Some(f) => f,
            None => return RasterGlyph::empty(),
        };
        let face = loaded.face;
        unsafe {
            // Synthetic oblique via a shear matrix (reset when not needed).
            if synth_italic {
                let mut matrix = ft::FT_Matrix {
                    xx: 0x10000,
                    xy: (0.22 * 65536.0) as ft::FT_Fixed,
                    yx: 0,
                    yy: 0x10000,
                };
                ft::FT_Set_Transform(face, &mut matrix, std::ptr::null_mut());
            } else {
                ft::FT_Set_Transform(face, std::ptr::null_mut(), std::ptr::null_mut());
            }
            let err = ft::FT_Load_Glyph(face, glyph_id as ft::FT_UInt, self.load_flags());
            if err != 0 {
                return RasterGlyph::empty();
            }
            let slot = (*face).glyph;
            if synth_bold {
                // Embolden the outline (strength is in 26.6 pixels).
                let strength = (self.px * 0.045 * 64.0) as ft::FT_Pos;
                let e = ft::FT_Outline_Embolden(&mut (*slot).outline, strength);
                if e != 0 {
                    log::debug!("FT_Outline_Embolden failed: {e}");
                }
            }
            let err = ft::FT_Render_Glyph(slot, ft::FT_RENDER_MODE_NORMAL);
            if err != 0 {
                return RasterGlyph::empty();
            }
            let bitmap = &(*slot).bitmap;
            let width = bitmap.width.max(0) as u32;
            let height = bitmap.rows.max(0) as u32;
            if width == 0 || height == 0 || bitmap.buffer.is_null() {
                return RasterGlyph {
                    width: 0,
                    height: 0,
                    left: (*slot).bitmap_left,
                    top: (*slot).bitmap_top,
                    pixels: Vec::new(),
                    is_color: false,
                };
            }
            let pitch = bitmap.pitch as isize;
            let mode = bitmap.pixel_mode as u32;
            let mut pixels = vec![0u8; (width * height * 4) as usize];
            let mut is_color = false;
            match mode {
                m if m == ft::FT_PIXEL_MODE_BGRA as u32 => {
                    is_color = true;
                    for y in 0..height as isize {
                        let row = bitmap.buffer.offset(y * pitch);
                        for x in 0..width as usize {
                            let src = row.add(x * 4);
                            let b = *src as u32;
                            let g = *src.add(1) as u32;
                            let r = *src.add(2) as u32;
                            let a = *src.add(3) as u32;
                            let dst = &mut pixels[(y as usize * width as usize + x) * 4..][..4];
                            if a == 0 {
                                dst[0] = 0;
                                dst[1] = 0;
                                dst[2] = 0;
                                dst[3] = 0;
                            } else {
                                // FreeType color bitmaps are premultiplied
                                // BGRA; store straight RGBA in the atlas.
                                dst[0] = ((r * 255 + a / 2) / a).min(255) as u8;
                                dst[1] = ((g * 255 + a / 2) / a).min(255) as u8;
                                dst[2] = ((b * 255 + a / 2) / a).min(255) as u8;
                                dst[3] = a as u8;
                            }
                        }
                    }
                }
                m if m == ft::FT_PIXEL_MODE_MONO as u32 => {
                    for y in 0..height as isize {
                        let row = bitmap.buffer.offset(y * pitch);
                        for x in 0..width as usize {
                            let byte = *row.add(x / 8);
                            let bit = (byte >> (7 - (x % 8))) & 1;
                            let dst = &mut pixels[(y as usize * width as usize + x) * 4..][..4];
                            dst[0] = 255;
                            dst[1] = 255;
                            dst[2] = 255;
                            dst[3] = if bit != 0 { 255 } else { 0 };
                        }
                    }
                }
                _ => {
                    // 8-bit grayscale (FT_PIXEL_MODE_GRAY); pitch may be negative.
                    for y in 0..height as isize {
                        let row = bitmap.buffer.offset(y * pitch);
                        for x in 0..width as usize {
                            let cov = *row.add(x);
                            let dst = &mut pixels[(y as usize * width as usize + x) * 4..][..4];
                            dst[0] = 255;
                            dst[1] = 255;
                            dst[2] = 255;
                            dst[3] = cov;
                        }
                    }
                }
            }
            if is_color {
                // Color bitmap fonts like Noto Color Emoji contain a single
                // fixed strike (136x128px for the 109px strike). Terminal cells
                // are much smaller, so resample down to two cells wide.
                let target_w = (2.0 * self.cell_w).round().max(1.0) as u32;
                let target_h = ((target_w as f32) * height as f32 / width as f32)
                    .round()
                    .max(1.0) as u32;
                if width > (target_w as f32 * 1.15) as u32 || width * 4 < target_w * 3 {
                    let scaled = resample_rgba(&pixels, width, height, target_w, target_h);
                    let top = ((*slot).bitmap_top as f32 * target_h as f32 / height as f32).round()
                        as i32;
                    let left = ((2.0 * self.cell_w - target_w as f32) * 0.5).round() as i32;
                    return RasterGlyph {
                        width: target_w,
                        height: target_h,
                        left,
                        top,
                        pixels: scaled,
                        is_color: true,
                    };
                }
            }
            RasterGlyph {
                width,
                height,
                left: (*slot).bitmap_left,
                top: (*slot).bitmap_top,
                pixels,
                is_color,
            }
        }
    }

    pub fn families_hint(&self) -> String {
        format!(
            "{} (primary), fallbacks: {}",
            self.primary_family,
            self.fallback_families.join(", ")
        )
    }
}

/// Downsample straight-alpha RGBA with an area (box) filter in premultiplied
/// space, avoiding dark fringes around transparent edges.
fn resample_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let sx_scale = sw as f32 / dw as f32;
    let sy_scale = sh as f32 / dh as f32;
    for dy in 0..dh {
        let fy0 = dy as f32 * sy_scale;
        let fy1 = (dy + 1) as f32 * sy_scale;
        let sy0 = fy0.floor() as u32;
        let sy1 = (fy1.ceil() as u32).min(sh);
        for dx in 0..dw {
            let fx0 = dx as f32 * sx_scale;
            let fx1 = (dx + 1) as f32 * sx_scale;
            let sx0 = fx0.floor() as u32;
            let sx1 = (fx1.ceil() as u32).min(sw);
            let mut acc = [0f32; 4];
            let mut wsum = 0.0f32;
            for sy in sy0..sy1 {
                let wy = ((sy as f32 + 1.0).min(fy1) - (sy as f32).max(fy0)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                for sx in sx0..sx1 {
                    let wx = ((sx as f32 + 1.0).min(fx1) - (sx as f32).max(fx0)).max(0.0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let p = &src[((sy * sw + sx) * 4) as usize..][..4];
                    let a = p[3] as f32 / 255.0;
                    acc[0] += w * p[0] as f32 * a;
                    acc[1] += w * p[1] as f32 * a;
                    acc[2] += w * p[2] as f32 * a;
                    acc[3] += w * a;
                    wsum += w;
                }
            }
            let dst = &mut out[((dy * dw + dx) * 4) as usize..][..4];
            if wsum > 0.0 && acc[3] > 0.0 {
                dst[0] = (acc[0] / acc[3]).round().clamp(0.0, 255.0) as u8;
                dst[1] = (acc[1] / acc[3]).round().clamp(0.0, 255.0) as u8;
                dst[2] = (acc[2] / acc[3]).round().clamp(0.0, 255.0) as u8;
                dst[3] = (acc[3] / wsum * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

impl Drop for FontEngine {
    fn drop(&mut self) {
        // Faces must be destroyed before the library.
        self.faces.clear();
        unsafe {
            if !self.lib.is_null() {
                ft::FT_Done_FreeType(self.lib);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> FontConfig {
        FontConfig::default()
    }

    fn glyph_of(eng: &FontEngine, face: u32, ch: char) -> u32 {
        let ft_face = eng.faces[face as usize].face;
        unsafe { ft::FT_Get_Char_Index(ft_face, ch as u32 as ft::FT_ULong) as u32 }
    }

    #[test]
    fn loads_default_font_and_metrics() {
        let eng = FontEngine::new(&cfg(), 1.0).expect("font engine");
        assert!(
            eng.cell_w >= 4.0 && eng.cell_w <= 30.0,
            "cell_w={}",
            eng.cell_w
        );
        assert!(eng.cell_h > eng.px);
        assert!(eng.baseline > 0.0 && eng.baseline < eng.cell_h);
        eprintln!(
            "family={} cell={}x{} baseline={} px={}",
            eng.primary_family, eng.cell_w, eng.cell_h, eng.baseline, eng.px
        );
    }

    #[test]
    fn shapes_cascadia_ligature_run() {
        let mut eng = FontEngine::new(&cfg(), 1.0).expect("font engine");
        let sel = eng.select_font('=', false, false);
        let plain_eq = glyph_of(&eng, sel.face, '=');
        // Cascadia Code implements "===" as a ligature glyph spanning three
        // cells followed by empty LIG placeholder glyphs that advance the pen.
        let lig = eng.shape_run(sel.face, "===", 3);
        assert_eq!(lig.len(), 3, "expected ligature + placeholders: {lig:?}");
        assert_ne!(lig[0].glyph_id, plain_eq, "first '=' should be substituted");
        assert!((lig[0].x - 0.0).abs() < 0.01);
        assert!((lig[1].x - eng.cell_w).abs() < 0.01);
        assert!((lig[2].x - 2.0 * eng.cell_w).abs() < 0.01);
        // Rendering the ligature glyph must produce a wide outline spanning
        // multiple cells, while the placeholder LIG glyph is empty.
        let first = eng.rasterize(sel.face, lig[0].glyph_id, false, false);
        let placeholder = eng.rasterize(sel.face, lig[1].glyph_id, false, false);
        assert!(
            first.width as f32 > eng.cell_w * 2.0,
            "ligature width {}",
            first.width
        );
        assert_eq!(placeholder.width, 0);
    }

    #[test]
    fn finds_cjk_and_emoji_fallbacks() {
        let mut eng = FontEngine::new(&cfg(), 1.0).expect("font engine");
        let cjk = eng.select_font('中', false, false);
        let primary = eng.select_font('a', false, false);
        assert_ne!(cjk.face, primary.face, "CJK should use a fallback face");
        let gid = glyph_of(&eng, cjk.face, '中');
        assert_ne!(gid, 0);
        let ras = eng.rasterize(cjk.face, gid, false, false);
        assert!(ras.width > 0 && ras.height > 0);

        let emoji = eng.select_font('😀', false, false);
        let egid = glyph_of(&eng, emoji.face, '😀');
        eprintln!("emoji face={} gid={}", emoji.face, egid);
        assert_ne!(egid, 0);
        let er = eng.rasterize(emoji.face, egid, false, false);
        eprintln!(
            "emoji raster {}x{} color={} left={} top={}",
            er.width, er.height, er.is_color, er.left, er.top
        );
        assert!(er.width > 0 && er.height > 0);
    }

    #[test]
    fn disables_ligatures_when_configured() {
        let mut c = cfg();
        c.ligatures = false;
        let mut eng = FontEngine::new(&c, 1.0).expect("font engine");
        let sel = eng.select_font('-', false, false);
        let lig = eng.shape_run(sel.face, "-->", 3);
        assert!(lig.len() >= 2, "ligatures should be disabled: {lig:?}");
    }

    #[test]
    fn shapes_zwj_emoji_sequence() {
        let mut eng = FontEngine::new(&cfg(), 1.0).expect("font engine");
        let primary = eng.select_font('a', false, false);
        let emoji = eng.select_font('👨', false, false);
        if emoji.face == primary.face {
            // No emoji font installed; nothing to verify.
            return;
        }
        let family = "👨\u{200d}👩\u{200d}👧\u{200d}👦";
        let shaped = eng.shape_run(emoji.face, family, 2);
        assert_eq!(
            shaped.len(),
            1,
            "ZWJ family should shape to one glyph: {shaped:?}"
        );
        let raster = eng.rasterize(emoji.face, shaped[0].glyph_id, false, false);
        assert!(raster.is_color, "emoji should rasterize as a color bitmap");
        assert!(raster.width > 0 && raster.height > 0);
        // Bitmap color fonts are downsampled to two cells wide.
        assert!(raster.width as f32 <= eng.cell_w * 2.0 + 1.0);
    }
    #[test]
    fn shape_cache_reuses_single_char_runs() {
        let mut eng = FontEngine::new(&cfg(), 1.0).expect("font engine");
        let sel = eng.select_font('a', false, false);
        let first = eng.shape_run(sel.face, "a", 1);
        let second = eng.shape_run(sel.face, "a", 1);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].glyph_id, second[0].glyph_id);
        // Cache hit returns the same allocation instead of re-running HarfBuzz.
        assert!(Arc::ptr_eq(&first, &second));
        // Different text / cell counts do not collide in the cache.
        let lig = eng.shape_run(sel.face, "===", 3);
        assert_eq!(lig.len(), 3);
        let other = eng.shape_run(sel.face, "b", 1);
        assert_eq!(other.len(), 1);
    }

    #[test]
    fn auto_prefers_nerd_font_sibling_for_icons() {
        if !FontEngine::new(&cfg(), 1.0)
            .map(|e| !e.family_faces("Cascadia Code NF").is_empty())
            .unwrap_or(false)
        {
            return; // Cascadia Code NF is not installed on this machine.
        }
        let mut c = cfg();
        c.family = "Cascadia Code".into();
        let mut eng = FontEngine::new(&c, 1.0).expect("font engine");
        assert_eq!(
            eng.fallback_families.first().map(String::as_str),
            Some("Cascadia Code NF"),
            "plain Cascadia Code should automatically fall back to its NF sibling"
        );
        let plain = eng.select_font('a', false, false);
        let icon = eng.select_font('\u{f07b}', false, false); // nf-fa-folder
        assert_ne!(icon.face, plain.face);
        assert_ne!(glyph_of(&eng, icon.face, '\u{f07b}'), 0);
    }
}
