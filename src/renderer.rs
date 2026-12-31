//! GPU renderer: wgpu surface, linear-light scene target, instanced UI quads,
//! glyph atlas and final output pass.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt as _;
use winit::window::Window;

use crate::font::{FontEngine, FontSelection};
use crate::term::images::ImageData;
use crate::term::shaders::{CompiledShader, ShaderResource, UniformField, UniformFieldKind};

pub const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Offscreen tab preview format: sRGB so sampling in the cube shader yields
/// linear light automatically, and 8-bit RGBA keeps many-tab memory small.
pub const PREVIEW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Glyph atlas starts at 1024x1024 (4 MiB) and only grows to 2048x2048
/// (16 MiB) if a terminal with many distinct glyphs actually fills it.
const ATLAS_INITIAL_SIZE: u32 = 1024;
const ATLAS_MAX_SIZE: u32 = 2048;

/// Allocate a glyph slot in a `size x size` atlas. Each glyph uploads a
/// `(w + 2) x (h + 2)` texture (1px transparent border on every side) at
/// `(x, y)`, so the copy must satisfy `x + w + 2 <= size` and
/// `y + h + 2 <= size`. Adjacent slots share one transparent border
/// column/row; allocations start at 1, so even an empty atlas needs
/// `w + 3 <= size` and `h + 3 <= size`.
fn atlas_alloc_in(
    size: u32,
    x: &mut u32,
    y: &mut u32,
    row_h: &mut u32,
    w: u32,
    h: u32,
) -> Option<(u32, u32)> {
    if w > size - 3 || h > size - 3 {
        return None;
    }
    if *x + w + 2 > size {
        *x = 1;
        *y += *row_h + 1;
        *row_h = 0;
    }
    if *y + h + 2 > size {
        return None;
    }
    let pos = (*x, *y);
    *x += w + 1;
    *row_h = (*row_h).max(h);
    Some(pos)
}

// -------------------------------------------------------------------------
// Vertex / instance formats
// -------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct UiInstance {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub color2: [f32; 4],
    pub params: [f32; 4],
}

impl UiInstance {
    /// Plain solid rectangle. Color is straight linear RGBA.
    pub fn rect(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: color,
            params: [0.0; 4],
        }
    }

    pub fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32, color: [f32; 4]) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: color,
            params: [radius, 0.0, 0.0, 0.0],
        }
    }

    /// Rounded outline (ring) of the given border width.
    pub fn border(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        border: f32,
        color: [f32; 4],
    ) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: color,
            params: [radius, border, 0.0, 0.0],
        }
    }

    pub fn gradient_v(x: f32, y: f32, w: f32, h: f32, color: [f32; 4], color2: [f32; 4]) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2,
            params: [0.0, 0.0, 1.0, 0.0],
        }
    }

    /// Soft rounded outer glow / drop shadow around the core rectangle
    /// `(x, y, w, h)`. The falloff extends `feather` pixels outside the core;
    /// the quad is expanded here so the full blurred falloff is rasterized.
    pub fn glow(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: [f32; 4],
        feather: f32,
    ) -> Self {
        let f = feather.max(0.0);
        Self {
            rect: [x - f, y - f, w + 2.0 * f, h + 2.0 * f],
            color,
            color2: color,
            params: [radius, 0.0, 5.0, f],
        }
    }

    /// Filled effect shape (cursor VFX). `edge_fade` is the width in pixels
    /// over which the shape fades out as it approaches the terminal grid
    /// boundary, preventing a hard scissor cut.
    pub fn fx_rounded(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: [f32; 4],
        edge_fade: f32,
    ) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: color,
            params: [radius, 0.0, 6.0, edge_fade.max(0.0)],
        }
    }

    /// Anti-aliased rounded box-drawing corner glyph. The rect is the whole
    /// cell; `sx`/`sy` select which quadrant the arc bends toward.
    pub fn box_corner(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sx: f32,
        sy: f32,
        radius: f32,
        thickness: f32,
        color: [f32; 4],
    ) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: [sx, sy, radius, thickness],
            params: [0.0, 0.0, 8.0, 0.0],
        }
    }

    /// Anti-aliased sine-wave underline (shader mode 9). `y_center` is the
    /// wave's vertical centre line; phase advances continuously in window
    /// coordinates so adjacent cells join seamlessly.
    #[allow(clippy::too_many_arguments)]
    pub fn wavy_underline(
        x: f32,
        y_center: f32,
        w: f32,
        thickness: f32,
        amplitude: f32,
        period: f32,
        color: [f32; 4],
    ) -> Self {
        let thickness = thickness.max(0.5);
        let amplitude = amplitude.max(0.0);
        let period = period.max(1.0);
        let pad = 1.0;
        let top = y_center - amplitude - thickness * 0.5 - pad;
        let h = 2.0 * amplitude + thickness + pad * 2.0;
        Self {
            rect: [x, top, w.max(0.01), h],
            color,
            color2: color,
            params: [thickness, amplitude, 9.0, period],
        }
    }

    /// Rounded outline effect shape (rings / particles) with a
    /// soft fade at the terminal grid boundary.
    pub fn fx_border(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        border: f32,
        color: [f32; 4],
        edge_fade: f32,
    ) -> Self {
        Self {
            rect: [x, y, w, h],
            color,
            color2: color,
            params: [radius, border, 7.0, edge_fade.max(0.0)],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GlyphInstance {
    pub rect: [f32; 4],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub flags: [f32; 4],
}

/// One cursor quad (or ghost afterimage) with four pixel-space corners.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CursorInstance {
    pub p0: [f32; 2],
    pub p1: [f32; 2],
    pub p2: [f32; 2],
    pub p3: [f32; 2],
    pub color: [f32; 4],
}

impl CursorInstance {
    pub fn new(corners: [[f32; 2]; 4], color: [f32; 4]) -> Self {
        Self {
            p0: corners[0],
            p1: corners[1],
            p2: corners[2],
            p3: corners[3],
            color,
        }
    }
}

/// One textured image quad for a frame (image data shared with the terminal).
#[derive(Clone)]
pub struct ImageDraw {
    pub image: Arc<ImageData>,
    /// Destination rect: x, y, width, height in physical pixels.
    pub rect: [f32; 4],
    /// Source UV rectangle: u0, v0, u1, v1.
    pub uv: [f32; 4],
    pub alpha: f32,
}

/// Full-window terminal background (image/video frame or GLSL shader).
#[derive(Clone)]
pub struct BackgroundDraw {
    pub image: Option<Arc<ImageData>>,
    pub shader: Option<ShaderDraw>,
    /// Destination rect in physical pixels (may extend past the window while zoomed).
    pub rect: [f32; 4],
    /// Source UV rectangle.
    pub uv: [f32; 4],
    pub alpha: f32,
    pub tile: bool,
    pub dim: f32,
    /// Blur radius in source texture pixels.
    pub blur: f32,
}

/// One animated custom GLSL shader placement for a frame.
#[derive(Clone)]
pub struct ShaderDraw {
    pub uid: u64,
    pub compiled: Arc<CompiledShader>,
    pub rect: [f32; 4],
    pub time: f32,
    pub frame: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ImageVertex {
    rect: [f32; 4],
    uv: [f32; 4],
    params: [f32; 4],
}

const IMAGE_ATTRS: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];

const UI_ATTRS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
const GLYPH_ATTRS: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
const CURSOR_ATTRS: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x2, 4 => Float32x4
];

/// One frame of GPU draw lists. All coordinates are physical pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct CubeVertex {
    /// Homogeneous clip-space position (xy already multiplied by w); the
    /// rasterizer divides by w which also gives perspective-correct UVs.
    pub clip: [f32; 4],
    pub uv: [f32; 2],
    pub tint: [f32; 4],
    /// x = selected, y = alpha, z = header height, w = chrome strength.
    pub params: [f32; 4],
    pub shape: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct CubeFaceDraw {
    /// Live preview texture key (tab id).
    pub key: u64,
    /// Homogeneous clip-space quad corners: TL, TR, BR, BL.
    pub clip: [[f32; 4]; 4],
    /// Per-corner lighting tint (linear RGB multiplier; alpha = 1).
    pub tint: [[f32; 4]; 4],
    pub selected: f32,
    pub alpha: f32,
    /// Height of the title strip in face UV coordinates.
    pub header_h: f32,
    /// 1.0 = cube face chrome (header, border, AO); 0.0 = plain tab content.
    pub chrome: f32,
    /// Rounded-card shape: x = corner radius px (0 = regular cube face),
    /// y/z = card width/height px, w = border scale.
    pub shape: [f32; 4],
}

impl Frame {
    /// Reset per-frame state and clear all buffers, keeping their allocated
    /// capacities so continuous animations can reuse the same Frame.
    pub fn clear(&mut self) {
        self.clear = [0.0; 4];
        self.background = None;
        self.background_text_scale = 1.0;
        self.background_text_alpha = 1.0;
        self.scissor = [0; 4];
        self.ui_full.clear();
        self.ui_bg.clear();
        self.images_under.clear();
        self.glyphs.clear();
        self.glyphs_shadow.clear();
        self.images.clear();
        self.overlay_images.clear();
        self.shaders.clear();
        self.cursor.clear();
        self.term_fg.clear();
        self.ui_fg.clear();
        self.glyphs_ui.clear();
        self.cube_blur = 0.0;
        self.cube_ui_bg.clear();
        self.cube_faces.clear();
        self.cube_cursor.clear();
        self.cube_ui.clear();
        self.cube_glyphs.clear();
        self.anti_alias = false;
        self.taa = false;
        self.taa_reset = false;
    }
}

#[derive(Default)]
pub struct Frame {
    /// Linear premultiplied RGBA used to clear the scene target.
    pub clear: [f32; 4],
    /// Optional full-window background (image/video or GLSL shader).
    pub background: Option<BackgroundDraw>,
    /// Scale applied to terminal foreground content during the entry
    /// animation (1.0 = normal; < 1 scales the terminal text up-to-size).
    pub background_text_scale: f32,
    /// Fade-in alpha for terminal foreground content / background during the
    /// entry animation (1.0 = fully visible).
    pub background_text_alpha: f32,
    /// Terminal grid clip rectangle: x, y, width, height.
    pub scissor: [u32; 4],
    /// Full-window elements (background gradient).
    pub ui_full: Vec<UiInstance>,
    /// Cell backgrounds, selection/search highlights, glow and cursor trail.
    pub ui_bg: Vec<UiInstance>,
    /// Images with negative z-index, drawn below text.
    pub images_under: Vec<ImageDraw>,
    /// Terminal glyphs.
    pub glyphs: Vec<GlyphInstance>,
    /// Text shadow glyphs (drawn before the main glyphs).
    pub glyphs_shadow: Vec<GlyphInstance>,
    /// Images with z-index >= 0, drawn above text and below cursor/overlays.
    pub images: Vec<ImageDraw>,
    /// Extension-composited images, drawn above terminal text/cursor and
    /// below rsko's generic UI overlays. Clipped to the terminal grid scissor.
    pub overlay_images: Vec<ImageDraw>,
    /// Custom GLSL shader rectangles (above images, below cursor/overlays).
    pub shaders: Vec<ShaderDraw>,
    /// Cursor quads (Neovide-style four-corner spring shape) and optional
    /// afterimage ghosts, drawn after terminal text and before overlays.
    pub cursor: Vec<CursorInstance>,
    /// Terminal foreground decorations (procedural block/box glyphs, SGR
    /// underlines/strike/overline, hovered link underline, cursor VFX), drawn
    /// after the cursor but below extension overlay images (nested WM windows).
    pub term_fg: Vec<UiInstance>,
    /// rsko UI overlays (search bar, IME preedit, menus, scrollbar, panel
    /// backgrounds and borders), drawn above extension overlay images.
    pub ui_fg: Vec<UiInstance>,
    /// Overlay / UI text (find bar, menu, preedit).
    pub glyphs_ui: Vec<GlyphInstance>,
    /// Cube switcher background blur/dim amount in [0, 1].
    pub cube_blur: f32,
    /// Cube face shadows drawn before textured faces.
    pub cube_ui_bg: Vec<UiInstance>,
    /// Live textured cube faces.
    pub cube_faces: Vec<CubeFaceDraw>,
    /// Projected quads (close button backgrounds etc.) drawn after faces.
    pub cube_cursor: Vec<CursorInstance>,
    /// Cube buttons/borders drawn above faces.
    pub cube_ui: Vec<UiInstance>,
    /// Cube labels/hints drawn above faces.
    pub cube_glyphs: Vec<GlyphInstance>,
    /// Apply anti-aliasing to the final scene target (cube / tab-content rotation).
    pub anti_alias: bool,
    /// Use temporal accumulation (TAA) instead of FXAA (settled cube frames).
    pub taa: bool,
    /// Discard previous TAA history before resolving this frame.
    pub taa_reset: bool,
}

// -------------------------------------------------------------------------
// Glyph atlas
// -------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: u32,
    glyph_id: u32,
    synth_bold: bool,
    synth_italic: bool,
}

#[derive(Clone, Copy, Debug)]
struct CachedGlyph {
    uv: [f32; 4],
    width: f32,
    height: f32,
    left: f32,
    top: f32,
    is_color: bool,
    empty: bool,
}

impl CachedGlyph {
    fn empty() -> Self {
        Self {
            uv: [0.0; 4],
            width: 0.0,
            height: 0.0,
            left: 0.0,
            top: 0.0,
            is_color: false,
            empty: true,
        }
    }
}

struct DynamicBuffer {
    label: &'static str,
    buffer: Option<wgpu::Buffer>,
    capacity: u64,
    len: u32,
}

impl DynamicBuffer {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            buffer: None,
            capacity: 0,
            len: 0,
        }
    }

    fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[T]) {
        if data.is_empty() {
            self.len = 0;
            return;
        }
        let bytes: &[u8] = bytemuck::cast_slice(data);
        if self.capacity < bytes.len() as u64 {
            let cap = (bytes.len() as u64).next_power_of_two().max(4096);
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: cap,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.capacity = cap;
        }
        queue.write_buffer(self.buffer.as_ref().unwrap(), 0, bytes);
        self.len = data.len() as u32;
    }
}

// -------------------------------------------------------------------------
// Renderer
// -------------------------------------------------------------------------

struct GpuImage {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    bytes: usize,
}

struct PreviewTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

struct ShaderTarget {
    _texture: wgpu::Texture,
    raw_view: wgpu::TextureView,
    comp_group: wgpu::BindGroup,
    size: (u32, u32),
}

#[derive(Clone, Copy)]
enum BgSource {
    Image(u64),
    Shader(u64),
}

struct FgTarget {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    size: (u32, u32),
}

struct GpuUserUniform {
    buffer_idx: usize,
    size: u32,
    fields: Vec<UniformField>,
}

struct GpuShader {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    _dynamic_layout: Option<wgpu::BindGroupLayout>,
    _vertex_module: Option<wgpu::ShaderModule>,
    _user_buffers: Vec<wgpu::Buffer>,
    user_uniforms: Vec<GpuUserUniform>,
    _user_textures: Vec<wgpu::Texture>,
    _user_views: Vec<wgpu::TextureView>,
    _user_samplers: Vec<wgpu::Sampler>,
    target: Option<ShaderTarget>,
}

fn storage_format_to_wgpu(f: naga::StorageFormat) -> wgpu::TextureFormat {
    use naga::StorageFormat as S;
    use wgpu::TextureFormat as T;
    match f {
        S::R8Unorm => T::R8Unorm,
        S::R8Snorm => T::R8Snorm,
        S::R8Uint => T::R8Uint,
        S::R8Sint => T::R8Sint,
        S::R16Uint => T::R16Uint,
        S::R16Sint => T::R16Sint,
        S::R16Float => T::R16Float,
        S::Rg8Unorm => T::Rg8Unorm,
        S::Rg8Snorm => T::Rg8Snorm,
        S::Rg8Uint => T::Rg8Uint,
        S::Rg8Sint => T::Rg8Sint,
        S::R32Uint => T::R32Uint,
        S::R32Sint => T::R32Sint,
        S::R32Float => T::R32Float,
        S::Rg16Uint => T::Rg16Uint,
        S::Rg16Sint => T::Rg16Sint,
        S::Rg16Float => T::Rg16Float,
        S::Rgba8Unorm => T::Rgba8Unorm,
        S::Rgba8Snorm => T::Rgba8Snorm,
        S::Rgba8Uint => T::Rgba8Uint,
        S::Rgba8Sint => T::Rgba8Sint,
        S::Bgra8Unorm => T::Bgra8Unorm,
        S::Rgb10a2Uint => T::Rgb10a2Uint,
        S::Rgb10a2Unorm => T::Rgb10a2Unorm,
        S::Rg11b10Ufloat => T::Rg11b10Ufloat,
        S::R64Uint => T::R64Uint,
        S::Rg32Uint => T::Rg32Uint,
        S::Rg32Sint => T::Rg32Sint,
        S::Rg32Float => T::Rg32Float,
        S::Rgba16Uint => T::Rgba16Uint,
        S::Rgba16Sint => T::Rgba16Sint,
        S::Rgba16Float => T::Rgba16Float,
        S::Rgba32Uint => T::Rgba32Uint,
        S::Rgba32Sint => T::Rgba32Sint,
        S::Rgba32Float => T::Rgba32Float,
        S::R16Unorm => T::R16Unorm,
        S::R16Snorm => T::R16Snorm,
        S::Rg16Unorm => T::Rg16Unorm,
        S::Rg16Snorm => T::Rg16Snorm,
        S::Rgba16Unorm => T::Rgba16Unorm,
        S::Rgba16Snorm => T::Rgba16Snorm,
    }
}

fn image_view_dim(dim: naga::ImageDimension, arrayed: bool) -> wgpu::TextureViewDimension {
    use naga::ImageDimension as D;
    use wgpu::TextureViewDimension as V;
    match (dim, arrayed) {
        (D::D1, _) => V::D1,
        (D::D2, false) => V::D2,
        (D::D2, true) => V::D2Array,
        (D::D3, _) => V::D3,
        (D::Cube, false) => V::Cube,
        (D::Cube, true) => V::CubeArray,
    }
}

fn storage_access_to_wgpu(access: naga::StorageAccess) -> wgpu::StorageTextureAccess {
    let load = access.contains(naga::StorageAccess::LOAD);
    let store = access.contains(naga::StorageAccess::STORE);
    match (load, store) {
        (true, false) => wgpu::StorageTextureAccess::ReadOnly,
        (false, _) => wgpu::StorageTextureAccess::WriteOnly,
        (true, true) => wgpu::StorageTextureAccess::ReadWrite,
    }
}

fn binding_layout_entry(binding: u32, res: &ShaderResource) -> wgpu::BindGroupLayoutEntry {
    let visibility = wgpu::ShaderStages::FRAGMENT;
    match res {
        ShaderResource::Uniform { .. } => wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        ShaderResource::Storage { read_only, .. } => wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage {
                    read_only: *read_only,
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        ShaderResource::Texture {
            dim,
            arrayed,
            class,
        } => {
            let view_dimension = image_view_dim(*dim, *arrayed);
            let ty = match class {
                naga::ImageClass::Sampled { kind, multi } => {
                    let sample_type = match kind {
                        naga::ScalarKind::Float => {
                            wgpu::TextureSampleType::Float { filterable: true }
                        }
                        naga::ScalarKind::Sint => wgpu::TextureSampleType::Sint,
                        naga::ScalarKind::Uint => wgpu::TextureSampleType::Uint,
                        naga::ScalarKind::Bool
                        | naga::ScalarKind::AbstractFloat
                        | naga::ScalarKind::AbstractInt => {
                            wgpu::TextureSampleType::Float { filterable: false }
                        }
                    };
                    wgpu::BindingType::Texture {
                        sample_type,
                        view_dimension,
                        multisampled: *multi,
                    }
                }
                naga::ImageClass::Depth { multi } => wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension,
                    multisampled: *multi,
                },
                naga::ImageClass::Storage { format, access } => wgpu::BindingType::StorageTexture {
                    access: storage_access_to_wgpu(*access),
                    view_dimension,
                    format: storage_format_to_wgpu(*format),
                },
                naga::ImageClass::External => wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension,
                    multisampled: false,
                },
            };
            wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty,
                count: None,
            }
        }
        ShaderResource::Sampler { comparison } => wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Sampler(if *comparison {
                wgpu::SamplerBindingType::Comparison
            } else {
                wgpu::SamplerBindingType::Filtering
            }),
            count: None,
        },
    }
}

fn write_user_uniform(
    bytes: &mut [u8],
    field: &UniformField,
    w: f32,
    h: f32,
    time: f32,
    frame: f32,
) {
    let (components, is_int, vals): (u8, bool, [f32; 4]) = match field.kind {
        UniformFieldKind::Time { components, int } => {
            (components, int, [time, frame, 1.0 / 60.0, 0.0])
        }
        UniformFieldKind::Resolution { components, int } => (components, int, [w, h, 1.0, 0.0]),
        UniformFieldKind::Frame { components, int } => {
            (components, int, [frame, frame, frame, frame])
        }
        UniformFieldKind::Rect { components, int } => {
            let v = if components <= 2 {
                [w, h, 0.0, 0.0]
            } else {
                [0.0, 0.0, w, h]
            };
            (components, int, v)
        }
    };
    let base = field.offset as usize;
    for i in 0..components.min(4) as usize {
        let off = base + i * 4;
        if off + 4 > bytes.len() {
            break;
        }
        if is_int {
            let v = vals[i] as i32;
            bytes[off..off + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            bytes[off..off + 4].copy_from_slice(&vals[i].to_le_bytes());
        }
    }
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    adapter_name: String,
    backend: String,

    transparent: bool,
    encode_srgb: bool,
    size: (u32, u32),

    // Pipelines & layouts
    ui_pipeline: wgpu::RenderPipeline,
    glyph_pipeline: wgpu::RenderPipeline,
    cursor_pipeline: wgpu::RenderPipeline,
    image_pipeline: wgpu::RenderPipeline,
    fg_comp_pipeline: wgpu::RenderPipeline,
    blit_pipeline: wgpu::RenderPipeline,
    preview_blit_pipeline: wgpu::RenderPipeline,
    fxaa_pipeline: wgpu::RenderPipeline,
    fxaa_layout: wgpu::BindGroupLayout,
    taa_pipeline: wgpu::RenderPipeline,
    taa_layout: wgpu::BindGroupLayout,
    taa_params_buffer: wgpu::Buffer,
    cube_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    blur_layout: wgpu::BindGroupLayout,
    blur_sampler: wgpu::Sampler,
    blur_h_params: wgpu::Buffer,
    blur_v_params: wgpu::Buffer,

    screen_buffer: wgpu::Buffer,
    screen_bind_group: wgpu::BindGroup,
    atlas_layout: wgpu::BindGroupLayout,
    blit_params_buffer: wgpu::Buffer,
    preview_blit_layout: wgpu::BindGroupLayout,
    blit_layout: wgpu::BindGroupLayout,

    // Scene target (recreated on resize)
    scene_view: wgpu::TextureView,
    blit_bind_group: wgpu::BindGroup,
    blit_aa_bind_group: Option<wgpu::BindGroup>,
    preview_blit_bind_group: wgpu::BindGroup,
    fxaa_bind_group: wgpu::BindGroup,
    taa_bind_group: Option<wgpu::BindGroup>,
    taa_history_texture: Option<wgpu::Texture>,
    taa_history_view: Option<wgpu::TextureView>,
    taa_history_valid: bool,
    blur_temp_texture: Option<wgpu::Texture>,
    blur_temp_view: Option<wgpu::TextureView>,
    blur_h_bind: Option<wgpu::BindGroup>,
    blur_v_bind: Option<wgpu::BindGroup>,
    preview_targets: HashMap<u64, PreviewTarget>,
    fg_target: Option<FgTarget>,

    // Frame vertex buffers
    buf_ui_full: DynamicBuffer,
    buf_ui_bg: DynamicBuffer,
    buf_ui_fg: DynamicBuffer,
    buf_glyphs: DynamicBuffer,
    buf_glyphs_shadow: DynamicBuffer,
    buf_glyphs_ui: DynamicBuffer,
    buf_cursor: DynamicBuffer,
    buf_term_fg: DynamicBuffer,
    buf_images_under: DynamicBuffer,
    buf_images: DynamicBuffer,
    buf_images_overlay: DynamicBuffer,
    buf_background: DynamicBuffer,
    buf_fg_comp: DynamicBuffer,
    buf_shader_comp: DynamicBuffer,
    buf_cube: DynamicBuffer,
    buf_cube_cursor: DynamicBuffer,
    buf_cube_ui_bg: DynamicBuffer,
    buf_cube_ui: DynamicBuffer,
    buf_cube_glyphs: DynamicBuffer,
    image_sampler: wgpu::Sampler,
    image_cache: HashMap<u64, GpuImage>,
    image_cache_bytes: usize,
    /// Source images uploaded by extensions (keyed by extension image id).
    extension_images: HashMap<u64, Arc<ImageData>>,
    shader_quad: wgpu::ShaderModule,
    shader_layout: wgpu::BindGroupLayout,
    shader_cache: HashMap<u64, GpuShader>,
    shader_failed: HashSet<u64>,

    // Glyph atlas
    atlas_sampler: wgpu::Sampler,
    atlas_texture: wgpu::Texture,
    atlas_bind_group: wgpu::BindGroup,
    atlas_size: u32,
    atlas_cache: HashMap<GlyphKey, CachedGlyph>,
    atlas_x: u32,
    atlas_y: u32,
    atlas_row_h: u32,
    atlas_overflowed: bool,
}

fn create_atlas(
    device: &wgpu::Device,
    size: u32,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rsko glyph atlas"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rsko atlas bind group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (texture, bind_group)
}

/// Whether the Windows build should use the DX12 DirectComposition
/// presentation path (required for transparent windows and DWM backdrops).
#[cfg(target_os = "windows")]
pub fn uses_direct_composition() -> bool {
    if let Ok(v) = std::env::var("WGPU_BACKEND") {
        let lower = v.to_ascii_lowercase();
        return lower.split(',').any(|p| p.trim() == "dx12");
    }
    if let Ok(v) = std::env::var("WGPU_DX12_PRESENTATION_SYSTEM") {
        let lower = v.to_ascii_lowercase();
        return lower != "dxgifromhwnd" && lower != "hwnd";
    }
    true
}

impl Renderer {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(
        window: Arc<Window>,
        transparent_requested: bool,
        power_preference: &str,
    ) -> Result<Self> {
        pollster::block_on(Self::new_async(
            window,
            transparent_requested,
            power_preference,
        ))
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub async fn new_async(
        window: Arc<Window>,
        transparent_requested: bool,
        power_preference: &str,
    ) -> Result<Self> {
        // Probe one backend at a time. Creating a single wgpu instance with
        // Vulkan|GL initializes EGL/Mesa (loading libLLVM, gallium, ...) even
        // when Vulkan is used, which costs tens of MiB of resident memory and
        // slows startup. Environment overrides are respected as-is.
        #[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
        let auto_backends = [
            wgpu::Backends::DX12,
            wgpu::Backends::VULKAN,
            wgpu::Backends::GL,
        ];
        #[cfg(all(not(target_arch = "wasm32"), not(target_os = "windows")))]
        let auto_backends = [wgpu::Backends::VULKAN, wgpu::Backends::GL];
        #[cfg(target_arch = "wasm32")]
        let candidates: Vec<wgpu::Backends> = vec![wgpu::Backends::BROWSER_WEBGPU];
        #[cfg(not(target_arch = "wasm32"))]
        let candidates: Vec<wgpu::Backends> = match wgpu::Backends::from_env() {
            Some(backends) => vec![backends],
            None => auto_backends.to_vec(),
        };

        let pref = match power_preference {
            "low" | "low_power" => wgpu::PowerPreference::LowPower,
            "none" | "auto" => wgpu::PowerPreference::None,
            _ => wgpu::PowerPreference::HighPerformance,
        };
        // Try the requested preference, then progressively more compatible options.
        let prefs = [
            pref,
            wgpu::PowerPreference::HighPerformance,
            wgpu::PowerPreference::LowPower,
            wgpu::PowerPreference::None,
        ];
        let mut selected: Option<(wgpu::Surface<'static>, wgpu::Adapter)> = None;
        let mut last_err: Option<String> = None;
        for backends in candidates {
            #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
            let mut backend_options = wgpu::BackendOptions::from_env_or_default();
            #[cfg(target_os = "windows")]
            if uses_direct_composition() {
                backend_options.dx12.presentation_system =
                    wgpu_types::Dx12SwapchainKind::DxgiFromVisual;
            }
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends,
                backend_options,
                ..Default::default()
            });
            let surface = match instance.create_surface(window.clone()) {
                Ok(surface) => surface,
                Err(err) => {
                    last_err = Some(format!("{backends:?} surface: {err}"));
                    continue;
                }
            };
            'adapter: for p in prefs {
                for force_fallback in [false, true] {
                    match instance
                        .request_adapter(&wgpu::RequestAdapterOptions {
                            power_preference: p,
                            compatible_surface: Some(&surface),
                            force_fallback_adapter: force_fallback,
                        })
                        .await
                    {
                        Ok(adapter) => {
                            log::debug!("wgpu backend {:?}: {adapter:?}", backends);
                            selected = Some((surface, adapter));
                            break 'adapter;
                        }
                        Err(err) => last_err = Some(err.to_string()),
                    }
                }
            }
            if selected.is_some() {
                break;
            }
            log::debug!("wgpu backend {backends:?} unavailable");
        }
        let (surface, adapter) = selected.ok_or_else(|| {
            anyhow!(
                "no compatible GPU adapter found ({})",
                last_err.unwrap_or_else(|| "no details".into())
            )
        })?;
        let info = adapter.get_info();
        log::info!(
            "GPU: {} ({:?}, {} backend, driver {})",
            info.name,
            info.device_type,
            info.backend,
            info.driver_info
        );
        let adapter_name = info.name.clone();
        let backend = format!("{:?}", info.backend);

        // Request optional features that expand custom GLSL shader coverage
        // (read-only/read-write storage textures, cube arrays, 16-bit norm
        // storage formats) when the adapter supports them.
        let adapter_features = adapter.features();
        let mut required_features = wgpu::Features::empty();
        for f in [
            wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES,
            wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
        ] {
            if adapter_features.contains(f) {
                required_features |= f;
            }
        }
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("rsko device"),
                required_features,
                // The Vulkan backend defaults to 128 MiB device-memory suballocation
                // chunks. A terminal maps only a few MiB of textures/buffers, so
                // prefer the low-memory allocator (8 MiB chunks) instead.
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            })
            .await
            .context("failed to create wgpu device")?;

        let caps = surface.get_capabilities(&adapter);
        // Prefer an sRGB-less surface: our final blit pass encodes sRGB itself,
        // which lets the whole scene blend in linear light in an HDR target.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .unwrap_or(caps.formats[0]);
        let encode_srgb = !format.is_srgb();

        let (alpha_mode, transparent) = if transparent_requested
            && caps
                .alpha_modes
                .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            (wgpu::CompositeAlphaMode::PreMultiplied, true)
        } else {
            (wgpu::CompositeAlphaMode::Auto, false)
        };
        if transparent_requested && !transparent {
            log::warn!("transparent windows are not supported by this surface; using opacity 1.0");
        }

        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        // ---- Shaders & layouts ------------------------------------------
        let ui_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko ui shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/ui.wgsl").into()),
        });
        let glyph_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko glyph shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/glyph.wgsl").into()),
        });
        let cursor_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko cursor shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/cursor.wgsl").into()),
        });
        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko image shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/image.wgsl").into()),
        });
        let fg_comp_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko fg composite shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/fg_comp.wgsl").into()),
        });
        let shader_quad = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko custom shader quad"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/shader_quad.wgsl").into()),
        });
        let shader_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko custom shader layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko blit shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/blit.wgsl").into()),
        });

        let screen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko screen layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko atlas layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let ui_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rsko ui pipeline layout"),
            bind_group_layouts: &[&screen_layout],
            push_constant_ranges: &[],
        });
        let glyph_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rsko glyph pipeline layout"),
                bind_group_layouts: &[&screen_layout, &atlas_layout],
                push_constant_ranges: &[],
            });

        let premul_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let scene_target = Some(wgpu::ColorTargetState {
            format: SCENE_FORMAT,
            blend: Some(premul_blend),
            write_mask: wgpu::ColorWrites::ALL,
        });

        let ui_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko ui pipeline"),
            layout: Some(&ui_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &ui_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<UiInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &UI_ATTRS,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &ui_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[scene_target.clone()],
            }),
            multiview: None,
            cache: None,
        });

        let glyph_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko glyph pipeline"),
            layout: Some(&glyph_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &glyph_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GlyphInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &GLYPH_ATTRS,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &glyph_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[scene_target.clone()],
            }),
            multiview: None,
            cache: None,
        });

        let cursor_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko cursor pipeline"),
            layout: Some(&ui_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &cursor_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<CursorInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &CURSOR_ATTRS,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cursor_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[scene_target],
            }),
            multiview: None,
            cache: None,
        });

        let image_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko image pipeline"),
            layout: Some(&glyph_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &IMAGE_ATTRS,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: Some(premul_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let fg_comp_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko fg composite pipeline"),
            layout: Some(&glyph_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &fg_comp_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &IMAGE_ATTRS,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fg_comp_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: Some(premul_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko blit layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rsko blit pipeline layout"),
            bind_group_layouts: &[&blit_layout],
            push_constant_ranges: &[],
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko blit pipeline"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let preview_blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko preview blit shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/preview_blit.wgsl").into()),
        });
        let preview_blit_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("rsko preview blit layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let preview_blit_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rsko preview blit pipeline layout"),
                bind_group_layouts: &[&preview_blit_layout],
                push_constant_ranges: &[],
            });
        let preview_blit_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("rsko preview blit pipeline"),
                layout: Some(&preview_blit_pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &preview_blit_shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &preview_blit_shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: PREVIEW_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            });

        let fxaa_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko fxaa shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/fxaa.wgsl").into()),
        });
        let fxaa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko fxaa layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let fxaa_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rsko fxaa pipeline layout"),
            bind_group_layouts: &[&fxaa_layout],
            push_constant_ranges: &[],
        });
        let fxaa_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko fxaa pipeline"),
            layout: Some(&fxaa_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &fxaa_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &fxaa_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        let taa_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko taa shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/taa.wgsl").into()),
        });
        let taa_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko taa layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let taa_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rsko taa pipeline layout"),
            bind_group_layouts: &[&taa_layout],
            push_constant_ranges: &[],
        });
        let taa_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko taa pipeline"),
            layout: Some(&taa_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &taa_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &taa_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
        let taa_params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rsko taa params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko blur shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/blur.wgsl").into()),
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rsko blur layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blur_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rsko blur pipeline layout"),
            bind_group_layouts: &[&blur_layout],
            push_constant_ranges: &[],
        });
        let blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko blur pipeline"),
            layout: Some(&blur_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blur_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &blur_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });
        let blur_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rsko blur sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blur_h_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rsko blur h params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let blur_v_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rsko blur v params"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let cube_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rsko cube shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/cube.wgsl").into()),
        });
        let cube_attrs = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x2,
            2 => Float32x4,
            3 => Float32x4,
            4 => Float32x4
        ];
        let cube_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rsko cube pipeline"),
            layout: Some(&glyph_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &cube_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<CubeVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &cube_attrs,
                }],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &cube_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: Some(premul_blend),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        // ---- Uniforms ---------------------------------------------------
        let screen_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rsko screen uniform"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &screen_buffer,
            0,
            bytemuck::cast_slice(&[
                width as f32,
                height as f32,
                0.0f32,
                0.0f32,
                0.0f32,
                0.0f32,
                width as f32,
                height as f32,
            ]),
        );
        let screen_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko screen bind group"),
            layout: &screen_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: screen_buffer.as_entire_binding(),
            }],
        });
        let blit_params_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("rsko blit params"),
            contents: bytemuck::cast_slice(&[
                width as f32,
                height as f32,
                if encode_srgb { 1.0f32 } else { 0.0 },
                if transparent { 1.0f32 } else { 0.0 },
            ]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        // ---- Glyph atlas ------------------------------------------------
        let atlas_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rsko atlas sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rsko image sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (atlas_texture, atlas_bind_group) =
            create_atlas(&device, ATLAS_INITIAL_SIZE, &atlas_layout, &atlas_sampler);

        let mut renderer = Self {
            surface,
            device,
            queue,
            config,
            adapter_name,
            backend,
            transparent,
            encode_srgb,
            size: (width, height),
            ui_pipeline,
            glyph_pipeline,
            cursor_pipeline,
            image_pipeline,
            fg_comp_pipeline,
            blit_pipeline,
            preview_blit_pipeline,
            fxaa_pipeline,
            fxaa_layout,
            taa_pipeline,
            taa_layout,
            taa_params_buffer,
            cube_pipeline,
            blur_pipeline,
            blur_layout,
            blur_sampler,
            blur_h_params,
            blur_v_params,
            screen_buffer,
            screen_bind_group,
            atlas_layout,
            blit_params_buffer,
            preview_blit_layout,
            blit_layout,
            scene_view: atlas_texture.create_view(&wgpu::TextureViewDescriptor::default()), // replaced immediately below
            blit_bind_group: atlas_bind_group.clone(), // replaced immediately below
            blit_aa_bind_group: None,
            preview_blit_bind_group: atlas_bind_group.clone(), // replaced immediately below
            fxaa_bind_group: atlas_bind_group.clone(),         // replaced immediately below
            taa_bind_group: None,
            taa_history_texture: None,
            taa_history_view: None,
            taa_history_valid: false,
            blur_temp_texture: None,
            blur_temp_view: None,
            blur_h_bind: None,
            blur_v_bind: None,
            preview_targets: HashMap::new(),
            fg_target: None,
            buf_ui_full: DynamicBuffer::new("rsko ui full"),
            buf_ui_bg: DynamicBuffer::new("rsko ui bg"),
            buf_ui_fg: DynamicBuffer::new("rsko ui fg"),
            buf_glyphs: DynamicBuffer::new("rsko glyphs"),
            buf_glyphs_shadow: DynamicBuffer::new("rsko glyphs shadow"),
            buf_glyphs_ui: DynamicBuffer::new("rsko glyphs ui"),
            buf_cursor: DynamicBuffer::new("rsko cursor"),
            buf_term_fg: DynamicBuffer::new("rsko term fg"),
            buf_images_under: DynamicBuffer::new("rsko images under"),
            buf_images: DynamicBuffer::new("rsko images"),
            buf_images_overlay: DynamicBuffer::new("rsko images overlay"),
            buf_background: DynamicBuffer::new("rsko background"),
            buf_fg_comp: DynamicBuffer::new("rsko fg composite"),
            buf_shader_comp: DynamicBuffer::new("rsko shader comp"),
            buf_cube: DynamicBuffer::new("rsko cube faces"),
            buf_cube_cursor: DynamicBuffer::new("rsko cube cursor"),
            buf_cube_ui_bg: DynamicBuffer::new("rsko cube ui bg"),
            buf_cube_ui: DynamicBuffer::new("rsko cube ui"),
            buf_cube_glyphs: DynamicBuffer::new("rsko cube glyphs"),
            image_sampler,
            image_cache: HashMap::new(),
            image_cache_bytes: 0,
            extension_images: HashMap::new(),
            shader_quad,
            shader_layout,
            shader_cache: HashMap::new(),
            shader_failed: HashSet::new(),
            atlas_sampler,
            atlas_texture,
            atlas_bind_group,
            atlas_size: ATLAS_INITIAL_SIZE,
            atlas_cache: HashMap::new(),
            atlas_x: 1,
            atlas_y: 1,
            atlas_row_h: 0,
            atlas_overflowed: false,
        };
        renderer.recreate_scene_target();
        Ok(renderer)
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn backend_name(&self) -> &str {
        &self.backend
    }

    pub fn is_transparent(&self) -> bool {
        self.transparent
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    fn recreate_scene_target(&mut self) {
        let (w, h) = self.size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko scene target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.scene_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.blit_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko blit bind group"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.blit_params_buffer.as_entire_binding(),
                },
            ],
        });
        self.preview_blit_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko preview blit bind group"),
            layout: &self.preview_blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });

        self.fxaa_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko fxaa bind group"),
            layout: &self.fxaa_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.screen_buffer.as_entire_binding(),
                },
            ],
        });
        // Blur/TAA targets are only needed for the 3D cube overview or tab
        // rotation. Drop them on resize and recreate lazily on first use so an
        // ordinary terminal does not pay ~2x full-window RGBA16F VRAM.
        self.blur_temp_texture = None;
        self.blur_temp_view = None;
        self.blur_h_bind = None;
        self.blur_v_bind = None;
        self.blit_aa_bind_group = None;
        self.taa_history_texture = None;
        self.taa_history_view = None;
        self.taa_bind_group = None;
        self.taa_history_valid = false;
        // Keep old previews around; render_preview recreates each texture at
        // the new size lazily so resizing never stalls rendering every tab.
    }

    fn ensure_blur_temp(&mut self) {
        if self.blur_temp_texture.is_some()
            && self.blur_temp_view.is_some()
            && self.blur_h_bind.is_some()
            && self.blur_v_bind.is_some()
            && self.blit_aa_bind_group.is_some()
        {
            return;
        }
        let (w, h) = self.size;
        let temp = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko blur temp"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let temp_view = temp.create_view(&wgpu::TextureViewDescriptor::default());
        let h_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko blur h bind"),
            layout: &self.blur_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blur_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.blur_h_params.as_entire_binding(),
                },
            ],
        });
        let v_bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko blur v bind"),
            layout: &self.blur_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&temp_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.blur_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.blur_v_params.as_entire_binding(),
                },
            ],
        });
        let blit_aa_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko blit aa bind group"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&temp_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.blit_params_buffer.as_entire_binding(),
                },
            ],
        });
        self.blur_temp_texture = Some(temp);
        self.blur_temp_view = Some(temp_view);
        self.blur_h_bind = Some(h_bind);
        self.blur_v_bind = Some(v_bind);
        self.blit_aa_bind_group = Some(blit_aa_bind_group);
    }

    fn ensure_taa_history(&mut self) {
        if self.taa_history_texture.is_some()
            && self.taa_history_view.is_some()
            && self.taa_bind_group.is_some()
        {
            return;
        }
        let (w, h) = self.size;
        let taa_history = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko taa history"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let taa_history_view = taa_history.create_view(&wgpu::TextureViewDescriptor::default());
        let taa_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko taa bind group"),
            layout: &self.taa_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&taa_history_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.screen_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.taa_params_buffer.as_entire_binding(),
                },
            ],
        });
        self.taa_history_texture = Some(taa_history);
        self.taa_history_view = Some(taa_history_view);
        self.taa_bind_group = Some(taa_bind_group);
        self.taa_history_valid = false;
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == self.size
            && self.config.width == width
            && self.config.height == height
        {
            return;
        }
        self.size = (width, height);
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.queue.write_buffer(
            &self.screen_buffer,
            0,
            bytemuck::cast_slice(&[
                width as f32,
                height as f32,
                0.0f32,
                0.0f32,
                0.0f32,
                0.0f32,
                width as f32,
                height as f32,
            ]),
        );
        self.queue.write_buffer(
            &self.blit_params_buffer,
            0,
            bytemuck::cast_slice(&[
                width as f32,
                height as f32,
                if self.encode_srgb { 1.0f32 } else { 0.0 },
                if self.transparent { 1.0f32 } else { 0.0 },
            ]),
        );
        self.recreate_scene_target();
    }

    /// Clear cached glyphs. Call whenever the font engine is rebuilt (DPI
    /// change, font size change) because face indices/pixel sizes change.
    pub fn clear_atlas(&mut self) {
        self.atlas_cache.clear();
        self.atlas_x = 1;
        self.atlas_y = 1;
        self.atlas_row_h = 0;
        self.atlas_overflowed = false;
    }

    pub fn take_atlas_overflow(&mut self) -> bool {
        std::mem::take(&mut self.atlas_overflowed)
    }

    fn reset_atlas_allocator(&mut self) {
        self.atlas_cache.clear();
        self.atlas_x = 1;
        self.atlas_y = 1;
        self.atlas_row_h = 0;
        self.atlas_overflowed = true;
    }

    fn atlas_alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        atlas_alloc_in(
            self.atlas_size,
            &mut self.atlas_x,
            &mut self.atlas_y,
            &mut self.atlas_row_h,
            w,
            h,
        )
    }

    fn grow_atlas(&mut self) -> bool {
        if self.atlas_size >= ATLAS_MAX_SIZE {
            return false;
        }
        let size = (self.atlas_size * 2).min(ATLAS_MAX_SIZE);
        let (texture, bind_group) =
            create_atlas(&self.device, size, &self.atlas_layout, &self.atlas_sampler);
        self.atlas_texture = texture;
        self.atlas_bind_group = bind_group;
        self.atlas_size = size;
        self.reset_atlas_allocator();
        log::debug!("glyph atlas grown to {size}x{size}");
        true
    }

    fn ensure_glyph(
        &mut self,
        font: &mut FontEngine,
        sel: FontSelection,
        glyph_id: u32,
    ) -> CachedGlyph {
        let key = GlyphKey {
            face: sel.face,
            glyph_id,
            synth_bold: sel.synth_bold,
            synth_italic: sel.synth_italic,
        };
        if let Some(&g) = self.atlas_cache.get(&key) {
            return g;
        }
        let raster = font.rasterize(sel.face, glyph_id, sel.synth_bold, sel.synth_italic);
        if raster.width == 0 || raster.height == 0 {
            let g = CachedGlyph::empty();
            self.atlas_cache.insert(key, g);
            return g;
        }
        let w = raster.width;
        let h = raster.height;
        let (x, y) = match self.atlas_alloc(w, h) {
            Some(p) => p,
            None => {
                // Atlas full: grow to the next size (clearing cached glyphs),
                // or at the maximum size reset and retry once. The current
                // frame may have a few stale glyphs; the app redraws next frame.
                if !self.grow_atlas() {
                    self.reset_atlas_allocator();
                }
                match self.atlas_alloc(w, h) {
                    Some(p) => p,
                    None => return CachedGlyph::empty(),
                }
            }
        };
        // Upload with a 1px transparent border to prevent bleeding under
        // linear filtering. Rows are padded to the 256-byte copy alignment.
        let pw = w + 2;
        let ph = h + 2;
        let glyph_row = w as usize * 4;
        let row_bytes = (pw * 4) as usize;
        let aligned_row = (row_bytes + 255) & !255;
        let mut upload = vec![0u8; aligned_row * ph as usize];
        for row in 0..h as usize {
            let src = &raster.pixels[row * glyph_row..(row + 1) * glyph_row];
            let dst_off = (row + 1) * aligned_row + 4;
            upload[dst_off..dst_off + glyph_row].copy_from_slice(src);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas_texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &upload,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_row as u32),
                rows_per_image: Some(ph),
            },
            wgpu::Extent3d {
                width: pw,
                height: ph,
                depth_or_array_layers: 1,
            },
        );
        let s = self.atlas_size as f32;
        let gx = (x + 1) as f32;
        let gy = (y + 1) as f32;
        let g = CachedGlyph {
            uv: [gx / s, gy / s, (gx + w as f32) / s, (gy + h as f32) / s],
            width: w as f32,
            height: h as f32,
            left: raster.left as f32,
            top: raster.top as f32,
            is_color: raster.is_color,
            empty: false,
        };
        self.atlas_cache.insert(key, g);
        g
    }

    /// Emit one glyph instance at pen position `x` on baseline `baseline_y`.
    /// `color` is straight linear RGBA.
    #[allow(clippy::too_many_arguments)]
    fn push_glyph_flagged(
        &mut self,
        font: &mut FontEngine,
        out: &mut Vec<GlyphInstance>,
        sel: FontSelection,
        glyph_id: u32,
        x: f32,
        baseline_y: f32,
        color: [f32; 4],
        shadow: bool,
    ) {
        if glyph_id == 0 && sel.face != 0 {
            // .notdef is allowed when no glyph exists; render it as tofu.
        }
        let g = self.ensure_glyph(font, sel, glyph_id);
        if g.empty {
            return;
        }
        let gx = x + g.left;
        let gy = baseline_y - g.top;
        out.push(GlyphInstance {
            rect: [gx, gy, g.width, g.height],
            uv: g.uv,
            color,
            flags: [
                if g.is_color { 1.0 } else { 0.0 },
                if shadow { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
        });
    }

    /// Shape and emit a run that uses one face, stretched to `cells` columns.
    /// Returns nothing; positions are relative to `x` / `baseline_y`.
    pub fn push_shaped_run(
        &mut self,
        font: &mut FontEngine,
        out: &mut Vec<GlyphInstance>,
        x: f32,
        baseline_y: f32,
        text: &str,
        cells: usize,
        sel: FontSelection,
        color: [f32; 4],
    ) {
        if text.is_empty() || cells == 0 {
            return;
        }
        self.push_shaped_run_with_shadow(font, out, None, x, baseline_y, text, cells, sel, color);
    }

    /// Shape once and emit the glyphs, optionally also emitting a shadow copy
    /// at `(dx, dy)` with `shadow_color`.
    #[allow(clippy::too_many_arguments)]
    pub fn push_shaped_run_with_shadow(
        &mut self,
        font: &mut FontEngine,
        out: &mut Vec<GlyphInstance>,
        shadow: Option<(&mut Vec<GlyphInstance>, [f32; 4], f32, f32)>,
        x: f32,
        baseline_y: f32,
        text: &str,
        cells: usize,
        sel: FontSelection,
        color: [f32; 4],
    ) {
        if text.is_empty() || cells == 0 {
            return;
        }
        let shaped = font.shape_run(sel.face, text, cells);
        let mut shadow = shadow;
        for g in shaped.iter() {
            self.push_glyph_flagged(
                font,
                out,
                sel,
                g.glyph_id,
                x + g.x,
                baseline_y + g.y,
                color,
                false,
            );
            if let Some((sout, scolor, dx, dy)) = shadow.as_mut() {
                self.push_glyph_flagged(
                    font,
                    sout,
                    sel,
                    g.glyph_id,
                    x + g.x + *dx,
                    baseline_y + g.y + *dy,
                    *scolor,
                    true,
                );
            }
        }
    }

    /// Draw UI text with automatic font fallback. Returns the advance in pixels.
    /// Text is laid out on the cell grid, so CJK characters take two cells.
    pub fn push_ui_text(
        &mut self,
        font: &mut FontEngine,
        out: &mut Vec<GlyphInstance>,
        x: f32,
        baseline_y: f32,
        text: &str,
        color: [f32; 4],
        bold: bool,
        italic: bool,
    ) -> f32 {
        let mut cursor_x = x;
        let mut run_text = String::new();
        let mut run_cells = 0usize;
        let mut run_sel: Option<FontSelection> = None;
        let cell_w = font.cell_w;
        let flush = |renderer: &mut Self,
                     font: &mut FontEngine,
                     out: &mut Vec<GlyphInstance>,
                     cursor_x: &mut f32,
                     run_text: &mut String,
                     run_cells: &mut usize,
                     run_sel: &mut Option<FontSelection>| {
            if let Some(sel) = *run_sel {
                if !run_text.is_empty() && *run_cells > 0 {
                    let cells = *run_cells;
                    renderer.push_shaped_run(
                        font, out, *cursor_x, baseline_y, run_text, cells, sel, color,
                    );
                    *cursor_x += cells as f32 * cell_w;
                }
            }
            run_text.clear();
            *run_cells = 0;
            *run_sel = None;
        };
        for ch in text.chars() {
            let w = crate::term::char_cell_width(ch) as usize;
            let sel = font.select_font(ch, bold, italic);
            match run_sel {
                Some(prev) if prev != sel => {
                    flush(
                        self,
                        font,
                        out,
                        &mut cursor_x,
                        &mut run_text,
                        &mut run_cells,
                        &mut run_sel,
                    );
                    run_sel = Some(sel);
                }
                None => run_sel = Some(sel),
                _ => {}
            }
            run_text.push(ch);
            run_cells += w;
        }
        flush(
            self,
            font,
            out,
            &mut cursor_x,
            &mut run_text,
            &mut run_cells,
            &mut run_sel,
        );
        cursor_x - x
    }

    fn create_gpu_shader(&self, compiled: &CompiledShader) -> Option<GpuShader> {
        #[cfg(not(target_arch = "wasm32"))]
        self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rsko custom shader module"),
                source: wgpu::ShaderSource::Wgsl(compiled.wgsl.as_str().into()),
            });
        let vertex_module = compiled.vertex_wgsl.as_deref().map(|src| {
            self.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("rsko custom shader vertex module"),
                    source: wgpu::ShaderSource::Wgsl(src.into()),
                })
        });
        let dynamic_layout = if compiled.bindings.is_empty() {
            None
        } else {
            let mut entries = Vec::with_capacity(1 + compiled.bindings.len());
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
            for b in &compiled.bindings {
                entries.push(binding_layout_entry(b.binding, &b.resource));
            }
            Some(
                self.device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("rsko custom shader layout"),
                        entries: &entries,
                    }),
            )
        };
        let layout = dynamic_layout.as_ref().unwrap_or(&self.shader_layout);
        let pipeline_layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("rsko custom shader pipeline layout"),
                bind_group_layouts: &[layout],
                push_constant_ranges: &[],
            });

        let uniform = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rsko custom shader uniform"),
            size: 48,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut user_buffers: Vec<wgpu::Buffer> = Vec::new();
        let mut user_uniforms: Vec<GpuUserUniform> = Vec::new();
        let mut user_textures: Vec<wgpu::Texture> = Vec::new();
        let mut user_views: Vec<wgpu::TextureView> = Vec::new();
        let mut user_samplers: Vec<wgpu::Sampler> = Vec::new();
        enum ResRef {
            Buffer(usize),
            Texture(usize),
            Sampler(usize),
        }
        let mut sources: Vec<(u32, ResRef)> = Vec::new();

        for b in &compiled.bindings {
            match &b.resource {
                ShaderResource::Uniform { size, fields } => {
                    let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("rsko custom shader user uniform"),
                        size: *size as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let idx = user_buffers.len();
                    user_uniforms.push(GpuUserUniform {
                        buffer_idx: idx,
                        size: *size,
                        fields: fields.clone(),
                    });
                    user_buffers.push(buf);
                    sources.push((b.binding, ResRef::Buffer(idx)));
                }
                ShaderResource::Storage { size, .. } => {
                    let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("rsko custom shader storage buffer"),
                        size: *size as u64,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    let zeros = vec![0u8; *size as usize];
                    self.queue.write_buffer(&buf, 0, &zeros);
                    let idx = user_buffers.len();
                    user_buffers.push(buf);
                    sources.push((b.binding, ResRef::Buffer(idx)));
                }
                ShaderResource::Texture {
                    dim,
                    arrayed,
                    class,
                } => {
                    let is_storage = matches!(class, naga::ImageClass::Storage { .. });
                    let format = match class {
                        naga::ImageClass::Sampled { kind, .. } => match kind {
                            naga::ScalarKind::Float => wgpu::TextureFormat::Rgba8Unorm,
                            naga::ScalarKind::Sint => wgpu::TextureFormat::Rgba8Sint,
                            naga::ScalarKind::Uint
                            | naga::ScalarKind::Bool
                            | naga::ScalarKind::AbstractFloat
                            | naga::ScalarKind::AbstractInt => wgpu::TextureFormat::Rgba8Uint,
                        },
                        naga::ImageClass::Depth { .. } => wgpu::TextureFormat::Depth32Float,
                        naga::ImageClass::Storage { format, .. } => storage_format_to_wgpu(*format),
                        naga::ImageClass::External => wgpu::TextureFormat::Rgba8Unorm,
                    };
                    let multi = matches!(
                        class,
                        naga::ImageClass::Sampled { multi: true, .. }
                            | naga::ImageClass::Depth { multi: true }
                    );
                    let (width, height, depth) = match dim {
                        naga::ImageDimension::D1 => (64, 1, if *arrayed { 4 } else { 1 }),
                        naga::ImageDimension::D2 => (64, 64, if *arrayed { 4 } else { 1 }),
                        naga::ImageDimension::D3 => (64, 64, 2),
                        naga::ImageDimension::Cube => (64, 64, if *arrayed { 6 } else { 6 }),
                    };
                    let depth = if matches!(dim, naga::ImageDimension::Cube) {
                        6
                    } else {
                        depth
                    };
                    let mut usage =
                        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
                    if is_storage {
                        usage =
                            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_DST;
                    }
                    if multi {
                        usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
                    }
                    let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("rsko custom shader resource texture"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: depth,
                        },
                        mip_level_count: 1,
                        sample_count: if multi { 4 } else { 1 },
                        dimension: match dim {
                            naga::ImageDimension::D1 => wgpu::TextureDimension::D1,
                            naga::ImageDimension::D2 | naga::ImageDimension::Cube => {
                                wgpu::TextureDimension::D2
                            }
                            naga::ImageDimension::D3 => wgpu::TextureDimension::D3,
                        },
                        format,
                        usage,
                        view_formats: &[],
                    });
                    if !is_storage
                        && !multi
                        && matches!(
                            format,
                            wgpu::TextureFormat::Rgba8Unorm
                                | wgpu::TextureFormat::Rgba8Sint
                                | wgpu::TextureFormat::Rgba8Uint
                        )
                    {
                        let fill = if format == wgpu::TextureFormat::Rgba8Sint {
                            127u8
                        } else {
                            255u8
                        };
                        let data = vec![fill; (width * height * depth * 4) as usize];
                        self.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &data,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(width * 4),
                                rows_per_image: Some(height),
                            },
                            wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: depth,
                            },
                        );
                    }
                    let view = texture.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("rsko custom shader resource view"),
                        dimension: Some(image_view_dim(*dim, *arrayed)),
                        ..Default::default()
                    });
                    let idx = user_views.len();
                    user_views.push(view);
                    user_textures.push(texture);
                    sources.push((b.binding, ResRef::Texture(idx)));
                }
                ShaderResource::Sampler { comparison } => {
                    let sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
                        label: Some("rsko custom shader resource sampler"),
                        address_mode_u: wgpu::AddressMode::ClampToEdge,
                        address_mode_v: wgpu::AddressMode::ClampToEdge,
                        address_mode_w: wgpu::AddressMode::ClampToEdge,
                        mag_filter: wgpu::FilterMode::Linear,
                        min_filter: wgpu::FilterMode::Linear,
                        compare: if *comparison {
                            Some(wgpu::CompareFunction::LessEqual)
                        } else {
                            None
                        },
                        ..Default::default()
                    });
                    let idx = user_samplers.len();
                    user_samplers.push(sampler);
                    sources.push((b.binding, ResRef::Sampler(idx)));
                }
            }
        }

        let bind_group = {
            let mut entries: Vec<wgpu::BindGroupEntry> = Vec::new();
            entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            });
            for (binding, src) in &sources {
                let resource = match src {
                    ResRef::Buffer(i) => user_buffers[*i].as_entire_binding(),
                    ResRef::Texture(i) => wgpu::BindingResource::TextureView(&user_views[*i]),
                    ResRef::Sampler(i) => wgpu::BindingResource::Sampler(&user_samplers[*i]),
                };
                entries.push(wgpu::BindGroupEntry {
                    binding: *binding,
                    resource,
                });
            }
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rsko custom shader bind group"),
                layout,
                entries: &entries,
            })
        };
        let vertex_stage = vertex_module.as_ref().unwrap_or(&self.shader_quad);
        let pipeline = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("rsko custom shader pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: vertex_stage,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let err = pollster::block_on(self.device.pop_error_scope());
            if let Some(err) = err {
                log::warn!("custom shader pipeline validation failed: {err}");
                return None;
            }
        }
        Some(GpuShader {
            pipeline,
            bind_group,
            uniform,
            _dynamic_layout: dynamic_layout,
            _vertex_module: vertex_module,
            _user_buffers: user_buffers,
            user_uniforms,
            _user_textures: user_textures,
            _user_views: user_views,
            _user_samplers: user_samplers,
            target: None,
        })
    }

    fn ensure_shader_target(&mut self, uid: u64, w: u32, h: u32) -> bool {
        let max_dim = self.device.limits().max_texture_dimension_2d.clamp(1, 8192);
        let w = w.clamp(1, max_dim);
        let h = h.clamp(1, max_dim);
        if self
            .shader_cache
            .get(&uid)
            .and_then(|gs| gs.target.as_ref())
            .map(|t| t.size == (w, h))
            .unwrap_or(false)
        {
            return true;
        }
        if !self.shader_cache.contains_key(&uid) {
            return false;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko custom shader target"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[wgpu::TextureFormat::Rgba8Unorm],
        });
        let raw_view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("rsko custom shader raw view"),
            format: Some(wgpu::TextureFormat::Rgba8Unorm),
            ..Default::default()
        });
        let srgb_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let comp_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko custom shader composite bg"),
            layout: &self.atlas_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&srgb_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });
        if let Some(gs) = self.shader_cache.get_mut(&uid) {
            gs.target = Some(ShaderTarget {
                _texture: texture,
                raw_view,
                comp_group,
                size: (w, h),
            });
            true
        } else {
            false
        }
    }

    fn ensure_fg_target(&mut self) {
        if self.fg_target.as_ref().is_some_and(|t| t.size == self.size) {
            return;
        }
        let size = self.size;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko foreground target"),
            size: wgpu::Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SCENE_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko foreground composite bind"),
            layout: &self.atlas_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });
        self.fg_target = Some(FgTarget {
            _texture: texture,
            view,
            bind_group,
            size,
        });
    }

    fn prepare_shader_draw(&mut self, d: &ShaderDraw) -> bool {
        if !self.shader_cache.contains_key(&d.uid) && !self.shader_failed.contains(&d.uid) {
            if let Some(gs) = self.create_gpu_shader(&d.compiled) {
                self.shader_cache.insert(d.uid, gs);
            } else {
                self.shader_failed.insert(d.uid);
            }
        }
        if self.shader_failed.contains(&d.uid) {
            return false;
        }
        let max_dim = self.device.limits().max_texture_dimension_2d.clamp(1, 8192);
        let tw = (d.rect[2].ceil() as u32).clamp(1, max_dim);
        let th = (d.rect[3].ceil() as u32).clamp(1, max_dim);
        if !self.ensure_shader_target(d.uid, tw, th) {
            return false;
        }
        let Some(gs) = self.shader_cache.get(&d.uid) else {
            return false;
        };
        let w = tw as f32;
        let h = th as f32;
        let uniforms: [f32; 12] = [w, h, 1.0, 0.0, d.time, d.frame, 0.0, 0.0, 0.0, 0.0, w, h];
        self.queue
            .write_buffer(&gs.uniform, 0, bytemuck::cast_slice(&uniforms));
        for meta in &gs.user_uniforms {
            let mut bytes = vec![0u8; meta.size as usize];
            for field in &meta.fields {
                write_user_uniform(&mut bytes, field, w, h, d.time, d.frame);
            }
            self.queue
                .write_buffer(&gs._user_buffers[meta.buffer_idx], 0, &bytes);
        }
        true
    }

    fn prepare_shaders(&mut self, draws: &[ShaderDraw], keep_extra: &[u64]) -> Vec<u64> {
        let mut used: HashSet<u64> = keep_extra.iter().copied().collect();
        let mut comp_uids: Vec<u64> = Vec::new();
        let mut comp_verts: Vec<ImageVertex> = Vec::new();
        for d in draws {
            used.insert(d.uid);
            if self.prepare_shader_draw(d) {
                comp_uids.push(d.uid);
                comp_verts.push(ImageVertex {
                    rect: d.rect,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    params: [1.0, 0.0, 0.0, 0.0],
                });
            }
        }
        self.buf_shader_comp
            .write(&self.device, &self.queue, &comp_verts);
        if self.shader_cache.len() > 48 || self.shader_failed.len() > 48 {
            self.shader_cache.retain(|uid, _| used.contains(uid));
            self.shader_failed.retain(|uid| used.contains(uid));
        }
        comp_uids
    }

    /// Upload/replace an extension-owned RGBA/BGRA image texture source.
    pub fn set_extension_image(
        &mut self,
        id: u64,
        width: u32,
        height: u32,
        stride: u32,
        format: i32,
        pixels: &[u8],
    ) -> bool {
        const MAX_EXT_IMAGE_BYTES: usize = 64 * 1024 * 1024;
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || stride < width.saturating_mul(4)
            || !matches!(format, 0 | 1)
        {
            return false;
        }
        let Some(need) = (stride as usize).checked_mul(height as usize) else {
            return false;
        };
        let Some(rgba_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return false;
        };
        if need > MAX_EXT_IMAGE_BYTES || rgba_len > MAX_EXT_IMAGE_BYTES || pixels.len() < need {
            return false;
        }
        let mut rgba = vec![0u8; rgba_len];
        let row_bytes = width as usize * 4;
        for y in 0..height as usize {
            let src = &pixels[y * stride as usize..y * stride as usize + row_bytes];
            let dst = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
            if format == 0 {
                dst.copy_from_slice(src);
            } else {
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
        }
        let uid = (1u64 << 63) | (id & !(1u64 << 63));
        let image = Arc::new(ImageData {
            uid,
            width,
            height,
            rgba: Arc::new(rgba),
        });
        self.image_cache.remove(&uid);
        self.extension_images.insert(id, image);
        true
    }

    pub fn extension_image(&self, id: u64) -> Option<Arc<ImageData>> {
        self.extension_images.get(&id).cloned()
    }

    pub fn remove_extension_image(&mut self, id: u64) {
        if let Some(image) = self.extension_images.remove(&id) {
            self.image_cache.remove(&image.uid);
        }
    }

    fn upload_image(&mut self, image: &Arc<ImageData>) -> u64 {
        let uid = image.uid;
        if self.image_cache.contains_key(&uid) {
            return uid;
        }
        let w = image.width.max(1);
        let h = image.height.max(1);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("rsko inline image"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rsko inline image bg"),
            layout: &self.atlas_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                },
            ],
        });
        let row_bytes = w as usize * 4;
        let aligned = (row_bytes + 255) & !255;
        if aligned == row_bytes {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &image.rgba[..],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes as u32),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            let mut padded = vec![0u8; aligned * h as usize];
            for row in 0..h as usize {
                let src = &image.rgba[row * row_bytes..(row + 1) * row_bytes];
                let dst = row * aligned;
                padded[dst..dst + row_bytes].copy_from_slice(src);
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &padded,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned as u32),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let bytes = image.rgba.len();
        self.image_cache_bytes += bytes;
        self.image_cache.insert(
            uid,
            GpuImage {
                _texture: texture,
                bind_group,
                bytes,
            },
        );
        uid
    }

    fn build_image_batch(
        &mut self,
        draws: &[ImageDraw],
    ) -> (Vec<ImageVertex>, Vec<(u64, u32, u32)>) {
        let mut verts = Vec::with_capacity(draws.len());
        let mut groups: Vec<(u64, u32, u32)> = Vec::new();
        for d in draws {
            let uid = self.upload_image(&d.image);
            let start = verts.len() as u32;
            verts.push(ImageVertex {
                rect: d.rect,
                uv: d.uv,
                params: [d.alpha, 0.0, 0.0, 0.0],
            });
            if let Some(last) = groups.last_mut() {
                if last.0 == uid && last.1 + last.2 == start {
                    last.2 += 1;
                    continue;
                }
            }
            groups.push((uid, start, 1));
        }
        (verts, groups)
    }

    /// Present one frame. Returns Ok(true) if a frame was presented.
    pub fn render(&mut self, frame: &Frame) -> Result<bool> {
        if self.size.0 == 0 || self.size.1 == 0 {
            return Ok(false);
        }
        let surface_frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(false),
            Err(e) => return Err(anyhow!("surface error: {e}")),
        };
        let surface_view = surface_frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.render_frame_to_view(frame, &surface_view, false)?;
        surface_frame.present();
        Ok(true)
    }

    /// Render a tab frame into a cached offscreen preview texture. Used by the
    /// cube tab switcher to show each tab's actual rendered terminal content.
    pub fn render_preview(&mut self, key: u64, frame: &Frame) -> Result<()> {
        if self.size.0 == 0 || self.size.1 == 0 {
            return Ok(());
        }
        let need = self
            .preview_targets
            .get(&key)
            .map(|p| p.size != self.size)
            .unwrap_or(true);
        if need {
            // Full-resolution sRGB previews keep cube-face terminal text crisp.
            let pw = self.size.0.max(1);
            let ph = self.size.1.max(1);
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("rsko tab preview"),
                size: wgpu::Extent3d {
                    width: pw,
                    height: ph,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: PREVIEW_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("rsko tab preview bind"),
                layout: &self.atlas_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                    },
                ],
            });
            self.preview_targets.insert(
                key,
                PreviewTarget {
                    _texture: texture,
                    view,
                    bind_group,
                    size: self.size,
                },
            );
        }
        let target = self.preview_targets.remove(&key).unwrap();
        let result = self.render_frame_to_view(frame, &target.view, true);
        self.preview_targets.insert(key, target);
        result
    }

    /// Drop cached tab preview textures whose tab no longer exists.
    pub fn retain_previews(&mut self, keys: &[u64]) {
        self.preview_targets.retain(|k, _| keys.contains(k));
    }

    pub fn clear_previews(&mut self) {
        self.preview_targets.clear();
    }

    pub fn has_fresh_previews(&self, keys: &[u64]) -> bool {
        keys.iter().all(|k| {
            self.preview_targets
                .get(k)
                .is_some_and(|p| p.size == self.size)
        })
    }

    fn background_bind_group(&self, source: BgSource) -> Option<&wgpu::BindGroup> {
        match source {
            BgSource::Image(uid) => self.image_cache.get(&uid).map(|g| &g.bind_group),
            BgSource::Shader(uid) => self
                .shader_cache
                .get(&uid)
                .and_then(|g| g.target.as_ref())
                .map(|t| &t.comp_group),
        }
    }

    fn draw_background_quad(&self, rp: &mut wgpu::RenderPass<'_>, bind: &wgpu::BindGroup) {
        if self.buf_background.len == 0 {
            return;
        }
        rp.set_pipeline(&self.image_pipeline);
        rp.set_bind_group(0, &self.screen_bind_group, &[]);
        rp.set_bind_group(1, bind, &[]);
        rp.set_vertex_buffer(0, self.buf_background.buffer.as_ref().unwrap().slice(..));
        rp.draw(0..4, 0..self.buf_background.len);
    }

    fn draw_terminal_content(
        &self,
        rp: &mut wgpu::RenderPass<'_>,
        scissor: [u32; 4],
        under_groups: &[(u64, u32, u32)],
        over_groups: &[(u64, u32, u32)],
        overlay_groups: &[(u64, u32, u32)],
        comp_uids: &[u64],
    ) {
        // Clip everything terminal-related to the grid viewport.
        let sx = scissor[0].min(self.size.0.saturating_sub(1));
        let sy = scissor[1].min(self.size.1.saturating_sub(1));
        let sw = scissor[2].max(1).min(self.size.0 - sx);
        let sh = scissor[3].max(1).min(self.size.1 - sy);
        rp.set_scissor_rect(sx, sy, sw, sh);

        if self.buf_ui_bg.len > 0 {
            rp.set_pipeline(&self.ui_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_ui_bg.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_ui_bg.len);
        }
        if !under_groups.is_empty() {
            rp.set_pipeline(&self.image_pipeline);
            rp.set_vertex_buffer(0, self.buf_images_under.buffer.as_ref().unwrap().slice(..));
            for &(uid, start, count) in under_groups {
                if let Some(g) = self.image_cache.get(&uid) {
                    rp.set_bind_group(0, &self.screen_bind_group, &[]);
                    rp.set_bind_group(1, &g.bind_group, &[]);
                    rp.draw(0..4, start..start + count);
                }
            }
        }
        if self.buf_glyphs_shadow.len > 0 {
            rp.set_pipeline(&self.glyph_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_bind_group(1, &self.atlas_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_glyphs_shadow.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_glyphs_shadow.len);
        }
        if self.buf_glyphs.len > 0 {
            rp.set_pipeline(&self.glyph_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_bind_group(1, &self.atlas_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_glyphs.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_glyphs.len);
        }
        if !over_groups.is_empty() {
            rp.set_pipeline(&self.image_pipeline);
            rp.set_vertex_buffer(0, self.buf_images.buffer.as_ref().unwrap().slice(..));
            for &(uid, start, count) in over_groups {
                if let Some(g) = self.image_cache.get(&uid) {
                    rp.set_bind_group(0, &self.screen_bind_group, &[]);
                    rp.set_bind_group(1, &g.bind_group, &[]);
                    rp.draw(0..4, start..start + count);
                }
            }
        }
        if !comp_uids.is_empty() && self.buf_shader_comp.len > 0 {
            rp.set_pipeline(&self.image_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_shader_comp.buffer.as_ref().unwrap().slice(..));
            for (idx, &uid) in comp_uids.iter().enumerate() {
                if let Some(gs) = self.shader_cache.get(&uid) {
                    if let Some(target) = &gs.target {
                        rp.set_bind_group(1, &target.comp_group, &[]);
                        rp.draw(0..4, idx as u32..idx as u32 + 1);
                    }
                }
            }
        }
        if self.buf_cursor.len > 0 {
            rp.set_pipeline(&self.cursor_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_cursor.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_cursor.len);
        }
        if self.buf_term_fg.len > 0 {
            rp.set_pipeline(&self.ui_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_term_fg.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_term_fg.len);
        }
        if !overlay_groups.is_empty() {
            rp.set_pipeline(&self.image_pipeline);
            rp.set_vertex_buffer(
                0,
                self.buf_images_overlay.buffer.as_ref().unwrap().slice(..),
            );
            for &(uid, start, count) in overlay_groups {
                if let Some(g) = self.image_cache.get(&uid) {
                    rp.set_bind_group(0, &self.screen_bind_group, &[]);
                    rp.set_bind_group(1, &g.bind_group, &[]);
                    rp.draw(0..4, start..start + count);
                }
            }
        }
        if self.buf_ui_fg.len > 0 {
            rp.set_pipeline(&self.ui_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_ui_fg.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_ui_fg.len);
        }
        if self.buf_glyphs_ui.len > 0 {
            rp.set_pipeline(&self.glyph_pipeline);
            rp.set_bind_group(0, &self.screen_bind_group, &[]);
            rp.set_bind_group(1, &self.atlas_bind_group, &[]);
            rp.set_vertex_buffer(0, self.buf_glyphs_ui.buffer.as_ref().unwrap().slice(..));
            rp.draw(0..4, 0..self.buf_glyphs_ui.len);
        }
    }

    fn render_frame_to_view(
        &mut self,
        frame: &Frame,
        target_view: &wgpu::TextureView,
        preview: bool,
    ) -> Result<()> {
        self.buf_ui_full
            .write(&self.device, &self.queue, &frame.ui_full);
        self.buf_ui_bg
            .write(&self.device, &self.queue, &frame.ui_bg);
        self.buf_ui_fg
            .write(&self.device, &self.queue, &frame.ui_fg);
        self.buf_glyphs
            .write(&self.device, &self.queue, &frame.glyphs);
        self.buf_glyphs_shadow
            .write(&self.device, &self.queue, &frame.glyphs_shadow);
        self.buf_glyphs_ui
            .write(&self.device, &self.queue, &frame.glyphs_ui);
        self.buf_cursor
            .write(&self.device, &self.queue, &frame.cursor);
        self.buf_term_fg
            .write(&self.device, &self.queue, &frame.term_fg);
        self.buf_cube_cursor
            .write(&self.device, &self.queue, &frame.cube_cursor);
        self.buf_cube_ui_bg
            .write(&self.device, &self.queue, &frame.cube_ui_bg);
        self.buf_cube_ui
            .write(&self.device, &self.queue, &frame.cube_ui);
        self.buf_cube_glyphs
            .write(&self.device, &self.queue, &frame.cube_glyphs);
        let mut cube_verts: Vec<CubeVertex> = Vec::new();
        let mut cube_ranges: Vec<(u64, u32, u32)> = Vec::new();
        for face in &frame.cube_faces {
            let start = cube_verts.len() as u32;
            for idx in [0usize, 1, 2, 0, 2, 3] {
                let uv = match idx {
                    0 => [0.0, 0.0],
                    1 => [1.0, 0.0],
                    2 => [1.0, 1.0],
                    _ => [0.0, 1.0],
                };
                let mut tint = face.tint[idx];
                tint[3] = 1.0;
                cube_verts.push(CubeVertex {
                    clip: face.clip[idx],
                    uv,
                    tint,
                    params: [face.selected, face.alpha, face.header_h, face.chrome],
                    shape: face.shape,
                });
            }
            cube_ranges.push((face.key, start, 6));
        }
        self.buf_cube.write(&self.device, &self.queue, &cube_verts);

        let (under_verts, under_groups) = self.build_image_batch(&frame.images_under);
        let (over_verts, over_groups) = self.build_image_batch(&frame.images);
        let (overlay_verts, overlay_groups) = self.build_image_batch(&frame.overlay_images);
        self.buf_images_under
            .write(&self.device, &self.queue, &under_verts);
        self.buf_images
            .write(&self.device, &self.queue, &over_verts);
        self.buf_images_overlay
            .write(&self.device, &self.queue, &overlay_verts);

        // ---- Optional configurable background layer ---------------------
        let bg = frame.background.as_ref();
        let bg_image_uid = bg
            .and_then(|b| b.image.as_ref())
            .map(|img| self.upload_image(img));
        let mut bg_shader_ready = None;
        if let Some(d) = bg.and_then(|b| b.shader.as_ref()) {
            if self.prepare_shader_draw(d) {
                bg_shader_ready = Some(d.uid);
            }
        }
        let bg_vertices: Vec<ImageVertex> = bg
            .map(|b| ImageVertex {
                rect: b.rect,
                uv: b.uv,
                params: [b.alpha, if b.tile { 1.0 } else { 0.0 }, b.dim, b.blur],
            })
            .into_iter()
            .collect();
        self.buf_background
            .write(&self.device, &self.queue, &bg_vertices);

        if self.image_cache.len() > 64 || self.image_cache_bytes > 64 * 1024 * 1024 {
            let mut used: HashSet<u64> = HashSet::new();
            for &(uid, _, _) in under_groups
                .iter()
                .chain(over_groups.iter())
                .chain(overlay_groups.iter())
            {
                used.insert(uid);
            }
            if let Some(uid) = bg_image_uid {
                used.insert(uid);
            }
            let mut bytes = 0usize;
            self.image_cache.retain(|uid, g| {
                if used.contains(uid) {
                    bytes += g.bytes;
                    true
                } else {
                    false
                }
            });
            self.image_cache_bytes = bytes;
        }

        let comp_uids = self.prepare_shaders(&frame.shaders, bg_shader_ready.as_slice());
        let bg_source = if let Some(b) = bg {
            if b.shader.is_some() {
                bg_shader_ready
                    .filter(|uid| {
                        self.shader_cache
                            .get(uid)
                            .and_then(|g| g.target.as_ref())
                            .is_some()
                    })
                    .map(BgSource::Shader)
            } else if b.image.is_some() {
                bg_image_uid
                    .filter(|uid| self.image_cache.contains_key(uid))
                    .map(BgSource::Image)
            } else {
                None
            }
        } else {
            None
        };
        let split_fg = frame.background_text_scale < 0.999 || frame.background_text_alpha < 0.999;
        if split_fg {
            self.ensure_fg_target();
            let s = frame.background_text_scale.clamp(0.1, 1.0);
            let rw = self.size.0 as f32 * s;
            let rh = self.size.1 as f32 * s;
            let fg_verts = [ImageVertex {
                rect: [
                    (self.size.0 as f32 - rw) * 0.5,
                    (self.size.1 as f32 - rh) * 0.5,
                    rw,
                    rh,
                ],
                uv: [0.0, 0.0, 1.0, 1.0],
                params: [frame.background_text_alpha.clamp(0.0, 1.0), 0.0, 0.0, 0.0],
            }];
            self.buf_fg_comp.write(&self.device, &self.queue, &fg_verts);
        } else {
            self.fg_target = None;
            self.buf_fg_comp
                .write::<ImageVertex>(&self.device, &self.queue, &[]);
        }

        // Shared screen uniform: window size twice plus the terminal grid
        // viewport (used by effect shaders for soft boundary fading).
        let vp = frame.scissor;
        self.queue.write_buffer(
            &self.screen_buffer,
            0,
            bytemuck::cast_slice(&[
                self.size.0 as f32,
                self.size.1 as f32,
                0.0f32,
                0.0f32,
                vp[0] as f32,
                vp[1] as f32,
                vp[2] as f32,
                vp[3] as f32,
            ]),
        );

        // Allocate expensive full-window intermediate targets only when this
        // frame actually needs them (cube blur / FXAA / TAA).
        if frame.anti_alias || frame.cube_blur > 0.001 {
            self.ensure_blur_temp();
        }
        if frame.anti_alias && frame.taa {
            self.ensure_taa_history();
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rsko frame encoder"),
            });

        // Render each visible custom shader into its own sRGB-interpreted
        // offscreen target first (raw Rgba8Unorm view writes GLSL sRGB values;
        // the srgb view decodes them to linear light during compositing).
        let mut shader_uids = comp_uids.clone();
        if let Some(uid) = bg_shader_ready {
            shader_uids.push(uid);
        }
        for &uid in &shader_uids {
            if let Some(gs) = self.shader_cache.get(&uid) {
                if let Some(target) = &gs.target {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko custom shader pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target.raw_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    rp.set_pipeline(&gs.pipeline);
                    rp.set_bind_group(0, &gs.bind_group, &[]);
                    rp.draw(0..4, 0..1);
                }
            }
        }

        {
            let clear = wgpu::Color {
                r: frame.clear[0] as f64,
                g: frame.clear[1] as f64,
                b: frame.clear[2] as f64,
                a: frame.clear[3] as f64,
            };
            if split_fg {
                // 1) Background layer at normal window coordinates.
                {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko background pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &self.scene_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    if self.buf_ui_full.len > 0 {
                        rp.set_pipeline(&self.ui_pipeline);
                        rp.set_bind_group(0, &self.screen_bind_group, &[]);
                        rp.set_vertex_buffer(
                            0,
                            self.buf_ui_full.buffer.as_ref().unwrap().slice(..),
                        );
                        rp.draw(0..4, 0..self.buf_ui_full.len);
                    }
                    if let Some(src) = bg_source {
                        if let Some(bind) = self.background_bind_group(src) {
                            self.draw_background_quad(&mut rp, bind);
                        }
                    }
                }
                // 2) Terminal content into the transparent foreground target.
                if let Some(fg) = self.fg_target.as_ref() {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko foreground pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &fg.view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    self.draw_terminal_content(
                        &mut rp,
                        frame.scissor,
                        &under_groups,
                        &over_groups,
                        &overlay_groups,
                        &comp_uids,
                    );
                }
                // 3) Composite the (small -> normal) foreground over the background.
                {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko foreground composite pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &self.scene_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    if self.buf_fg_comp.len > 0 {
                        if let Some(fg) = self.fg_target.as_ref() {
                            rp.set_pipeline(&self.fg_comp_pipeline);
                            rp.set_bind_group(0, &self.screen_bind_group, &[]);
                            rp.set_bind_group(1, &fg.bind_group, &[]);
                            rp.set_vertex_buffer(
                                0,
                                self.buf_fg_comp.buffer.as_ref().unwrap().slice(..),
                            );
                            rp.draw(0..4, 0..self.buf_fg_comp.len);
                        }
                    }
                }
            } else {
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("rsko scene pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.scene_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                // Full-window background elements.
                if self.buf_ui_full.len > 0 {
                    rp.set_pipeline(&self.ui_pipeline);
                    rp.set_bind_group(0, &self.screen_bind_group, &[]);
                    rp.set_vertex_buffer(0, self.buf_ui_full.buffer.as_ref().unwrap().slice(..));
                    rp.draw(0..4, 0..self.buf_ui_full.len);
                }
                if let Some(src) = bg_source {
                    if let Some(bind) = self.background_bind_group(src) {
                        self.draw_background_quad(&mut rp, bind);
                    }
                }
                self.draw_terminal_content(
                    &mut rp,
                    frame.scissor,
                    &under_groups,
                    &over_groups,
                    &overlay_groups,
                    &comp_uids,
                );
            }
        }

        // Cube background blur + dim: separable Gaussian pass over the scene.
        if frame.cube_blur > 0.001 {
            if let (Some(temp_view), Some(h_bind), Some(v_bind)) = (
                self.blur_temp_view.as_ref(),
                self.blur_h_bind.as_ref(),
                self.blur_v_bind.as_ref(),
            ) {
                let blur = frame.cube_blur.clamp(0.0, 1.0);
                let min_dim = self.size.0.min(self.size.1).max(1) as f32;
                let radius_px = (min_dim * 0.005 * blur).max(1.0);
                let step_x = radius_px / self.size.0.max(1) as f32;
                let step_y = radius_px / self.size.1.max(1) as f32;
                let dim = (1.0 - 0.55 * blur).clamp(0.0, 1.0);
                self.queue.write_buffer(
                    &self.blur_h_params,
                    0,
                    bytemuck::cast_slice(&[step_x, 0.0f32, dim, 0.0f32]),
                );
                self.queue.write_buffer(
                    &self.blur_v_params,
                    0,
                    bytemuck::cast_slice(&[0.0f32, step_y, dim, 0.0f32]),
                );
                for (target, bind) in [(temp_view, h_bind), (&self.scene_view, v_bind)] {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko blur pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    rp.set_pipeline(&self.blur_pipeline);
                    rp.set_bind_group(0, bind, &[]);
                    rp.draw(0..3, 0..1);
                }
            }
        }

        // Cube art pass: full-window (no terminal-grid scissor), drawn after
        // the background blur. Anti-aliasing operates only on this layer;
        // UI text/buttons are drawn afterwards at native resolution so they
        // are never blurred by FXAA/TAA.
        let has_cube_art = !frame.cube_faces.is_empty() || !frame.cube_ui_bg.is_empty();
        let has_cube_ui = !frame.cube_ui.is_empty()
            || !frame.cube_cursor.is_empty()
            || !frame.cube_glyphs.is_empty();
        if has_cube_art {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rsko cube overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if self.buf_cube_ui_bg.len > 0 {
                rp.set_pipeline(&self.ui_pipeline);
                rp.set_bind_group(0, &self.screen_bind_group, &[]);
                rp.set_vertex_buffer(0, self.buf_cube_ui_bg.buffer.as_ref().unwrap().slice(..));
                rp.draw(0..4, 0..self.buf_cube_ui_bg.len);
            }
            if !cube_ranges.is_empty() && self.buf_cube.len > 0 {
                rp.set_pipeline(&self.cube_pipeline);
                rp.set_bind_group(0, &self.screen_bind_group, &[]);
                rp.set_vertex_buffer(0, self.buf_cube.buffer.as_ref().unwrap().slice(..));
                for &(key, start, count) in &cube_ranges {
                    if let Some(preview) = self.preview_targets.get(&key) {
                        rp.set_bind_group(1, &preview.bind_group, &[]);
                        rp.draw(start..start + count, 0..1);
                    }
                }
            }
        }

        if frame.anti_alias {
            if frame.taa {
                if let (Some(temp_view), Some(taa_bind_group)) =
                    (self.blur_temp_view.as_ref(), self.taa_bind_group.as_ref())
                {
                    let valid = self.taa_history_valid && !frame.taa_reset;
                    let blend = if valid { 0.16f32 } else { 1.0f32 };
                    self.queue.write_buffer(
                        &self.taa_params_buffer,
                        0,
                        bytemuck::cast_slice(&[
                            blend,
                            if valid { 1.0f32 } else { 0.0f32 },
                            0.0,
                            0.0,
                        ]),
                    );
                    {
                        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("rsko taa pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: temp_view,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                                depth_slice: None,
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                        });
                        rp.set_pipeline(&self.taa_pipeline);
                        rp.set_bind_group(0, taa_bind_group, &[]);
                        rp.draw(0..3, 0..1);
                    }
                    if let (Some(history), Some(temp_tex)) = (
                        self.taa_history_texture.as_ref(),
                        self.blur_temp_texture.as_ref(),
                    ) {
                        encoder.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: temp_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: history,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: self.size.0,
                                height: self.size.1,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    self.taa_history_valid = true;
                }
            } else {
                if let Some(temp_view) = self.blur_temp_view.as_ref() {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("rsko fxaa pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: temp_view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                    });
                    rp.set_pipeline(&self.fxaa_pipeline);
                    rp.set_bind_group(0, &self.fxaa_bind_group, &[]);
                    rp.draw(0..3, 0..1);
                }
                self.taa_history_valid = false;
            }
        } else if !preview {
            self.taa_history_valid = false;
        }

        if has_cube_ui {
            let ui_target = if frame.anti_alias {
                self.blur_temp_view.as_ref().unwrap_or(&self.scene_view)
            } else {
                &self.scene_view
            };
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rsko cube ui pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: ui_target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if self.buf_cube_cursor.len > 0 {
                rp.set_pipeline(&self.cursor_pipeline);
                rp.set_bind_group(0, &self.screen_bind_group, &[]);
                rp.set_vertex_buffer(0, self.buf_cube_cursor.buffer.as_ref().unwrap().slice(..));
                rp.draw(0..4, 0..self.buf_cube_cursor.len);
            }
            if self.buf_cube_ui.len > 0 {
                rp.set_pipeline(&self.ui_pipeline);
                rp.set_bind_group(0, &self.screen_bind_group, &[]);
                rp.set_vertex_buffer(0, self.buf_cube_ui.buffer.as_ref().unwrap().slice(..));
                rp.draw(0..4, 0..self.buf_cube_ui.len);
            }
            if self.buf_cube_glyphs.len > 0 {
                rp.set_pipeline(&self.glyph_pipeline);
                rp.set_bind_group(0, &self.screen_bind_group, &[]);
                rp.set_bind_group(1, &self.atlas_bind_group, &[]);
                rp.set_vertex_buffer(0, self.buf_cube_glyphs.buffer.as_ref().unwrap().slice(..));
                rp.draw(0..4, 0..self.buf_cube_glyphs.len);
            }
        }

        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rsko output pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if preview {
                rp.set_pipeline(&self.preview_blit_pipeline);
                rp.set_bind_group(0, &self.preview_blit_bind_group, &[]);
            } else if frame.anti_alias {
                rp.set_pipeline(&self.blit_pipeline);
                if let Some(bind_group) = self.blit_aa_bind_group.as_ref() {
                    rp.set_bind_group(0, bind_group, &[]);
                } else {
                    rp.set_bind_group(0, &self.blit_bind_group, &[]);
                }
            } else {
                rp.set_pipeline(&self.blit_pipeline);
                rp.set_bind_group(0, &self.blit_bind_group, &[]);
            }
            rp.draw(0..3, 0..1);
        }

        self.queue.submit(Some(encoder.finish()));
        Ok(())
    }
}

/// Linear-light RGBA helper for shader/UI colors.
#[inline]
pub fn lin_rgba(rgb: u32, alpha: f32) -> [f32; 4] {
    let [r, g, b] = crate::theme::linear_rgb(rgb);
    [r, g, b, alpha]
}

/// Premultiply a linear RGBA color.
#[inline]
pub fn premul(c: [f32; 4]) -> [f32; 4] {
    [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
}

#[cfg(test)]
mod tests {
    use super::{atlas_alloc_in, Frame, ATLAS_INITIAL_SIZE, ATLAS_MAX_SIZE};

    #[test]
    fn frame_clear_resets_and_keeps_capacity() {
        let mut frame = Frame::default();
        frame.glyphs.reserve(100);
        frame.ui_bg.reserve(50);
        let glyph_cap = frame.glyphs.capacity();
        let bg_cap = frame.ui_bg.capacity();
        frame.clear = [1.0, 0.5, 0.25, 1.0];
        frame.scissor = [1, 2, 3, 4];
        frame.cube_blur = 0.75;
        frame.anti_alias = true;
        frame.taa = true;
        frame.taa_reset = true;
        frame.clear();
        assert_eq!(frame.clear, [0.0; 4]);
        assert_eq!(frame.scissor, [0; 4]);
        assert_eq!(frame.cube_blur, 0.0);
        assert!(!frame.anti_alias);
        assert!(!frame.taa);
        assert!(!frame.taa_reset);
        assert!(frame.glyphs.is_empty());
        assert_eq!(frame.glyphs.capacity(), glyph_cap);
        assert_eq!(frame.ui_bg.capacity(), bg_cap);
    }

    #[test]
    fn atlas_alloc_stays_inside_texture() {
        // Exercise row wrapping and bottom exhaustion with typical glyph sizes
        // (the final upload must include the 1px border on every side).
        for size in [ATLAS_INITIAL_SIZE, ATLAS_MAX_SIZE] {
            let (mut x, mut y, mut row_h) = (1u32, 1u32, 0u32);
            let mut allocations = 0usize;
            while let Some((ax, ay)) = atlas_alloc_in(size, &mut x, &mut y, &mut row_h, 14, 18) {
                assert!(ax + 14 + 2 <= size, "x overflow at {ax},{ay}");
                assert!(ay + 18 + 2 <= size, "y overflow at {ax},{ay}");
                allocations += 1;
                assert!(allocations < 1_000_000);
            }
            assert!(allocations > 100);
            assert!(atlas_alloc_in(size, &mut x, &mut y, &mut row_h, 14, 18).is_none());
        }
    }

    #[test]
    fn atlas_alloc_boundary_and_oversized_glyphs() {
        const SIZE: u32 = ATLAS_MAX_SIZE;
        // Regression: x=2033 + glyph width 14 + 2px border ended at 2049 on a
        // 2048-wide atlas (Queue::write_texture validation panic).
        let (mut x, mut y, mut row_h) = (2033u32, 1u32, 18u32);
        let (ax, ay) = atlas_alloc_in(SIZE, &mut x, &mut y, &mut row_h, 14, 18).unwrap();
        assert_eq!((ax, ay), (1, 20));
        assert!(ax + 14 + 2 <= SIZE);

        // Max useful glyph leaves room for both borders starting at x=1.
        let (mut x, mut y, mut row_h) = (1u32, 1u32, 0u32);
        assert!(atlas_alloc_in(SIZE, &mut x, &mut y, &mut row_h, SIZE - 3, 8).is_some());
        let (mut x, mut y, mut row_h) = (1u32, 1u32, 0u32);
        assert!(atlas_alloc_in(SIZE, &mut x, &mut y, &mut row_h, SIZE - 2, 8).is_none());

        // Same off-by-one check for the bottom edge.
        let (mut x, mut y, mut row_h) = (1u32, 2033, 0u32);
        assert!(atlas_alloc_in(SIZE, &mut x, &mut y, &mut row_h, 8, 14).is_none());
        let (mut x, mut y, mut row_h) = (1u32, 2033, 0u32);
        let (_, ay) = atlas_alloc_in(SIZE, &mut x, &mut y, &mut row_h, 8, 13).unwrap();
        assert_eq!(ay, 2033);
        assert!(ay + 13 + 2 <= SIZE);
    }

    #[test]
    fn builtin_wgsl_shaders_validate() {
        for (name, src) in [
            ("blit.wgsl", include_str!("../shaders/blit.wgsl")),
            (
                "preview_blit.wgsl",
                include_str!("../shaders/preview_blit.wgsl"),
            ),
            ("blur.wgsl", include_str!("../shaders/blur.wgsl")),
            ("cube.wgsl", include_str!("../shaders/cube.wgsl")),
            ("fxaa.wgsl", include_str!("../shaders/fxaa.wgsl")),
            ("taa.wgsl", include_str!("../shaders/taa.wgsl")),
            ("ui.wgsl", include_str!("../shaders/ui.wgsl")),
            ("glyph.wgsl", include_str!("../shaders/glyph.wgsl")),
            ("cursor.wgsl", include_str!("../shaders/cursor.wgsl")),
            ("image.wgsl", include_str!("../shaders/image.wgsl")),
            (
                "shader_quad.wgsl",
                include_str!("../shaders/shader_quad.wgsl"),
            ),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} parse failed: {e:?}"));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name} validation failed: {e:?}"));
        }
    }
}
