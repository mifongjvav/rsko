//! Colors, packed cell color encoding, and the built-in One Half Dark theme.
//!
//! SPDX-License-Identifier: MPL-2.0

use anyhow::{anyhow, bail, Context, Result};

use crate::config::ColorsConfig;

// Packed color representation used by grid cells (4 bytes):
//   0xFF______  true color, low 24 bits are 0xRRGGBB
//   0xFE______  indexed palette color, low 8 bits are the palette index
//   0xFD000000  default foreground
//   0xFC000000  default background
pub const COLOR_RGB_TAG: u32 = 0xFF00_0000;
pub const COLOR_IDX_TAG: u32 = 0xFE00_0000;
pub const COLOR_DEFAULT_FG: u32 = 0xFD00_0000;
pub const COLOR_DEFAULT_BG: u32 = 0xFC00_0000;

#[inline]
pub const fn pack_rgb(rgb: u32) -> u32 {
    COLOR_RGB_TAG | (rgb & 0x00FF_FFFF)
}

#[inline]
pub const fn pack_indexed(idx: u8) -> u32 {
    COLOR_IDX_TAG | idx as u32
}

/// One Half Dark (Son A. Pham, https://github.com/sonph/onehalf), MIT licensed.
///
/// Note: the upstream palette sets ANSI black (color 0) to the same value as
/// the background (`#282c34`), which makes explicit black cells / 16-color
/// palette chips indistinguishable from the background. We keep the One Half
/// background but use the theme's darker neutral (`#1e222a`) for ANSI 0 so
/// black is actually visible.
pub const ONE_HALF_DARK_PALETTE: [u32; 16] = [
    0x1e222a, // black (slightly darker than the #282c34 background)
    0xe06c75, // red
    0x98c379, // green
    0xe5c07b, // yellow
    0x61afef, // blue
    0xc678dd, // magenta
    0x56b6c2, // cyan
    0xdcdfe4, // white
    0x5d677a, // bright black
    0xe06c75, // bright red
    0x98c379, // bright green
    0xe5c07b, // bright yellow
    0x61afef, // bright blue
    0xc678dd, // bright magenta
    0x56b6c2, // bright cyan
    0xdcdfe4, // bright white
];

#[derive(Debug, Clone)]
pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub selection_bg: u32,
    pub selection_fg: u32,
    pub match_bg: u32,
    pub match_fg: u32,
    pub current_match_bg: u32,
    pub current_match_fg: u32,
    pub overlay_surface: u32,
    pub overlay_border: u32,
    pub muted: u32,
    pub accent: u32,
    pub palette: [u32; 256],
}

impl Default for Theme {
    fn default() -> Self {
        Self::one_half_dark()
    }
}

impl Theme {
    pub fn one_half_dark() -> Self {
        let mut palette = [0u32; 256];
        palette[..16].copy_from_slice(&ONE_HALF_DARK_PALETTE);
        let levels = [0u8, 95, 135, 175, 215, 255];
        for r in 0..6 {
            for g in 0..6 {
                for b in 0..6 {
                    let idx = 16 + 36 * r + 6 * g + b;
                    palette[idx] =
                        ((levels[r] as u32) << 16) | ((levels[g] as u32) << 8) | levels[b] as u32;
                }
            }
        }
        for i in 0..24 {
            let v = 8 + 10 * i as u32;
            palette[232 + i] = (v << 16) | (v << 8) | v;
        }
        Self {
            background: 0x282c34,
            foreground: 0xdcdfe4,
            cursor: 0xdcdfe4,
            cursor_text: 0x282c34,
            selection_bg: 0x3e4452,
            selection_fg: 0xdcdfe4,
            match_bg: 0xe5c07b,
            match_fg: 0x282c34,
            current_match_bg: 0x61afef,
            current_match_fg: 0x282c34,
            overlay_surface: 0x323842,
            overlay_border: 0x474e5d,
            muted: 0x5d677a,
            accent: 0x61afef,
            palette,
        }
    }

    pub fn from_config(cfg: &ColorsConfig) -> Result<Self> {
        let mut t = Self::one_half_dark();
        fn hex(opt: &Option<String>, default: u32, name: &str) -> Result<u32> {
            match opt {
                Some(s) => parse_hex(s).with_context(|| format!("colors.{name}")),
                None => Ok(default),
            }
        }
        t.background = hex(&cfg.background, t.background, "background")?;
        t.foreground = hex(&cfg.foreground, t.foreground, "foreground")?;
        t.cursor = hex(&cfg.cursor, t.cursor, "cursor")?;
        t.cursor_text = hex(&cfg.cursor_text, t.cursor_text, "cursor_text")?;
        t.selection_bg = hex(
            &cfg.selection_background,
            t.selection_bg,
            "selection_background",
        )?;
        t.selection_fg = hex(
            &cfg.selection_foreground,
            t.selection_fg,
            "selection_foreground",
        )?;
        t.match_bg = hex(&cfg.match_background, t.match_bg, "match_background")?;
        t.match_fg = hex(&cfg.match_foreground, t.match_fg, "match_foreground")?;
        t.current_match_bg = hex(
            &cfg.current_match_background,
            t.current_match_bg,
            "current_match_background",
        )?;
        t.current_match_fg = hex(
            &cfg.current_match_foreground,
            t.current_match_fg,
            "current_match_foreground",
        )?;
        t.overlay_surface = hex(&cfg.overlay_surface, t.overlay_surface, "overlay_surface")?;
        t.overlay_border = hex(&cfg.overlay_border, t.overlay_border, "overlay_border")?;
        t.muted = hex(&cfg.muted, t.muted, "muted")?;
        t.accent = hex(&cfg.accent, t.accent, "accent")?;
        if let Some(pal) = &cfg.palette {
            if pal.len() != 16 {
                bail!("colors.palette must contain exactly 16 colors");
            }
            for (i, s) in pal.iter().enumerate() {
                t.palette[i] = parse_hex(s).with_context(|| format!("colors.palette[{i}]"))?;
            }
        }
        Ok(t)
    }

    /// Resolve a packed foreground color. `bold` and `brighten` drive optional
    /// bold-brightening of ANSI colors 0-7. `default` is used for default cells
    /// (so DECSCNM / reverse video can swap defaults).
    #[inline]
    pub fn resolve_fg(&self, c: u32, bold: bool, brighten: bool) -> u32 {
        match c & 0xFF00_0000 {
            COLOR_RGB_TAG => c & 0x00FF_FFFF,
            COLOR_IDX_TAG => {
                let mut idx = (c & 0xFF) as usize;
                if brighten && bold && idx < 8 {
                    idx += 8;
                }
                self.palette[idx]
            }
            COLOR_DEFAULT_BG => self.background,
            _ => self.foreground,
        }
    }

    #[inline]
    pub fn resolve_bg(&self, c: u32) -> u32 {
        match c & 0xFF00_0000 {
            COLOR_RGB_TAG => c & 0x00FF_FFFF,
            COLOR_IDX_TAG => self.palette[(c & 0xFF) as usize],
            COLOR_DEFAULT_FG => self.foreground,
            _ => self.background,
        }
    }
}

/// Parse `#rgb`, `#rrggbb` or `#rrggbbaa` (alpha ignored) into 0xRRGGBB.
pub fn parse_hex(s: &str) -> Result<u32> {
    let s = s.trim();
    let h = s.strip_prefix('#').unwrap_or(s);
    let digits: Vec<u8> = h
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(|| anyhow!("invalid hex color: {s:?}"))?;
    match digits.len() {
        3 => Ok(((digits[0] as u32 * 17) << 16)
            | ((digits[1] as u32 * 17) << 8)
            | digits[2] as u32 * 17),
        6 | 8 => Ok(((digits[0] as u32) << 20 | (digits[1] as u32) << 16)
            | ((digits[2] as u32) << 12 | (digits[3] as u32) << 8)
            | ((digits[4] as u32) << 4 | digits[5] as u32)),
        _ => bail!("invalid hex color (need #rgb or #rrggbb): {s:?}"),
    }
}

/// Parse an X11 / OSC color specification (`#rrggbb`, `rgb:rr/gg/bb`, ...).
pub fn parse_osc_color(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.starts_with('#') {
        return parse_hex(s).ok();
    }
    let lower = s.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("rgb:")
        .or_else(|| lower.strip_prefix("rgba:"))?;
    let mut parts = rest.split('/');
    let r = parse_x11_component(parts.next()?)?;
    let g = parse_x11_component(parts.next()?)?;
    let b = parse_x11_component(parts.next()?)?;
    Some((r << 16) | (g << 8) | b)
}

fn parse_x11_component(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    let max = (1u32 << (4 * s.len())) - 1;
    Some((v * 255 + max / 2) / max)
}

#[inline]
pub fn srgb_channel_to_linear(c: u8) -> f32 {
    let f = c as f32 / 255.0;
    if f <= 0.04045 {
        f / 12.92
    } else {
        ((f + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert 0xRRGGBB to linear RGB.
#[inline]
pub fn linear_rgb(rgb: u32) -> [f32; 3] {
    [
        srgb_channel_to_linear(((rgb >> 16) & 0xFF) as u8),
        srgb_channel_to_linear(((rgb >> 8) & 0xFF) as u8),
        srgb_channel_to_linear((rgb & 0xFF) as u8),
    ]
}

/// Format 0xRRGGBB as `rgb:rrrr/gggg/bbbb` for OSC color replies.
pub fn format_osc_rgb(rgb: u32) -> String {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}")
}

/// Mix two sRGB colors in linear light.
pub fn mix_linear(a: u32, b: u32, t: f32) -> u32 {
    let (la, lb) = (linear_rgb(a), linear_rgb(b));
    let mut out = 0u32;
    for (i, shift) in [(0usize, 16u32), (1, 8), (2, 0)] {
        let v = la[i] * (1.0 - t) + lb[i] * t;
        let s = if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        out |= ((s.clamp(0.0, 1.0) * 255.0).round() as u32) << shift;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex("#282c34").unwrap(), 0x282c34);
        assert_eq!(parse_hex("#fff").unwrap(), 0xffffff);
        assert!(parse_hex("#12345").is_err());
    }

    #[test]
    fn osc_color_parsing() {
        assert_eq!(parse_osc_color("rgb:dcdc/dfdf/e4e4"), Some(0xdcdfe4));
        assert_eq!(parse_osc_color("rgb:ff/00/80"), Some(0xff0080));
        assert_eq!(parse_osc_color("#61afef"), Some(0x61afef));
    }

    #[test]
    fn theme_resolves_palette_and_brightening() {
        let t = Theme::one_half_dark();
        assert_eq!(t.resolve_fg(pack_indexed(1), false, true), 0xe06c75);
        let mut custom = t.clone();
        custom.palette[1] = 0x112233;
        assert_eq!(custom.resolve_fg(pack_indexed(1), false, true), 0x112233);
        assert_eq!(t.resolve_fg(COLOR_DEFAULT_FG, false, false), 0xdcdfe4);
        assert_eq!(t.resolve_bg(COLOR_DEFAULT_BG), 0x282c34);
        // ANSI black must differ from the background so 16-color palettes show it.
        assert_ne!(t.palette[0], t.background);
        assert_eq!(t.resolve_fg(pack_indexed(0), false, false), 0x1e222a);
    }
}
