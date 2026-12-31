//! Configuration loading and defaults for rsko.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::keybindings::KeybindingsConfig;

pub const DEFAULT_CONFIG: &str = include_str!("../rsko.toml");

/// Text written to a newly created default config file. On Windows, override
/// the Linux-oriented font defaults with the native Consolas / YaHei stack.
pub fn default_config_text() -> std::borrow::Cow<'static, str> {
    #[cfg(windows)]
    {
        std::borrow::Cow::Owned(
            DEFAULT_CONFIG
                .replace(
                    "# 主字体（需要等宽且带连字；推荐 Nerd Font 变体，如 \"Cascadia Code NF\"、\n# \"JetBrainsMono Nerd Font Mono\"，这样提示符里的图标与正文风格一致）\nfamily = \"Cascadia Code NF\"\n# 主字体缺字时的回退字体链（中文、Emoji、符号等）\nfallback = [\"Noto Sans Mono CJK SC\", \"Noto Color Emoji\", \"DejaVu Sans Mono\"]",
                    "# 主字体（Windows 默认 Consolas；可改为已安装的 Nerd Font，如 \"Cascadia Code NF\"）\nfamily = \"Consolas\"\n# 主字体缺字时的回退字体链（中文优先 Microsoft YaHei，Emoji 用 Segoe UI Emoji）\nfallback = [\"Microsoft YaHei UI\", \"Microsoft YaHei\", \"Segoe UI Emoji\"]",
                )
                .replace(
                    "# 0.1 - 1.0；小于 1.0 需要合成器/系统支持透明窗口（Windows 默认 0.5）\n# 背景模糊：Linux 由合成器窗口规则控制（niri 示例见 README）；\n# Windows 使用 backdrop：none | mica | mica_alt | acrylic（默认 mica；Windows 10 自动回退亚克力模糊）\nopacity = 1.0\n# backdrop = \"mica\"",
                    "# 0.1 - 1.0；Windows 默认 0.5，与 DWM 背景材质叠加（50% 面板 + 半透明背景）\n# 背景模糊：Linux 由合成器窗口规则控制（niri 示例见 README）；\n# Windows 使用 backdrop：none | mica | mica_alt | acrylic（默认 mica；Windows 10 自动回退亚克力模糊）\nopacity = 0.5\nbackdrop = \"mica\"",
                ),
        )
    }
    #[cfg(not(windows))]
    {
        std::borrow::Cow::Borrowed(DEFAULT_CONFIG)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub font: FontConfig,
    pub window: WindowConfig,
    pub colors: ColorsConfig,
    pub cursor: CursorConfig,
    pub scrolling: ScrollingConfig,
    pub ui: UiConfig,
    pub shell: ShellConfig,
    pub behavior: BehaviorConfig,
    pub keybindings: KeybindingsConfig,
    pub background: BackgroundConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FontConfig {
    pub family: String,
    pub fallback: Vec<String>,
    pub size: f32,
    pub line_height: f32,
    pub weight: u16,
    pub ligatures: bool,
    pub features: Vec<String>,
    /// `none`, `slight` or `normal`.
    pub hinting: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowBackdrop {
    None,
    Mica,
    MicaAlt,
    Acrylic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    pub title: String,
    pub cols: usize,
    pub rows: usize,
    pub padding_x: f32,
    pub padding_y: f32,
    pub opacity: f32,
    pub background_gradient: Vec<String>,
    /// DWM system backdrop material (Windows 11 22H2+; ignored elsewhere).
    pub backdrop: WindowBackdrop,
    /// Show native window titlebar/decorations. `false` creates a borderless
    /// window (on Windows 10 with a backdrop, decorations are replaced by a
    /// lightweight client-side titlebar so Acrylic cannot leak outside).
    pub decorations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundKind {
    #[default]
    None,
    Image,
    Glsl,
    Video,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundFit {
    #[default]
    Cover,
    Contain,
    Stretch,
    Center,
    Tile,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSpec {
    pub kind: BackgroundKind,
    /// Image/video path (or GLSL source path); relative to the config file
    /// directory, `~/` expands to the home directory.
    pub path: String,
    /// Inline GLSL source, used when `kind = "glsl"` and `path` is empty.
    pub source: String,
    pub fit: BackgroundFit,
    /// Alignment/anchor in [0, 1] (0.5 = centered); also controls crop bias.
    pub position_x: f32,
    pub position_y: f32,
    /// Extra offset in logical pixels.
    pub offset_x: f32,
    pub offset_y: f32,
    /// Extra zoom multiplier (1.0 = fit as configured).
    pub scale: f32,
    /// Background opacity in [0, 1].
    pub opacity: f32,
    /// Darken the background by this amount in [0, 1].
    pub dim: f32,
    /// Blur radius in logical pixels (0 disables).
    pub blur: f32,
    /// On entry, the background starts at this zoom (> 1.0) and shrinks to 1.0
    /// while terminal text grows from 1 / entry_zoom to 1.0.
    pub entry_zoom: f32,
    /// Entry animation duration in milliseconds (0 disables).
    pub entry_ms: u64,
    /// Loop video backgrounds.
    #[serde(rename = "loop")]
    pub loop_video: bool,
}

impl Default for BackgroundSpec {
    fn default() -> Self {
        Self {
            kind: BackgroundKind::None,
            path: String::new(),
            source: String::new(),
            fit: BackgroundFit::Cover,
            position_x: 0.5,
            position_y: 0.5,
            offset_x: 0.0,
            offset_y: 0.0,
            scale: 1.0,
            opacity: 1.0,
            dim: 0.0,
            blur: 0.0,
            entry_zoom: 1.15,
            entry_ms: 600,
            loop_video: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundTabConfig {
    #[serde(flatten)]
    pub spec: BackgroundSpec,
    /// 1-based tab position; defaults to the entry's position in `tabs`.
    pub tab: Option<usize>,
}

impl Default for BackgroundTabConfig {
    fn default() -> Self {
        Self {
            spec: BackgroundSpec::default(),
            tab: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundConfig {
    #[serde(flatten)]
    pub base: BackgroundSpec,
    /// Per-tab overrides (`[[background.tabs]]`), keyed by 1-based tab position.
    pub tabs: Vec<BackgroundTabConfig>,
}

impl BackgroundConfig {
    /// Effective background spec for a 1-based tab position.
    pub fn spec_for_tab(&self, tab_pos: usize) -> BackgroundSpec {
        for (i, entry) in self.tabs.iter().enumerate() {
            if entry.tab.unwrap_or(i + 1).max(1) == tab_pos {
                return entry.spec.clone();
            }
        }
        self.base.clone()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ColorsConfig {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub cursor: Option<String>,
    pub cursor_text: Option<String>,
    pub selection_background: Option<String>,
    pub selection_foreground: Option<String>,
    pub match_background: Option<String>,
    pub match_foreground: Option<String>,
    pub current_match_background: Option<String>,
    pub current_match_foreground: Option<String>,
    pub overlay_surface: Option<String>,
    pub overlay_border: Option<String>,
    pub muted: Option<String>,
    pub accent: Option<String>,
    pub palette: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShapeConfig {
    Block,
    Bar,
    Underline,
}

/// Cursor blink animation style (compatible with VS Code naming).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorBlinkStyle {
    /// Smooth breathing fade + vertical expand/contract around the centre
    /// (VS Code's `expand`), the default.
    Expand,
    /// Smooth opacity fade only (VS Code's `smooth`).
    Smooth,
    /// Classic hard on/off blink.
    Blink,
}

/// Neovide-compatible particle VFX modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorVfxMode {
    /// Rings curling around the travel path (Neovide "railgun").
    Railgun,
    /// Rings spraying out of the travel path (Neovide "torpedo").
    Torpedo,
    /// Tiny drifting squares (Neovide "pixiedust").
    Pixiedust,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CursorConfig {
    pub style: CursorShapeConfig,
    pub blink: bool,
    /// Blink animation style: `expand` (default), `smooth` or `blink`.
    pub blink_style: CursorBlinkStyle,
    pub blink_interval_ms: u64,
    pub smooth: bool,
    /// Neovide-style long animation length (ms).
    pub duration_ms: u64,
    /// Faster animation for short horizontal hops (<= 2 cells), in ms.
    pub short_duration_ms: u64,
    /// Enable Neovide-style trailing corners (leading corners arrive first).
    pub trail: bool,
    /// 0.0 = all corners move together, 1.0 = leading corners arrive instantly
    /// while trailing corners take the full `duration_ms`.
    pub trail_size: f32,
    /// Optional fading afterimage snapshots; 0 disables them.
    pub trail_length: usize,
    pub glow: bool,
    pub glow_intensity: f32,
    /// Neovide-style cursor VFX; empty disables them.
    pub vfx: Vec<CursorVfxMode>,
    pub vfx_opacity: f32,
    pub vfx_particle_lifetime: f32,
    pub vfx_particle_density: f32,
    pub vfx_particle_speed: f32,
    pub vfx_particle_phase: f32,
    pub vfx_particle_curl: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScrollingConfig {
    pub smooth: bool,
    pub duration_ms: u64,
    pub wheel_lines: f32,
}

/// Target frame rate for fixed-cadence frame pacing: either a fixed integer
/// FPS or follow the current display's refresh rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameRate {
    Fixed(u32),
    Display,
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::Fixed(60)
    }
}

impl Serialize for FrameRate {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match *self {
            Self::Fixed(fps) => serializer.serialize_u32(fps),
            Self::Display => serializer.serialize_str("display"),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum FrameRateRepr {
    Fixed(u32),
    Mode(String),
}

impl<'de> Deserialize<'de> for FrameRate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match FrameRateRepr::deserialize(deserializer)? {
            FrameRateRepr::Fixed(fps) => Ok(Self::Fixed(fps)),
            FrameRateRepr::Mode(mode) => {
                if mode.eq_ignore_ascii_case("display") {
                    Ok(Self::Display)
                } else {
                    Err(serde::de::Error::custom(format!(
                        "ui.frame_rate must be a number (15-240) or \"display\", got {mode:?}"
                    )))
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OverviewStyle {
    /// iOS-style horizontal stack of live tab cards (default).
    Stack,
    /// Classic KDE-style 3D cube/prism.
    Cube,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    /// Visual style of the tab overview (`stack` or `cube`).
    pub overview_style: OverviewStyle,
    pub animations: bool,
    /// Elastic/spring animations: movement, scaling and switching animations
    /// overshoot and bounce back instead of easing monotonically.
    pub spring_animations: bool,
    pub fade_ms: u64,
    /// Enable fade-in for newly displayed output text in the active screen.
    /// Also requires `animations = true` and `text_fade_ms > 0`.
    pub text_fade: bool,
    /// Fade-in time for newly displayed output text in the active screen (ms).
    /// Set to 0 to disable; ignored on the alternate screen and when
    /// `animations = false`.
    pub text_fade_ms: u64,
    /// Foreground process names (matched case-insensitively against the
    /// Linux `/proc/<pgrp>/comm`) for which text fade-in is disabled. Useful
    /// for continuously redrawn programs such as cava.
    pub text_fade_exclude_apps: Vec<String>,
    /// Animate ANSI blinking text (SGR 5/6) with a smooth fade in/out instead
    /// of a hard on/off toggle.
    pub text_blink_fade: bool,
    /// Invert horizontal mouse drag in the overview (cube rotation / stack scroll).
    pub cube_invert_x: bool,
    /// Invert vertical mouse drag (pitch tilt) in the cube overview style.
    pub cube_invert_y: bool,
    /// Text shadow behind terminal glyphs (dark normally; glyph colour for bold).
    pub text_shadow: bool,
    pub scrollbar: bool,
    pub scrollbar_fade_ms: u64,
    /// Submit active frames on a fixed cadence instead of bursting with events.
    pub frame_pacing: bool,
    /// Target frame submission rate when `frame_pacing` is on: a fixed FPS
    /// (15-240) or `FrameRate::Display` to follow the monitor refresh rate.
    pub frame_rate: FrameRate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShellConfig {
    pub program: Option<String>,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkClickMode {
    /// Open links/paths with Ctrl+click (default).
    #[default]
    Ctrl,
    /// Open links/paths with a plain click (Shift+click still selects).
    Direct,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BehaviorConfig {
    pub copy_on_select: bool,
    pub bold_brightens: bool,
    pub osc52: bool,
    pub open_urls: bool,
    pub link_click: LinkClickMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: FontConfig::default(),
            window: WindowConfig::default(),
            colors: ColorsConfig::default(),
            cursor: CursorConfig::default(),
            scrolling: ScrollingConfig::default(),
            ui: UiConfig::default(),
            shell: ShellConfig::default(),
            behavior: BehaviorConfig::default(),
            keybindings: KeybindingsConfig::default(),
            background: BackgroundConfig::default(),
        }
    }
}

impl Default for FontConfig {
    fn default() -> Self {
        let family;
        let fallback;
        #[cfg(windows)]
        {
            family = "Consolas".into();
            fallback = vec![
                "Microsoft YaHei UI".into(),
                "Microsoft YaHei".into(),
                "Segoe UI Emoji".into(),
            ];
        }
        #[cfg(not(windows))]
        {
            family = "Cascadia Code NF".into();
            fallback = vec![
                "Noto Sans Mono CJK SC".into(),
                "Noto Color Emoji".into(),
                "DejaVu Sans Mono".into(),
            ];
        }
        Self {
            family,
            fallback,
            size: 14.0,
            line_height: 1.3,
            weight: 400,
            ligatures: true,
            features: Vec::new(),
            hinting: "slight".into(),
        }
    }
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "rsko".into(),
            cols: 112,
            rows: 32,
            padding_x: 16.0,
            padding_y: 14.0,
            opacity: if cfg!(windows) { 0.5 } else { 1.0 },
            background_gradient: Vec::new(),
            backdrop: if cfg!(windows) {
                WindowBackdrop::Mica
            } else {
                WindowBackdrop::None
            },
            decorations: true,
        }
    }
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            style: CursorShapeConfig::Bar,
            blink: true,
            blink_style: CursorBlinkStyle::Expand,
            blink_interval_ms: 600,
            smooth: true,
            duration_ms: 90,
            short_duration_ms: 45,
            trail: true,
            trail_size: 0.8,
            trail_length: 0,
            glow: true,
            glow_intensity: 0.35,
            vfx: vec![
                CursorVfxMode::Railgun,
                CursorVfxMode::Torpedo,
                CursorVfxMode::Pixiedust,
            ],
            vfx_opacity: 0.8,
            vfx_particle_lifetime: 0.5,
            vfx_particle_density: 0.7,
            vfx_particle_speed: 10.0,
            vfx_particle_phase: 1.5,
            vfx_particle_curl: 1.0,
        }
    }
}

impl Default for ScrollingConfig {
    fn default() -> Self {
        Self {
            smooth: true,
            duration_ms: 140,
            wheel_lines: 3.0,
        }
    }
}

impl UiConfig {
    /// Whether text fade-in should be skipped for the given foreground
    /// process name (case-insensitive, trimmed; empty names never match).
    pub fn text_fade_disabled_for(&self, process: Option<&str>) -> bool {
        let Some(process) = process.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        self.text_fade_exclude_apps.iter().any(|name| {
            let name = name.trim();
            !name.is_empty() && name.eq_ignore_ascii_case(process)
        })
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            overview_style: OverviewStyle::Stack,
            animations: true,
            spring_animations: true,
            fade_ms: 120,
            text_fade: true,
            text_fade_ms: 70,
            text_fade_exclude_apps: vec!["cava".into()],
            text_blink_fade: false,
            cube_invert_x: false,
            cube_invert_y: false,
            text_shadow: true,
            scrollbar: true,
            scrollbar_fade_ms: 650,
            frame_pacing: true,
            frame_rate: FrameRate::Fixed(60),
        }
    }
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            program: None,
            args: Vec::new(),
        }
    }
}

impl Default for BehaviorConfig {
    fn default() -> Self {
        Self {
            copy_on_select: false,
            bold_brightens: false,
            osc52: true,
            open_urls: true,
            link_click: LinkClickMode::Ctrl,
        }
    }
}

/// Default config location: `$XDG_CONFIG_HOME/rsko/rsko.toml` (or
/// `~/.config/...`) on Unix, `%APPDATA%\rsko\rsko.toml` on Windows.
pub fn default_config_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("rsko").join("rsko.toml");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return PathBuf::from(profile)
                .join(".config")
                .join("rsko")
                .join("rsko.toml");
        }
        return PathBuf::from("rsko.toml");
    }
    #[cfg(not(windows))]
    {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(dir).join("rsko").join("rsko.toml")
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(home)
                .join(".config")
                .join("rsko")
                .join("rsko.toml")
        } else {
            PathBuf::from("rsko.toml")
        }
    }
}

/// Resolve an optional explicit `--config` path to the effective config path.
pub fn resolve_path(path: Option<&Path>) -> PathBuf {
    path.map(Path::to_path_buf)
        .unwrap_or_else(default_config_path)
}

fn validate_background_spec(spec: &BackgroundSpec, label: &str) -> Result<()> {
    match spec.kind {
        BackgroundKind::None => {}
        BackgroundKind::Image | BackgroundKind::Video => {
            if spec.path.trim().is_empty() {
                let kind = if spec.kind == BackgroundKind::Image {
                    "image"
                } else {
                    "video"
                };
                bail!("{label}.path is required when kind = \"{kind}\"");
            }
        }
        BackgroundKind::Glsl => {
            if spec.path.trim().is_empty() && spec.source.trim().is_empty() {
                bail!("{label}.path or {label}.source is required when kind = \"glsl\"");
            }
        }
    }
    if !(0.0..=1.0).contains(&spec.opacity) {
        bail!("{label}.opacity must be between 0.0 and 1.0");
    }
    if !(0.0..=1.0).contains(&spec.dim) {
        bail!("{label}.dim must be between 0.0 and 1.0");
    }
    if !(0.0..=64.0).contains(&spec.blur) {
        bail!("{label}.blur must be between 0.0 and 64.0");
    }
    if !(0.05..=16.0).contains(&spec.scale) {
        bail!("{label}.scale must be between 0.05 and 16.0");
    }
    if !(0.0..=1.0).contains(&spec.position_x) || !(0.0..=1.0).contains(&spec.position_y) {
        bail!("{label}.position_x / position_y must be between 0.0 and 1.0");
    }
    if !spec.offset_x.is_finite()
        || !spec.offset_y.is_finite()
        || spec.offset_x.abs() > 100_000.0
        || spec.offset_y.abs() > 100_000.0
    {
        bail!("{label}.offset_x / offset_y must be finite values within +/-100000");
    }
    if !(1.0..=4.0).contains(&spec.entry_zoom) {
        bail!("{label}.entry_zoom must be between 1.0 and 4.0");
    }
    if spec.entry_ms > 10_000 {
        bail!("{label}.entry_ms must be at most 10000");
    }
    Ok(())
}

impl Config {
    /// Parse and validate config text (used by both startup and hot reload).
    pub fn parse_text(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text).context("invalid config TOML")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load config from `path`, or from the default path if `path` is `None`.
    ///
    /// If the *default* config file does not exist, a commented default file is
    /// created so the user has something to edit. An explicitly requested
    /// `--config` path must exist.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let explicit = path.is_some();
        let path = resolve_path(path);

        if !path.exists() {
            if explicit {
                bail!("config file not found: {}", path.display());
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).with_context(|| {
                    format!("unable to create config directory {}", parent.display())
                })?;
            }
            let default_text = default_config_text();
            fs::write(&path, default_text.as_bytes())
                .with_context(|| format!("unable to write default config {}", path.display()))?;
        }

        let text = fs::read_to_string(&path)
            .with_context(|| format!("unable to read config {}", path.display()))?;
        let cfg: Config =
            toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))?;
        cfg.validate()
            .with_context(|| format!("invalid config {}", path.display()))?;
        Ok(cfg)
    }

    pub fn validate(&self) -> Result<()> {
        if !(6.0..=72.0).contains(&self.font.size) {
            bail!("font.size must be between 6 and 72");
        }
        if !(1.0..=2.5).contains(&self.font.line_height) {
            bail!("font.line_height must be between 1.0 and 2.5");
        }
        if !(100..=900).contains(&self.font.weight) {
            bail!("font.weight must be between 100 and 900");
        }
        match self.font.hinting.as_str() {
            "none" | "slight" | "normal" => {}
            _ => bail!("font.hinting must be one of \"none\", \"slight\" or \"normal\""),
        }
        if self.window.cols < 20 || self.window.cols > 500 {
            bail!("window.cols must be between 20 and 500");
        }
        if self.window.rows < 5 || self.window.rows > 300 {
            bail!("window.rows must be between 5 and 300");
        }
        if self.window.padding_x < 0.0 || self.window.padding_y < 0.0 {
            bail!("window padding cannot be negative");
        }
        if !(0.1..=1.0).contains(&self.window.opacity) {
            bail!("window.opacity must be between 0.1 and 1.0");
        }
        if !self.window.background_gradient.is_empty() && self.window.background_gradient.len() != 2
        {
            bail!("window.background_gradient must contain exactly two colors (or be omitted)");
        }
        for c in &self.window.background_gradient {
            crate::theme::parse_hex(c).context("window.background_gradient")?;
        }
        if self.cursor.blink_interval_ms < 100 {
            bail!("cursor.blink_interval_ms must be at least 100");
        }
        if self.cursor.duration_ms > 2000 {
            bail!("cursor.duration_ms must be at most 2000");
        }
        if self.cursor.short_duration_ms > 2000 {
            bail!("cursor.short_duration_ms must be at most 2000");
        }
        if !(0.0..=1.0).contains(&self.cursor.trail_size) {
            bail!("cursor.trail_size must be between 0.0 and 1.0");
        }
        if self.cursor.trail_length > 24 {
            bail!("cursor.trail_length must be at most 24");
        }
        if !(0.0..=1.0).contains(&self.cursor.glow_intensity) {
            bail!("cursor.glow_intensity must be between 0.0 and 1.0");
        }
        if !(0.0..=1.0).contains(&self.cursor.vfx_opacity) {
            bail!("cursor.vfx_opacity must be between 0.0 and 1.0");
        }
        if !(0.0..=10.0).contains(&self.cursor.vfx_particle_lifetime) {
            bail!("cursor.vfx_particle_lifetime must be between 0.0 and 10.0 seconds");
        }
        if !(0.0..=20.0).contains(&self.cursor.vfx_particle_density) {
            bail!("cursor.vfx_particle_density must be between 0.0 and 20.0");
        }
        if !(0.0..=500.0).contains(&self.cursor.vfx_particle_speed) {
            bail!("cursor.vfx_particle_speed must be between 0.0 and 500.0");
        }
        if !(0.0..=20.0).contains(&self.cursor.vfx_particle_phase) {
            bail!("cursor.vfx_particle_phase must be between 0.0 and 20.0");
        }
        if !(0.0..=20.0).contains(&self.cursor.vfx_particle_curl) {
            bail!("cursor.vfx_particle_curl must be between 0.0 and 20.0");
        }
        if self.scrolling.duration_ms > 2000 {
            bail!("scrolling.duration_ms must be at most 2000");
        }
        if self.ui.text_fade_ms > 2000 {
            bail!("ui.text_fade_ms must be at most 2000");
        }
        match self.ui.frame_rate {
            FrameRate::Fixed(fps) if !(15..=240).contains(&fps) => {
                bail!("ui.frame_rate must be between 15 and 240, or \"display\"");
            }
            _ => {}
        }
        if !(0.5..=20.0).contains(&self.scrolling.wheel_lines) {
            bail!("scrolling.wheel_lines must be between 0.5 and 20");
        }
        if let Some(pal) = &self.colors.palette {
            if pal.len() != 16 {
                bail!("colors.palette must contain exactly 16 colors");
            }
        }
        validate_background_spec(&self.background.base, "background")?;
        let mut tab_indices = std::collections::BTreeSet::new();
        for (i, entry) in self.background.tabs.iter().enumerate() {
            let tab = entry.tab.unwrap_or(i + 1);
            if tab == 0 {
                bail!("background.tabs[{i}].tab must be at least 1");
            }
            if !tab_indices.insert(tab) {
                bail!("background.tabs contains duplicate tab index {tab}");
            }
            validate_background_spec(&entry.spec, &format!("background.tabs[{tab}]"))?;
        }
        self.keybindings.validate()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_text_validates_and_roundtrips_default() {
        let cfg = Config::parse_text(DEFAULT_CONFIG).expect("default config parses");
        assert_eq!(cfg.cursor.blink_style, CursorBlinkStyle::Expand);
        assert!(cfg.ui.text_fade);
        assert!(cfg.ui.text_fade_ms > 0);
        assert!(!cfg.ui.text_blink_fade);
        assert!(cfg.ui.frame_pacing);
        assert_eq!(cfg.ui.frame_rate, FrameRate::Fixed(60));
        assert_eq!(cfg.ui.text_fade_exclude_apps, ["cava"]);
        assert!(cfg.ui.text_fade_disabled_for(Some("cava")));
        assert!(cfg.ui.text_fade_disabled_for(Some(" CAVA ")));
        assert!(!cfg.ui.text_fade_disabled_for(Some("bash")));
        assert!(!cfg.ui.text_fade_disabled_for(None));
        let excluded = Config::parse_text("[ui]\ntext_fade_exclude_apps = [\"btop\", \"cava\"]\n")
            .expect("text fade exclude list parses");
        assert_eq!(excluded.ui.text_fade_exclude_apps, ["btop", "cava"]);
        assert!(excluded.ui.text_fade_disabled_for(Some("btop")));
        let none_excluded = Config::parse_text("[ui]\ntext_fade_exclude_apps = []\n").unwrap();
        assert!(none_excluded.ui.text_fade_exclude_apps.is_empty());
        assert!(!none_excluded.ui.text_fade_disabled_for(Some("cava")));
        let overridden = Config::parse_text(
            "[ui]\ntext_fade = false\ntext_blink_fade = true\nframe_pacing = false\nframe_rate = 120\n",
        )
        .expect("ui fade overrides parse");
        assert!(!overridden.ui.text_fade);
        assert!(overridden.ui.text_blink_fade);
        assert!(!overridden.ui.frame_pacing);
        assert_eq!(overridden.ui.frame_rate, FrameRate::Fixed(120));
        let display = Config::parse_text("[ui]\nframe_rate = \"display\"\n").unwrap();
        assert_eq!(display.ui.frame_rate, FrameRate::Display);
        assert_eq!(
            toml::to_string(&display)
                .unwrap()
                .contains("frame_rate = \"display\""),
            true
        );
        assert!(Config::parse_text("[ui]\nframe_rate = 5\n").is_err());
        assert!(Config::parse_text("[ui]\nframe_rate = 1000\n").is_err());
        assert!(Config::parse_text("[ui]\nframe_rate = \"bogus\"\n").is_err());
        assert_eq!(
            cfg.keybindings.style,
            crate::keybindings::ShortcutStyle::Linux
        );
        assert_eq!(
            cfg.keybindings.copy.0,
            ["Ctrl+Shift+C", "Ctrl+Shift+Insert"]
        );
        let keys = Config::parse_text(
            "[keybindings]\nstyle = \"linux\"\ncopy = \"Ctrl+Alt+C\"\nnew_tab = \"Ctrl+Shift+T\"\n",
        )
        .unwrap();
        assert_eq!(
            keys.keybindings.style,
            crate::keybindings::ShortcutStyle::Linux
        );
        assert_eq!(keys.keybindings.copy.0, ["Ctrl+Alt+C"]);
        assert_eq!(keys.keybindings.new_tab.0, ["Ctrl+Shift+T"]);
        assert!(Config::parse_text("[keybindings]\ncopy = \"Ctrl+NotAKey\"\n").is_err());
        assert!(Config::parse_text(
            "[keybindings]\nfind = \"Ctrl+Shift+C\"\ncopy = \"Ctrl+Shift+C\"\n"
        )
        .is_err());
        assert_eq!(cfg.behavior.link_click, LinkClickMode::Ctrl);
        let direct = Config::parse_text("[behavior]\nlink_click = \"direct\"\n").unwrap();
        assert_eq!(direct.behavior.link_click, LinkClickMode::Direct);
        assert!(Config::parse_text("[behavior]\nlink_click = \"middle\"\n").is_err());
        assert!(Config::parse_text("[ui]\ntext_fade_ms = 70\n").is_ok());
        assert!(Config::parse_text("[cursor]\nblink_interval_ms = 10\n").is_err());
        assert!(Config::parse_text("not valid toml =").is_err());
        for b in ["none", "mica", "mica_alt", "acrylic"] {
            assert!(Config::parse_text(&format!("[window]\nbackdrop = \"{b}\"\n")).is_ok());
        }
        let borderless = Config::parse_text("[window]\ndecorations = false\n").unwrap();
        assert!(!borderless.window.decorations);
        assert_eq!(
            Config::parse_text("[ui]\noverview_style = \"cube\"\n")
                .unwrap()
                .ui
                .overview_style,
            OverviewStyle::Cube
        );
        assert!(Config::default().ui.spring_animations);
        assert!(
            !Config::parse_text("[ui]\nspring_animations = false\n")
                .unwrap()
                .ui
                .spring_animations
        );
        assert!(Config::parse_text("[ui]\noverview_style = \"bogus\"\n").is_err());
        assert_eq!(
            Config::parse_text(DEFAULT_CONFIG)
                .unwrap()
                .ui
                .overview_style,
            OverviewStyle::Stack
        );
        assert!(Config::parse_text("[window]\nbackdrop = \"bogus\"\n").is_err());

        let bg = Config::parse_text(
            "[background]\nkind = \"image\"\npath = \"bg.png\"\nfit = \"contain\"\nposition_x = 0.25\ndim = 0.4\nblur = 4.0\nentry_zoom = 1.2\nentry_ms = 300\nloop = false\n[[background.tabs]]\ntab = 2\nkind = \"glsl\"\nsource = \"void mainImage(out vec4 c, in vec2 p) { c = vec4(1.0); }\"\n",
        )
        .expect("background config parses");
        assert_eq!(bg.background.base.kind, BackgroundKind::Image);
        assert_eq!(bg.background.base.fit, BackgroundFit::Contain);
        assert_eq!(bg.background.base.position_x, 0.25);
        assert_eq!(bg.background.base.entry_zoom, 1.2);
        assert!(!bg.background.base.loop_video);
        let tab2 = bg.background.spec_for_tab(2);
        assert_eq!(tab2.kind, BackgroundKind::Glsl);
        assert_eq!(bg.background.spec_for_tab(1).kind, BackgroundKind::Image);
        let defaults = Config::default();
        assert_eq!(defaults.background.base, BackgroundSpec::default());
        assert!(
            Config::parse_text(DEFAULT_CONFIG)
                .unwrap()
                .background
                .base
                .kind
                == BackgroundKind::None
        );
        assert!(Config::parse_text("[background]\nkind = \"image\"\n")
            .unwrap_err()
            .to_string()
            .contains("path"));
        assert!(Config::parse_text("[background]\nopacity = 2.0\n").is_err());
        assert!(Config::parse_text("[background]\nfit = \"bogus\"\n").is_err());
        assert!(Config::parse_text("[[background.tabs]]\ntab = 1\nkind = \"glsl\"\nsource = \"x\"\n[[background.tabs]]\ntab = 1\nkind = \"glsl\"\nsource = \"y\"\n").is_err());
    }

    #[test]
    fn platform_default_config_matches_font_defaults() {
        let text = default_config_text();
        let cfg = Config::parse_text(&text).expect("platform default config parses");
        let defaults = Config::default();
        assert_eq!(cfg.font.family, defaults.font.family);
        assert_eq!(cfg.font.fallback, defaults.font.fallback);
        assert_eq!(cfg.window.opacity, defaults.window.opacity);
        assert_eq!(cfg.window.backdrop, defaults.window.backdrop);
        #[cfg(windows)]
        {
            assert_eq!(cfg.font.family, "Consolas");
            assert_eq!(
                cfg.font.fallback,
                vec!["Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI Emoji"]
            );
            assert_eq!(cfg.window.opacity, 0.5);
            assert_eq!(cfg.window.backdrop, WindowBackdrop::Mica);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(cfg.font.family, "Cascadia Code NF");
            assert_eq!(cfg.window.opacity, 1.0);
            assert_eq!(cfg.window.backdrop, WindowBackdrop::None);
        }
    }
}
