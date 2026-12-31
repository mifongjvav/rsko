//! Configurable terminal background assets: static images, GLSL shaders and
//! (on native platforms) looping video decoded through ffmpeg.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use web_time::Instant;
use winit::event_loop::EventLoopProxy;

use crate::config::{BackgroundKind, BackgroundSpec, Config};
use crate::pty::UserEvent;
use crate::term::images::ImageData;
use crate::term::shaders::{compile_glsl_fragment, CompiledShader};

const FIRST_UID: u64 = 1u64 << 50;

#[derive(Clone, Copy, Debug, PartialEq)]
struct EntryTransform {
    bg_scale: f32,
    text_scale: f32,
    alpha: f32,
    active: bool,
}

impl EntryTransform {
    const IDENTITY: Self = Self {
        bg_scale: 1.0,
        text_scale: 1.0,
        alpha: 1.0,
        active: false,
    };
}

/// Entry-animation transform for a background spec at `elapsed_ms` since the
/// animation started. Text scaling and the fade-in apply even when no
/// background is configured (`kind = "none"`).
fn entry_scales(spec: &BackgroundSpec, elapsed_ms: f32) -> EntryTransform {
    if spec.entry_ms == 0 || spec.entry_zoom <= 1.0001 {
        return EntryTransform::IDENTITY;
    }
    let t = (elapsed_ms / spec.entry_ms as f32).clamp(0.0, 1.0);
    if t >= 1.0 {
        return EntryTransform::IDENTITY;
    }
    // Cubic ease-in-out: gentle start (缓入), accelerate, then settle. The
    // same curve drives the fade-in alpha.
    let eased = if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    };
    let bg_scale = 1.0 + (spec.entry_zoom - 1.0) * (1.0 - eased);
    EntryTransform {
        bg_scale,
        text_scale: 1.0 / bg_scale,
        alpha: eased,
        active: true,
    }
}

pub enum BackgroundAsset {
    Image(Arc<ImageData>),
    Shader {
        uid: u64,
        compiled: Arc<CompiledShader>,
        time: f32,
    },
}

pub struct BackgroundFrameInfo {
    pub spec: BackgroundSpec,
    pub asset: Option<BackgroundAsset>,
    pub bg_scale: f32,
    pub text_scale: f32,
    pub alpha: f32,
}

pub struct BackgroundManager {
    proxy: EventLoopProxy<UserEvent>,
    config_dir: PathBuf,
    next_uid: u64,
    image_cache: HashMap<String, Result<Arc<ImageData>, String>>,
    shader_cache: HashMap<String, Result<(u64, Arc<CompiledShader>), String>>,
    shader_started: Instant,
    entry_start: HashMap<u64, Instant>,
    #[cfg(not(target_arch = "wasm32"))]
    active_video: Option<video::ActiveVideo>,
    #[cfg(not(target_arch = "wasm32"))]
    video_frames: HashMap<u64, Arc<ImageData>>,
    #[cfg(not(target_arch = "wasm32"))]
    failed_videos: HashSet<String>,
    #[cfg(not(target_arch = "wasm32"))]
    next_video_generation: u64,
}

impl BackgroundManager {
    pub fn new(proxy: EventLoopProxy<UserEvent>, config_path: &Path) -> Self {
        Self {
            proxy,
            config_dir: config_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            next_uid: FIRST_UID,
            image_cache: HashMap::new(),
            shader_cache: HashMap::new(),
            shader_started: Instant::now(),
            entry_start: HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            active_video: None,
            #[cfg(not(target_arch = "wasm32"))]
            video_frames: HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            failed_videos: HashSet::new(),
            #[cfg(not(target_arch = "wasm32"))]
            next_video_generation: 1,
        }
    }

    pub fn reload(&mut self, _cfg: &Config, config_path: &Path, now: Instant) {
        self.config_dir = config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        self.image_cache.clear();
        self.shader_cache.clear();
        self.shader_started = now;
        self.entry_start.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.active_video = None;
            self.video_frames.clear();
            self.failed_videos.clear();
        }
    }

    pub fn begin_entry(&mut self, tab_id: u64, now: Instant) {
        self.entry_start.insert(tab_id, now);
    }

    pub fn remove_tab(&mut self, tab_id: u64) {
        self.entry_start.remove(&tab_id);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.video_frames.remove(&tab_id);
            if self
                .active_video
                .as_ref()
                .is_some_and(|v| v.tab_id == tab_id)
            {
                self.active_video = None;
            }
        }
    }

    fn alloc_uid(&mut self) -> u64 {
        let uid = self.next_uid;
        self.next_uid = self.next_uid.wrapping_add(1).max(FIRST_UID);
        uid
    }

    fn resolved_path(&self, raw: &str) -> PathBuf {
        resolve_background_path(raw, &self.config_dir)
    }

    /// Entry transform for a tab's animation.
    fn entry_transform(
        &self,
        cfg: &Config,
        now: Instant,
        tab_id: u64,
        spec: &BackgroundSpec,
    ) -> EntryTransform {
        if !cfg.ui.animations || spec.entry_ms == 0 || spec.entry_zoom <= 1.0001 {
            return EntryTransform::IDENTITY;
        }
        let Some(start) = self.entry_start.get(&tab_id).copied() else {
            return EntryTransform::IDENTITY;
        };
        let elapsed_ms = now.saturating_duration_since(start).as_secs_f32() * 1000.0;
        entry_scales(spec, elapsed_ms)
    }

    pub fn is_animating(&self, cfg: &Config, now: Instant, tab_id: u64, tab_pos: usize) -> bool {
        let spec = cfg.background.spec_for_tab(tab_pos);
        match spec.kind {
            // Text scaling still animates with no background configured.
            BackgroundKind::None => self.entry_transform(cfg, now, tab_id, &spec).active,
            BackgroundKind::Glsl => true,
            BackgroundKind::Video => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if let Some(v) = self.active_video.as_ref() {
                        if v.tab_id == tab_id
                            && !v.finished.load(std::sync::atomic::Ordering::Relaxed)
                        {
                            return true;
                        }
                    }
                    // Still counting down the entry animation (e.g. while the
                    // first video frame is being decoded) keeps redraws alive.
                    self.entry_transform(cfg, now, tab_id, &spec).active
                }
                #[cfg(target_arch = "wasm32")]
                {
                    false
                }
            }
            BackgroundKind::Image => self.entry_transform(cfg, now, tab_id, &spec).active,
        }
    }

    /// Resolve the active (or previewed) tab's background for this frame.
    /// `active` false is used for offscreen tab previews: it never starts or
    /// stops video playback and always renders at the final entry transform.
    pub fn prepare_frame(
        &mut self,
        cfg: &Config,
        now: Instant,
        tab_id: u64,
        tab_pos: usize,
        animate_entry: bool,
        active: bool,
    ) -> Option<BackgroundFrameInfo> {
        let spec = cfg.background.spec_for_tab(tab_pos);
        let asset = match spec.kind {
            BackgroundKind::None => {
                if active {
                    self.stop_video_if_any();
                }
                None
            }
            BackgroundKind::Image => {
                if active {
                    self.stop_video_if_any();
                }
                Some(BackgroundAsset::Image(self.load_image_asset(&spec)?))
            }
            BackgroundKind::Glsl => {
                if active {
                    self.stop_video_if_any();
                }
                let (uid, compiled) = self.load_shader_asset(&spec)?;
                let time = now
                    .saturating_duration_since(self.shader_started)
                    .as_secs_f32();
                Some(BackgroundAsset::Shader {
                    uid,
                    compiled,
                    time,
                })
            }
            BackgroundKind::Video => {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if active {
                        self.ensure_video(tab_id, &spec)?;
                    }
                    let frame = self.video_frames.get(&tab_id).cloned()?;
                    Some(BackgroundAsset::Image(frame))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    log_once_warn("video backgrounds are not supported in the browser build");
                    return None;
                }
            }
        };

        if animate_entry
            && active
            && spec.entry_ms > 0
            && spec.entry_zoom > 1.0001
            && !self.entry_start.contains_key(&tab_id)
        {
            self.entry_start.insert(tab_id, now);
        }
        let entry = if animate_entry {
            self.entry_transform(cfg, now, tab_id, &spec)
        } else {
            EntryTransform::IDENTITY
        };
        // No background and no active entry animation: skip the frame.
        if asset.is_none() && !entry.active {
            return None;
        }
        Some(BackgroundFrameInfo {
            spec,
            asset,
            bg_scale: entry.bg_scale,
            text_scale: entry.text_scale,
            alpha: entry.alpha,
        })
    }

    fn load_image_asset(&mut self, spec: &BackgroundSpec) -> Option<Arc<ImageData>> {
        let raw = spec.path.trim();
        if raw.is_empty() {
            return None;
        }
        let path = self.resolved_path(raw);
        let key = path.to_string_lossy().into_owned();
        if let Some(cached) = self.image_cache.get(&key) {
            return match cached {
                Ok(img) => Some(img.clone()),
                Err(_) => None,
            };
        }
        let loaded = load_image_file(&path);
        let res = match loaded {
            Ok((width, height, rgba)) => {
                let uid = self.alloc_uid();
                let img = Arc::new(ImageData {
                    uid,
                    width,
                    height,
                    rgba: Arc::new(rgba),
                });
                log::info!(
                    "background image loaded: {} ({}x{})",
                    path.display(),
                    width,
                    height
                );
                Ok(img)
            }
            Err(e) => {
                log::error!("background image failed to load {}: {e}", path.display());
                Err(e)
            }
        };
        let out = res.as_ref().ok().cloned();
        self.image_cache.insert(key, res);
        out
    }

    fn load_shader_asset(&mut self, spec: &BackgroundSpec) -> Option<(u64, Arc<CompiledShader>)> {
        let path = spec.path.trim();
        let (key, source) = if !path.is_empty() {
            let resolved = self.resolved_path(path);
            let key = format!("file:{}", resolved.display());
            let Ok(source) = std::fs::read_to_string(&resolved) else {
                let msg = format!("cannot read GLSL background {}", resolved.display());
                if !self.shader_cache.contains_key(&key) {
                    log::error!("{msg}");
                    self.shader_cache.insert(key.clone(), Err(msg));
                }
                return None;
            };
            (key, source)
        } else {
            let source = spec.source.clone();
            let key = format!("inline:{:x}", fnv1a(&source));
            (key, source)
        };
        if let Some(cached) = self.shader_cache.get(&key) {
            return match cached {
                Ok((uid, shader)) => Some((*uid, shader.clone())),
                Err(_) => None,
            };
        }
        let res = match compile_glsl_fragment(&source) {
            Ok(shader) => {
                let uid = self.alloc_uid();
                log::info!("background GLSL shader compiled (uid={uid})");
                Ok((uid, Arc::new(shader)))
            }
            Err(e) => {
                log::error!("background GLSL shader failed to compile: {e}");
                Err(e)
            }
        };
        let out = res.as_ref().ok().cloned();
        self.shader_cache.insert(key, res);
        out
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn stop_video_if_any(&mut self) {
        if self.active_video.take().is_some() {
            log::debug!("background video stopped");
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn stop_video_if_any(&mut self) {}

    #[cfg(not(target_arch = "wasm32"))]
    fn ensure_video(&mut self, tab_id: u64, spec: &BackgroundSpec) -> Option<()> {
        let raw = spec.path.trim();
        if raw.is_empty() {
            return None;
        }
        let path = self.resolved_path(raw);
        let key = format!("{tab_id}:{}", path.to_string_lossy());
        if self.active_video.as_ref().is_some_and(|v| v.key == key) {
            return Some(());
        }
        self.active_video = None;
        if self.failed_videos.contains(&key) {
            return None;
        }
        let generation = self.next_video_generation;
        self.next_video_generation = self.next_video_generation.wrapping_add(1).max(1);
        match video::spawn(
            self.proxy.clone(),
            tab_id,
            generation,
            &path,
            spec.loop_video,
        ) {
            Ok(video) => {
                log::info!("background video started: {}", path.display());
                self.active_video = Some(video);
                Some(())
            }
            Err(e) => {
                log::error!("background video failed {}: {e}", path.display());
                self.failed_videos.insert(key);
                None
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn handle_video_frame(
        &mut self,
        tab_id: u64,
        generation: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> bool {
        let matches = self
            .active_video
            .as_ref()
            .is_some_and(|v| v.tab_id == tab_id && v.generation == generation);
        if !matches
            || width == 0
            || height == 0
            || rgba.len() != (width as usize * height as usize * 4)
        {
            return false;
        }
        let is_first = !self.video_frames.contains_key(&tab_id);
        let uid = self.alloc_uid();
        let image = Arc::new(ImageData {
            uid,
            width,
            height,
            rgba: Arc::new(rgba),
        });
        self.video_frames.insert(tab_id, image);
        if is_first {
            // Start the entry animation once the first decoded frame is ready.
            self.entry_start.insert(tab_id, Instant::now());
        }
        true
    }
}

#[cfg(target_arch = "wasm32")]
fn log_once_warn(msg: &str) {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| log::warn!("{msg}"));
}

fn fnv1a(s: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(not(target_arch = "wasm32"))]
fn load_image_file(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    const MAX_DIM: u32 = 4096;
    let img = image::open(path).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let (mut w, mut h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return Err("image has zero dimensions".into());
    }
    let buf = if w.max(h) > MAX_DIM {
        let scale = MAX_DIM as f32 / w.max(h) as f32;
        let nw = ((w as f32 * scale).round() as u32).max(1);
        let nh = ((h as f32 * scale).round() as u32).max(1);
        let resized = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        w = nw;
        h = nh;
        resized.into_raw()
    } else {
        rgba.into_raw()
    };
    Ok((w, h, buf))
}

#[cfg(target_arch = "wasm32")]
fn load_image_file(_path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    Err("image background files are not supported in the browser build".into())
}

/// Resolve a background path relative to the config file directory. `~/` is
/// expanded to the user's home directory.
pub fn resolve_background_path(raw: &str, config_dir: &Path) -> PathBuf {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        config_dir.join(path)
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod video {
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use crate::pty::UserEvent;
    use winit::event_loop::EventLoopProxy;

    const MAX_VIDEO_DIM: u32 = 1920;

    pub(super) struct ActiveVideo {
        pub tab_id: u64,
        pub key: String,
        pub generation: u64,
        pub finished: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        child: Arc<Mutex<Child>>,
        join: Option<JoinHandle<()>>,
    }

    impl Drop for ActiveVideo {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn probe(path: &std::path::Path) -> Result<(u32, u32), String> {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=s=x:p=0",
            ])
            .arg(path)
            .output()
            .map_err(|e| format!("failed to run ffprobe: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "ffprobe failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let mut parts = line.trim().split('x');
        let w: u32 = parts
            .next()
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| "ffprobe did not report video width".to_string())?;
        let h: u32 = parts
            .next()
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| "ffprobe did not report video height".to_string())?;
        if w == 0 || h == 0 {
            return Err("video has zero dimensions".into());
        }
        Ok((w, h))
    }

    pub(super) fn spawn(
        proxy: EventLoopProxy<UserEvent>,
        tab_id: u64,
        generation: u64,
        path: &std::path::Path,
        loop_video: bool,
    ) -> Result<ActiveVideo, String> {
        let (src_w, src_h) = probe(path)?;
        let max_side = src_w.max(src_h).max(1);
        let scale = (MAX_VIDEO_DIM as f32 / max_side as f32).min(1.0);
        let width = ((src_w as f32 * scale).round() as u32).max(1);
        let height = ((src_h as f32 * scale).round() as u32).max(1);
        let frame_bytes = width as usize * height as usize * 4;

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-v", "error", "-nostdin"]);
        if loop_video {
            cmd.args(["-stream_loop", "-1"]);
        }
        cmd.args(["-re", "-i"])
            .arg(path)
            .args([
                "-an",
                "-sn",
                "-vf",
                &format!("scale={width}:{height}"),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg stdout unavailable".to_string())?;
        let child = Arc::new(Mutex::new(child));
        let child_thread = child.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_thread = finished.clone();
        let join = std::thread::Builder::new()
            .name("rsko-bg-video".into())
            .spawn(move || {
                let mut buf = vec![0u8; frame_bytes];
                while !stop_thread.load(Ordering::Relaxed) {
                    if stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    if stop_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    if proxy
                        .send_event(UserEvent::BackgroundFrame {
                            tab_id,
                            generation,
                            width,
                            height,
                            rgba: buf.clone(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                finished_thread.store(true, Ordering::Relaxed);
                if let Ok(mut c) = child_thread.lock() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            })
            .map_err(|e| format!("failed to spawn background video thread: {e}"))?;

        Ok(ActiveVideo {
            tab_id,
            key: format!("{tab_id}:{}", path.to_string_lossy()),
            generation,
            finished,
            stop,
            child,
            join: Some(join),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_background_paths() {
        let dir = Path::new("/tmp/rsko-config-dir");
        assert_eq!(
            resolve_background_path("images/bg.png", dir),
            Path::new("/tmp/rsko-config-dir/images/bg.png")
        );
        assert_eq!(
            resolve_background_path("/abs/bg.png", dir),
            Path::new("/abs/bg.png")
        );
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            assert_eq!(
                resolve_background_path("~/bg.png", dir),
                PathBuf::from(home).join("bg.png")
            );
        }
    }

    #[test]
    fn entry_scales_work_without_background() {
        let mut spec = BackgroundSpec::default();
        assert_eq!(spec.kind, BackgroundKind::None);
        spec.entry_zoom = 4.0;
        spec.entry_ms = 500;
        let start = entry_scales(&spec, 0.0);
        assert!(start.active);
        assert!((start.bg_scale - 4.0).abs() < 1e-6);
        assert!((start.text_scale - 0.25).abs() < 1e-6);
        assert!(start.alpha.abs() < 1e-6, "starts fully faded out");
        let early = entry_scales(&spec, 100.0);
        let mid = entry_scales(&spec, 250.0);
        assert!(early.active && mid.active);
        // Ease-in: slow start, then speeds up toward the middle.
        assert!(early.alpha < 0.1);
        assert!(mid.bg_scale > 1.0 && mid.bg_scale < 4.0);
        assert!(mid.alpha > early.alpha && mid.alpha < 1.0);
        assert!((mid.bg_scale * mid.text_scale - 1.0).abs() < 1e-6);
        assert_eq!(entry_scales(&spec, 500.0), EntryTransform::IDENTITY);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn loads_image_files_as_rgba() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("rsko-bg-test-{}.png", std::process::id()));
        let img = image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]));
        img.save(&path).expect("save test image");
        let (w, h, data) = load_image_file(&path).expect("load test image");
        assert_eq!((w, h), (4, 3));
        assert_eq!(data.len(), 4 * 3 * 4);
        assert_eq!(&data[..4], &[10, 20, 30, 255]);
        let _ = std::fs::remove_file(&path);
    }
}
