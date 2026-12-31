//! Custom terminal shaders: a small DCS protocol lets programs render GLSL
//! fragment shaders inside a terminal rectangle using the GPU.
//!
//! Supports Shadertoy-style `mainImage` shaders and full GLSL 450 fragment
//! shaders (including their own `main`, output variables, default-block
//! uniforms, uniform/storage blocks, samplers, images and fragment `in`
//! varyings). GLSL is translated to WGSL via naga at receive time, preferring
//! the system `glslangValidator` frontend for broad GLSL 450 coverage and
//! falling back to naga's built-in GLSL frontend.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use web_time::Instant;

use naga::{
    AddressSpace, Binding, ImageClass, ImageDimension, Interpolation, Sampling, ScalarKind,
    ShaderStage, StorageAccess, TypeInner, VectorSize,
};

const MAX_SHADERS: usize = 32;

/// Runtime-fed uniform fields discovered inside user uniform blocks.
#[derive(Clone, Debug)]
pub enum UniformFieldKind {
    Time { components: u8, int: bool },
    Resolution { components: u8, int: bool },
    Frame { components: u8, int: bool },
    Rect { components: u8, int: bool },
}

#[derive(Clone, Debug)]
pub struct UniformField {
    pub offset: u32,
    pub kind: UniformFieldKind,
}

/// One user-declared GPU resource, remapped to group 0 `binding` (>= 1).
#[derive(Clone, Debug)]
pub enum ShaderResource {
    Uniform {
        size: u32,
        fields: Vec<UniformField>,
    },
    Storage {
        size: u32,
        read_only: bool,
    },
    Texture {
        dim: ImageDimension,
        arrayed: bool,
        class: ImageClass,
    },
    Sampler {
        comparison: bool,
    },
}

#[derive(Clone, Debug)]
pub struct ShaderBinding {
    pub binding: u32,
    pub resource: ShaderResource,
}

/// A compiled custom shader ready for the renderer.
#[derive(Clone, Debug)]
pub struct CompiledShader {
    pub wgsl: String,
    /// Synthesized vertex stage if the fragment shader declares `in` varyings.
    pub vertex_wgsl: Option<String>,
    /// Extra user resources bound at group 0 bindings 1..N.
    pub bindings: Vec<ShaderBinding>,
}

/// A custom shader placement anchored to an absolute terminal line. The
/// shader is `None` while a background compilation request is in flight.
#[derive(Clone)]
pub struct ShaderPlacement {
    pub uid: u64,
    /// Client-visible id used for replace/delete.
    pub id: u32,
    /// Compiled shader (WGSL plus reflection metadata); filled asynchronously.
    pub shader: Option<Arc<CompiledShader>>,
    pub alt: bool,
    pub anchor_abs: usize,
    pub col: usize,
    pub cols: usize,
    pub rows: usize,
    pub created: Instant,
}

impl ShaderPlacement {
    #[cfg(test)]
    pub fn wgsl(&self) -> &str {
        self.shader
            .as_deref()
            .map(|s| s.wgsl.as_str())
            .unwrap_or("")
    }
}

/// Pending off-thread GLSL compilation request from a DCS shader placement.
pub struct ShaderCompileRequest {
    pub uid: u64,
    pub source: String,
    pub mode: String,
}

pub struct ShaderStore {
    placements: Vec<ShaderPlacement>,
    next_uid: u64,
    next_id: u32,
}

impl ShaderStore {
    pub fn new() -> Self {
        Self {
            placements: Vec::new(),
            next_uid: 1,
            next_id: 1,
        }
    }

    pub fn placements(&self) -> &[ShaderPlacement] {
        &self.placements
    }

    pub fn clear(&mut self) {
        self.placements.clear();
    }

    pub fn clear_alt(&mut self) {
        self.placements.retain(|p| !p.alt);
    }

    pub fn clear_main_display(&mut self) {
        self.placements.retain(|p| p.alt);
    }

    pub fn delete(&mut self, id: u32) -> bool {
        let before = self.placements.len();
        self.placements.retain(|p| p.id != id);
        self.placements.len() != before
    }

    /// Reserve a placement with client id `id` (0 = allocate new id) while
    /// its shader compiles off the UI thread. Returns `(client_id, uid)`.
    #[allow(clippy::too_many_arguments)]
    pub fn reserve(
        &mut self,
        id: u32,
        cols: usize,
        rows: usize,
        alt: bool,
        anchor_abs: usize,
        col: usize,
        created: Instant,
    ) -> (u32, u64) {
        let id = if id == 0 {
            let mut id = self.next_id;
            while self.placements.iter().any(|p| p.id == id) {
                id = id.wrapping_add(1).max(1);
            }
            id
        } else {
            self.placements.retain(|p| p.id != id);
            id
        };
        self.next_id = id.wrapping_add(1).max(1);
        let uid = self.next_uid;
        self.next_uid += 1;
        self.placements.push(ShaderPlacement {
            uid,
            id,
            shader: None,
            alt,
            anchor_abs,
            col,
            cols,
            rows,
            created,
        });
        while self.placements.len() > MAX_SHADERS {
            self.placements.remove(0);
        }
        (id, uid)
    }

    /// Replace/create a placement with client id `id` (0 = allocate new id).
    /// Used by tests and synchronous paths; production compilation goes
    /// through `reserve` + `finish_compile`.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn set(
        &mut self,
        id: u32,
        shader: CompiledShader,
        cols: usize,
        rows: usize,
        alt: bool,
        anchor_abs: usize,
        col: usize,
        created: Instant,
    ) -> u32 {
        let (id, uid) = self.reserve(id, cols, rows, alt, anchor_abs, col, created);
        let _ = self.finish_compile(uid, Ok(shader));
        id
    }

    pub fn has_uid(&self, uid: u64) -> bool {
        self.placements.iter().any(|p| p.uid == uid)
    }

    /// Apply an off-thread compilation result. Returns true when the target
    /// placement still existed (deleted/cleared requests are ignored).
    pub fn finish_compile(&mut self, uid: u64, result: Result<CompiledShader, String>) -> bool {
        let Some(idx) = self.placements.iter().position(|p| p.uid == uid) else {
            return false;
        };
        match result {
            Ok(shader) => {
                self.placements[idx].shader = Some(Arc::new(shader));
            }
            Err(e) => {
                log::warn!("custom shader compile failed: {e}");
                self.placements.remove(idx);
            }
        }
        true
    }
}

fn prelude() -> &'static str {
    // RskoUniforms lives in set 3 so user resources in sets 0..2 (and the
    // implicit default-uniform block at set 0 binding 0) never collide.
    r#"layout(set = 3, binding = 0) uniform RskoUniforms {
    vec4 iResolution;
    vec4 iTime;
    vec4 rskoRect;
} rsko_u;
float rsko_depth_sink;
vec4 rsko_frag_coord() {
    vec4 p = gl_FragCoord;
    return vec4(p.x - rsko_u.rskoRect.x, rsko_u.rskoRect.y + rsko_u.rskoRect.w - p.y, p.z, p.w);
}
#define gl_FragCoord rsko_frag_coord()
#define gl_FragDepth rsko_depth_sink
#define rskoFragCoord (rsko_frag_coord().xy)
#define iResolution (rsko_u.iResolution.xyz)
#define iTime (rsko_u.iTime.x)
#define iFrame (int(rsko_u.iTime.y))
int rsko_bitCount(int v) { return bitCount(v); }
int rsko_bitCount(uint v) { return bitCount(int(v)); }
ivec2 rsko_bitCount(ivec2 v) { return bitCount(v); }
ivec2 rsko_bitCount(uvec2 v) { return bitCount(ivec2(v)); }
ivec3 rsko_bitCount(ivec3 v) { return bitCount(v); }
ivec3 rsko_bitCount(uvec3 v) { return bitCount(ivec3(v)); }
ivec4 rsko_bitCount(ivec4 v) { return bitCount(v); }
ivec4 rsko_bitCount(uvec4 v) { return bitCount(ivec4(v)); }
bool rsko_isnan(float x) { return x != x; }
bvec2 rsko_isnan(vec2 x) { return notEqual(x, x); }
bvec3 rsko_isnan(vec3 x) { return notEqual(x, x); }
bvec4 rsko_isnan(vec4 x) { return notEqual(x, x); }
bool rsko_isinf(float x) { return x != 0.0 && (x * 0.5) == x; }
bvec2 rsko_isinf(vec2 x) { return bvec2(rsko_isinf(x.x), rsko_isinf(x.y)); }
bvec3 rsko_isinf(vec3 x) { return bvec3(rsko_isinf(x.x), rsko_isinf(x.y), rsko_isinf(x.z)); }
bvec4 rsko_isinf(vec4 x) { return bvec4(rsko_isinf(x.x), rsko_isinf(x.y), rsko_isinf(x.z), rsko_isinf(x.w)); }
float rsko_modf(float x, out float i) { i = trunc(x); return x - i; }
vec2 rsko_modf(vec2 x, out vec2 i) { i = trunc(x); return x - i; }
vec3 rsko_modf(vec3 x, out vec3 i) { i = trunc(x); return x - i; }
vec4 rsko_modf(vec4 x, out vec4 i) { i = trunc(x); return x - i; }
float rsko_frexp(float x, out int e) {
    if (x == 0.0) { e = 0; return x; }
    e = int(floor(log2(abs(x)))) + 1;
    return ldexp(x, -e);
}
vec2 rsko_frexp(vec2 x, out ivec2 e) {
    int e0;
    int e1;
    float r0 = rsko_frexp(x.x, e0);
    float r1 = rsko_frexp(x.y, e1);
    e = ivec2(e0, e1);
    return vec2(r0, r1);
}
vec3 rsko_frexp(vec3 x, out ivec3 e) {
    int e0;
    int e1;
    int e2;
    float r0 = rsko_frexp(x.x, e0);
    float r1 = rsko_frexp(x.y, e1);
    float r2 = rsko_frexp(x.z, e2);
    e = ivec3(e0, e1, e2);
    return vec3(r0, r1, r2);
}
vec4 rsko_frexp(vec4 x, out ivec4 e) {
    int e0;
    int e1;
    int e2;
    int e3;
    float r0 = rsko_frexp(x.x, e0);
    float r1 = rsko_frexp(x.y, e1);
    float r2 = rsko_frexp(x.z, e2);
    float r3 = rsko_frexp(x.w, e3);
    e = ivec4(e0, e1, e2, e3);
    return vec4(r0, r1, r2, r3);
}
"#
}

fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            // Preserve bytes (UTF-8 may appear in comments only; GLSL tokens
            // are ASCII).
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn has_ident(src: &str, ident: &str) -> bool {
    let code = strip_comments(src);
    let bytes = code.as_bytes();
    let ib = ident.as_bytes();
    if ib.is_empty() || bytes.len() < ib.len() {
        return false;
    }
    for i in 0..=bytes.len() - ib.len() {
        if &bytes[i..i + ib.len()] == ib {
            let before_ok =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let after = i + ib.len();
            let after_ok = after == bytes.len()
                || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

/// Does the source declare a global `out` variable (excluding `out` function
/// parameters)? Used to decide whether to inject an output variable.
fn has_global_out(src: &str) -> bool {
    let code = strip_comments(src);
    let mut depth = 0i32;
    let mut i = 0usize;
    let b = code.as_bytes();
    while i < b.len() {
        let c = b[i];
        if c == b'{' {
            depth += 1;
            i += 1;
            continue;
        }
        if c == b'}' {
            depth = (depth - 1).max(0);
            i += 1;
            continue;
        }
        if depth == 0 && c == b'o' && i + 2 < b.len() && &b[i..i + 3] == b"out" {
            let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            let after = i + 3;
            let after_ok = !(b[after].is_ascii_alphanumeric() || b[after] == b'_');
            if before_ok && after_ok {
                // Scan declaration until ';'; reject if it looks like a
                // function parameter (contains '(' or ')').
                let mut j = after;
                let mut param = false;
                while j < b.len() && b[j] != b';' {
                    if b[j] == b'(' || b[j] == b')' {
                        param = true;
                        break;
                    }
                    j += 1;
                }
                if !param && j < b.len() {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn remove_version_and_extensions(src: &str) -> (Vec<String>, String) {
    let mut exts = Vec::new();
    let mut rest = String::new();
    for line in src.lines() {
        let t = line.trim_start();
        if t.starts_with("#version") {
            continue;
        }
        if t.starts_with("#extension") {
            exts.push(t.to_string());
            continue;
        }
        rest.push_str(line);
        rest.push('\n');
    }
    (exts, rest)
}

/// Rewrite legacy desktop GLSL texture functions (`texture2D(`, etc.) to
/// their GLSL 450 core equivalents. Only function-call tokens are rewritten,
/// so `uniform texture2D` declarations stay intact.
fn rewrite_legacy_texture_calls(src: &str) -> String {
    const ALIASES: &[(&str, &str)] = &[
        ("texture1D", "texture"),
        ("texture2D", "texture"),
        ("texture3D", "texture"),
        ("textureCube", "texture"),
        ("texture1DProj", "textureProj"),
        ("texture2DProj", "textureProj"),
        ("texture3DProj", "textureProj"),
        ("texture1DLod", "textureLod"),
        ("texture2DLod", "textureLod"),
        ("texture3DLod", "textureLod"),
        ("textureCubeLod", "textureLod"),
        ("texture1DProjLod", "textureProjLod"),
        ("texture2DProjLod", "textureProjLod"),
        ("texture3DProjLod", "textureProjLod"),
        ("texture2DGrad", "textureGrad"),
        ("textureCubeGrad", "textureGrad"),
        ("bitCount", "rsko_bitCount"),
        ("isnan", "rsko_isnan"),
        ("isinf", "rsko_isinf"),
        ("modf", "rsko_modf"),
        ("frexp", "rsko_frexp"),
    ];
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if is_ident_start(c) {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_char(b[i]) {
                i += 1;
            }
            let ident = String::from_utf8_lossy(&b[start..i]);
            let mut next = skip_ws_comments(b, i);
            // skip_ws_comments skips newlines too; calls may span lines.
            if next >= b.len() {
                next = b.len();
            }
            let is_call = next < b.len() && b[next] == b'(';
            if is_call {
                if let Some((_, new)) = ALIASES.iter().find(|(old, _)| *old == ident) {
                    out.extend_from_slice(new.as_bytes());
                    continue;
                }
            }
            if ident == "varying" {
                out.extend_from_slice(b"in");
                continue;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

fn wrap_shadertoy(expanded: &str) -> String {
    let (exts, body) = remove_version_and_extensions(expanded);
    let mut out = String::from("#version 450 core\n");
    for e in exts {
        out.push_str(&e);
        out.push('\n');
    }
    out.push_str(prelude());
    out.push_str("layout(location = 0) out vec4 rsko_fragColor;\n");
    out.push_str(&body);
    out.push_str("\nvoid main() {\n    vec4 c = vec4(0.0, 0.0, 0.0, 1.0);\n    mainImage(c, rskoFragCoord);\n    rsko_fragColor = clamp(c, 0.0, 1.0);\n}\n");
    out
}

fn wrap_full(expanded: &str) -> String {
    let (exts, body) = remove_version_and_extensions(expanded);
    let mut out = String::from("#version 450 core\n");
    for e in exts {
        out.push_str(&e);
        out.push('\n');
    }
    out.push_str(prelude());
    if !has_global_out(&body) {
        out.push_str(
            "layout(location = 0) out vec4 rsko_fragColor;\n#define gl_FragColor rsko_fragColor\n",
        );
    }
    out.push_str(&body);
    out
}

fn detect_shadertoy(src: &str) -> bool {
    has_ident(src, "mainImage") && !has_ident(src, "main")
}

// -------------------------------------------------------------------------
// Combined sampler expansion (GLSL `sampler2D` -> texture2D + sampler)
// -------------------------------------------------------------------------

fn split_sampler_type(ty: &str) -> Option<(&'static str, &'static str)> {
    Some(match ty {
        "sampler1D" => ("texture1D", "sampler"),
        "sampler2D" => ("texture2D", "sampler"),
        "sampler3D" => ("texture3D", "sampler"),
        "samplerCube" => ("textureCube", "sampler"),
        "sampler1DShadow" => ("texture1D", "sampler"),
        "sampler2DShadow" => ("texture2D", "sampler"),
        "samplerCubeShadow" => ("textureCube", "sampler"),
        "sampler1DArray" => ("texture1DArray", "sampler"),
        "sampler2DArray" => ("texture2DArray", "sampler"),
        "sampler1DArrayShadow" => ("texture1DArray", "sampler"),
        "sampler2DArrayShadow" => ("texture2DArray", "sampler"),
        "samplerCubeArray" => ("textureCubeArray", "sampler"),
        "samplerCubeArrayShadow" => ("textureCubeArray", "sampler"),
        "sampler2DRect" => ("texture2DRect", "sampler"),
        "sampler2DRectShadow" => ("texture2DRect", "sampler"),
        "samplerBuffer" => ("textureBuffer", "sampler"),
        "sampler2DMS" => ("texture2DMS", "sampler"),
        "sampler2DMSArray" => ("texture2DMSArray", "sampler"),
        "isampler1D" => ("itexture1D", "sampler"),
        "isampler2D" => ("itexture2D", "sampler"),
        "isampler3D" => ("itexture3D", "sampler"),
        "isamplerCube" => ("itextureCube", "sampler"),
        "isampler1DArray" => ("itexture1DArray", "sampler"),
        "isampler2DArray" => ("itexture2DArray", "sampler"),
        "isamplerCubeArray" => ("itextureCubeArray", "sampler"),
        "isampler2DRect" => ("itexture2DRect", "sampler"),
        "isamplerBuffer" => ("itextureBuffer", "sampler"),
        "isampler2DMS" => ("itexture2DMS", "sampler"),
        "isampler2DMSArray" => ("itexture2DMSArray", "sampler"),
        "usampler1D" => ("utexture1D", "sampler"),
        "usampler2D" => ("utexture2D", "sampler"),
        "usampler3D" => ("utexture3D", "sampler"),
        "usamplerCube" => ("utextureCube", "sampler"),
        "usampler1DArray" => ("utexture1DArray", "sampler"),
        "usampler2DArray" => ("utexture2DArray", "sampler"),
        "usamplerCubeArray" => ("utextureCubeArray", "sampler"),
        "usampler2DRect" => ("utexture2DRect", "sampler"),
        "usamplerBuffer" => ("utextureBuffer", "sampler"),
        "usampler2DMS" => ("utexture2DMS", "sampler"),
        "usampler2DMSArray" => ("utexture2DMSArray", "sampler"),
        _ => return None,
    })
}

#[derive(Clone)]
struct SplitSampler {
    orig: String,
    ctor: String,
    tex: String,
    samp: String,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Skip whitespace and comments starting at `i`, returning the new index.
fn skip_ws_comments(b: &[u8], mut i: usize) -> usize {
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            i += 2;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            continue;
        }
        return i;
    }
}

fn read_ident(b: &[u8], i: usize) -> Option<(String, usize)> {
    if i >= b.len() || !is_ident_start(b[i]) {
        return None;
    }
    let mut j = i + 1;
    while j < b.len() && is_ident_char(b[j]) {
        j += 1;
    }
    Some((String::from_utf8_lossy(&b[i..j]).into_owned(), j))
}

/// Parse an optional `layout(...)` qualifier at `i`; returns new index.
fn skip_layout_qualifier(b: &[u8], i: usize) -> Option<usize> {
    let (id, mut j) = read_ident(b, i)?;
    if id != "layout" {
        return None;
    }
    j = skip_ws_comments(b, j);
    if j >= b.len() || b[j] != b'(' {
        return None;
    }
    let mut depth = 0i32;
    while j < b.len() {
        match b[j] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            b'/' if j + 1 < b.len() && b[j + 1] == b'/' => {
                while j < b.len() && b[j] != b'\n' {
                    j += 1;
                }
                continue;
            }
            _ => {}
        }
        j += 1;
    }
    None
}

struct ParsedSamplerDecl {
    type_name: String,
    names: Vec<String>,
    end: usize,
    newlines: usize,
    has_array: bool,
}

/// Parse the remainder of a `uniform ... ;` declaration starting right after
/// the `uniform` keyword. Returns `None` if it is not a simple sampler
/// declaration (uniform block, non-sampler type, etc.).
fn parse_sampler_decl(b: &[u8], start: usize) -> Option<ParsedSamplerDecl> {
    let mut i = skip_ws_comments(b, start);
    // Optional reversed layout qualifier between `uniform` and the type.
    if let Some(next) = skip_layout_qualifier(b, i) {
        i = skip_ws_comments(b, next);
    }
    // Optional precision qualifier.
    if let Some((w, j)) = read_ident(b, i) {
        if matches!(w.as_str(), "lowp" | "mediump" | "highp") {
            i = skip_ws_comments(b, j);
        }
    }
    let (type_name, after_type) = read_ident(b, i)?;
    if split_sampler_type(&type_name).is_none() {
        return None;
    }
    let newlines_start = start;
    let mut j = after_type;
    let mut names = Vec::new();
    let mut has_array = false;
    loop {
        j = skip_ws_comments(b, j);
        let (name, after_name) = read_ident(b, j)?;
        if matches!(
            name.as_str(),
            "uniform" | "in" | "out" | "layout" | "buffer" | "shared"
        ) {
            return None;
        }
        names.push(name);
        j = skip_ws_comments(b, after_name);
        if j < b.len() && b[j] == b'[' {
            has_array = true;
            let mut depth = 0i32;
            while j < b.len() {
                match b[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            j = skip_ws_comments(b, j);
        }
        if j >= b.len() {
            return None;
        }
        match b[j] {
            b';' => {
                j += 1;
                break;
            }
            b',' => {
                j += 1;
                continue;
            }
            _ => return None,
        }
    }
    let text = &b[newlines_start..j];
    let newlines = text.iter().filter(|&&c| c == b'\n').count();
    Some(ParsedSamplerDecl {
        type_name,
        names,
        end: j,
        newlines,
        has_array,
    })
}

fn prev_nonspace_is_dot(out: &[u8]) -> bool {
    let mut i = out.len();
    while i > 0 && out[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    i > 0 && out[i - 1] == b'.'
}

/// Rewrite combined sampler uniforms (`uniform sampler2D tex;`) into separate
/// texture + sampler objects and replace uses with `sampler2D(tex_tex,
/// tex_samp)`. Naga's SPIR-V frontend cannot ingest combined image sampler
/// globals directly, and this form works with glslang's Vulkan SPIR-V output.
fn split_combined_samplers(src: &str) -> Result<String, String> {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len() + 64);
    let mut samplers: Vec<SplitSampler> = Vec::new();
    let mut next_id: u32 = 0;
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut at_line_start = true;
    let mut in_directive = false;

    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            let chunk = &b[start..i];
            if chunk.contains(&b'\n') {
                at_line_start = true;
            }
            out.extend_from_slice(chunk);
            continue;
        }
        if c == b'\n' {
            out.push(c);
            i += 1;
            at_line_start = true;
            in_directive = false;
            continue;
        }
        if c == b'\r' || c == b' ' || c == b'\t' {
            out.push(c);
            i += 1;
            continue;
        }
        if at_line_start && c == b'#' {
            in_directive = true;
            at_line_start = false;
            out.push(c);
            i += 1;
            continue;
        }
        if in_directive && c == b'\\' && i + 1 < b.len() && b[i + 1] == b'\n' {
            out.push(b'\\');
            out.push(b'\n');
            i += 2;
            continue;
        }
        at_line_start = false;
        if c == b'{' {
            depth += 1;
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'}' {
            depth = (depth - 1).max(0);
            out.push(c);
            i += 1;
            continue;
        }
        if is_ident_start(c) {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_char(b[i]) {
                i += 1;
            }
            let ident = String::from_utf8_lossy(&b[start..i]).into_owned();
            if !in_directive && depth == 0 && ident == "uniform" {
                if let Some(decl) = parse_sampler_decl(b, i) {
                    if decl.has_array {
                        return Err(format!(
                            "sampler arrays are not supported (uniform {} ...)",
                            decl.type_name
                        ));
                    }
                    let (tex_type, samp_type) = split_sampler_type(&decl.type_name).unwrap();
                    let mut produced = String::new();
                    for name in &decl.names {
                        let (tex_name, samp_name) = loop {
                            let tex = format!("rsko_tex_{next_id}");
                            let samp = format!("rsko_samp_{next_id}");
                            next_id += 1;
                            if !src.contains(&tex) && !src.contains(&samp) {
                                break (tex, samp);
                            }
                        };
                        samplers.push(SplitSampler {
                            orig: name.clone(),
                            ctor: decl.type_name.clone(),
                            tex: tex_name.clone(),
                            samp: samp_name.clone(),
                        });
                        produced.push_str(&format!(
                            "uniform {tex_type} {tex_name}; uniform {samp_type} {samp_name}; "
                        ));
                    }
                    out.extend_from_slice(produced.as_bytes());
                    for _ in 0..decl.newlines {
                        out.push(b'\n');
                    }
                    i = decl.end;
                    continue;
                }
            }
            if !in_directive {
                if let Some(def) = samplers.iter().find(|s| s.orig == ident) {
                    if !prev_nonspace_is_dot(&out) {
                        let repl = format!("{}({}, {})", def.ctor, def.tex, def.samp);
                        out.extend_from_slice(repl.as_bytes());
                        continue;
                    }
                }
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    let out = String::from_utf8(out).map_err(|_| "shader source is not valid UTF-8".to_string())?;
    if samplers.is_empty() {
        Ok(out)
    } else {
        Ok(replace_sampler_uses(&out, &samplers))
    }
}

/// Second-pass identifier rewrite over the declaration-stripped source. This
/// catches uses inside preprocessor directives and uses appearing before the
/// declaration that were not visible during the first scan.
fn replace_sampler_uses(src: &str, samplers: &[SplitSampler]) -> String {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len() + 32);
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                    continue;
                }
                if b[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if is_ident_start(c) {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_char(b[i]) {
                i += 1;
            }
            let ident = String::from_utf8_lossy(&b[start..i]);
            if let Some(def) = samplers.iter().find(|s| s.orig == ident) {
                if !prev_nonspace_is_dot(&out) {
                    let repl = format!("{}({}, {})", def.ctor, def.tex, def.samp);
                    out.extend_from_slice(repl.as_bytes());
                    continue;
                }
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

// -------------------------------------------------------------------------
// GLSL -> SPIR-V -> naga module -> WGSL
// -------------------------------------------------------------------------

fn glslang_program() -> std::ffi::OsString {
    if let Some(p) = std::env::var_os("RSKO_GLSLANG").filter(|v| !v.is_empty()) {
        return p;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let name = if cfg!(windows) {
                "glslangValidator.exe"
            } else {
                "glslangValidator"
            };
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate.into_os_string();
            }
        }
    }
    "glslangValidator".into()
}

fn glslang_to_module(full: &str) -> Result<naga::Module, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = full;
        return Err("glslangValidator is unavailable in the browser build".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);

        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir();
        let base = format!("rsko-shader-{}-{seq}", std::process::id());
        let frag_path = dir.join(format!("{base}.frag"));
        let spv_path = dir.join(format!("{base}.spv"));
        let cleanup = |frag: &std::path::Path, spv: &std::path::Path| {
            let _ = std::fs::remove_file(frag);
            let _ = std::fs::remove_file(spv);
        };
        std::fs::write(&frag_path, full.as_bytes())
            .map_err(|e| format!("failed to write temporary shader: {e}"))?;

        let output = Command::new(glslang_program())
            .args(["-V", "-R", "--amb", "--aml", "--quiet", "-S", "frag", "-o"])
            .arg(&spv_path)
            .arg(&frag_path)
            .stdin(Stdio::null())
            .output();
        let output = match output {
            Ok(o) => o,
            Err(e) => {
                cleanup(&frag_path, &spv_path);
                return Err(format!(
                "glslangValidator unavailable (install glslang/Vulkan SDK, set RSKO_GLSLANG, or place the binary next to rsko): {e}"
            ));
            }
        };
        if !output.status.success() {
            cleanup(&frag_path, &spv_path);
            let path_str = frag_path.to_string_lossy().into_owned();
            let msg = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let msg2 = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let raw = if !msg.is_empty() { msg } else { msg2 };
            let raw = if raw.is_empty() {
                format!("glslangValidator exited with {}", output.status)
            } else {
                raw
            };
            return Err(raw.replace(&path_str, "shader"));
        }
        let bytes = match std::fs::read(&spv_path) {
            Ok(b) => b,
            Err(e) => {
                cleanup(&frag_path, &spv_path);
                return Err(format!("failed to read SPIR-V: {e}"));
            }
        };
        cleanup(&frag_path, &spv_path);

        let options = naga::front::spv::Options {
            adjust_coordinate_space: true,
            strict_capabilities: false,
            block_ctx_dump_prefix: None,
        };
        naga::front::spv::parse_u8_slice(&bytes, &options)
            .map_err(|e| format!("SPIR-V parse failed: {e}"))
    }
}

/// Find the layout qualifier immediately preceding the end of `out`.
/// Returns the index of its opening `(` and whether it already has `key`.
fn trailing_layout(out: &[u8], key: &str) -> Option<(usize, bool)> {
    let mut i = out.len();
    while i > 0 && out[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || out[i - 1] != b')' {
        return None;
    }
    let close = i - 1;
    let mut depth = 0i32;
    let mut j = close;
    loop {
        match out[j] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        if j == 0 {
            return None;
        }
        j -= 1;
    }
    let mut k = j;
    while k > 0 && out[k - 1].is_ascii_whitespace() {
        k -= 1;
    }
    let end = k;
    while k > 0 && (out[k - 1].is_ascii_alphanumeric() || out[k - 1] == b'_') {
        k -= 1;
    }
    if &out[k..end] != b"layout" {
        return None;
    }
    let content = String::from_utf8_lossy(&out[j + 1..close]);
    let has_key = content
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == key);
    Some((j, has_key))
}

/// Insert `text` before any interpolation/memory qualifiers that precede an
/// `in`/`out` keyword (e.g. `flat in int x;` -> `layout(...) flat in int x;`).
fn qualifier_insert_pos(out: &[u8]) -> usize {
    let mut pos = out.len();
    loop {
        let mut p = pos;
        while p > 0 && out[p - 1].is_ascii_whitespace() {
            p -= 1;
        }
        let end = p;
        while p > 0 && (out[p - 1].is_ascii_alphanumeric() || out[p - 1] == b'_') {
            p -= 1;
        }
        if p == end {
            return pos;
        }
        let word = String::from_utf8_lossy(&out[p..end]);
        if matches!(
            word.as_ref(),
            "flat"
                | "smooth"
                | "noperspective"
                | "centroid"
                | "sample"
                | "patch"
                | "invariant"
                | "precise"
        ) {
            pos = p;
        } else {
            return pos;
        }
    }
}

/// Naga's GLSL frontend (unlike glslang with --amb/--aml) requires an explicit
/// `layout(binding=N)` on every uniform/buffer/sampler block or variable and
/// explicit locations on fragment inputs/outputs. Inject synthesized ones
/// where missing; bindings are renumbered deterministically in
/// `finalize_module` and the synthesized vertex stage passes inputs by
/// location.
fn naga_prepare_source(src: &str) -> String {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len() + 128);
    let mut next_binding = 0u32;
    let mut next_in_location = 0u32;
    let mut next_out_location = 0u32;
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut paren_depth = 0i32;
    let mut at_line_start = true;
    let mut in_directive = false;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        if c == b'\n' {
            out.push(c);
            i += 1;
            at_line_start = true;
            in_directive = false;
            continue;
        }
        if c == b'\r' || c == b' ' || c == b'\t' {
            out.push(c);
            i += 1;
            continue;
        }
        if at_line_start && c == b'#' {
            in_directive = true;
            at_line_start = false;
            out.push(c);
            i += 1;
            continue;
        }
        if in_directive {
            if c == b'\\' && i + 1 < b.len() && b[i + 1] == b'\n' {
                out.push(b'\\');
                out.push(b'\n');
                i += 2;
                continue;
            }
            out.push(c);
            i += 1;
            continue;
        }
        at_line_start = false;
        if c == b'{' {
            depth += 1;
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'}' {
            depth = (depth - 1).max(0);
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'(' {
            paren_depth += 1;
            out.push(c);
            i += 1;
            continue;
        }
        if c == b')' {
            paren_depth = (paren_depth - 1).max(0);
            out.push(c);
            i += 1;
            continue;
        }
        if is_ident_start(c) {
            let start = i;
            i += 1;
            while i < b.len() && is_ident_char(b[i]) {
                i += 1;
            }
            let ident = String::from_utf8_lossy(&b[start..i]).into_owned();
            if depth == 0 && paren_depth == 0 {
                if ident == "uniform" || ident == "buffer" {
                    match trailing_layout(&out, "binding") {
                        Some((_, true)) => {}
                        Some((open, false)) => {
                            let insert = format!("binding = {next_binding}, ");
                            out.splice(open + 1..open + 1, insert.bytes());
                            next_binding += 1;
                        }
                        None => {
                            let insert = format!("layout(binding = {next_binding}) ");
                            out.extend_from_slice(insert.as_bytes());
                            next_binding += 1;
                        }
                    }
                } else if ident == "in" || ident == "out" {
                    let is_in = ident == "in";
                    match trailing_layout(&out, "location") {
                        Some((_, true)) => {}
                        Some((open, false)) => {
                            let location = if is_in {
                                next_in_location
                            } else {
                                next_out_location
                            };
                            let insert = format!("location = {location}, ");
                            out.splice(open + 1..open + 1, insert.bytes());
                            if is_in {
                                next_in_location += 1;
                            } else {
                                next_out_location += 1;
                            }
                        }
                        None => {
                            let location = if is_in {
                                next_in_location
                            } else {
                                next_out_location
                            };
                            let insert = format!("layout(location = {location}) ");
                            let pos = qualifier_insert_pos(&out);
                            out.splice(pos..pos, insert.bytes());
                            if is_in {
                                next_in_location += 1;
                            } else {
                                next_out_location += 1;
                            }
                        }
                    }
                }
            }
            out.extend_from_slice(&b[start..i]);
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

fn naga_glsl_to_module(full: &str) -> Result<naga::Module, String> {
    let prepared = naga_prepare_source(full);
    let mut frontend = naga::front::glsl::Frontend::default();
    let options = naga::front::glsl::Options::from(ShaderStage::Fragment);
    frontend.parse(&options, &prepared).map_err(|errs| {
        let mut msg = String::new();
        for e in errs.errors {
            msg.push_str(&format!("{e}; "));
        }
        msg
    })
}

#[derive(Clone)]
struct FragmentInput {
    location: u32,
    wgsl_type: String,
    interpolation: Option<Interpolation>,
    sampling: Option<Sampling>,
    value: Option<String>,
}

fn scalar_wgsl(s: &naga::Scalar) -> Result<String, String> {
    match (s.kind, s.width) {
        (ScalarKind::Float, 4) => Ok("f32".into()),
        (ScalarKind::Sint, 4) => Ok("i32".into()),
        (ScalarKind::Uint, 4) => Ok("u32".into()),
        (ScalarKind::Bool, _) => Ok("bool".into()),
        (ScalarKind::AbstractFloat, _) => Ok("f32".into()),
        (ScalarKind::AbstractInt, _) => Ok("i32".into()),
        other => Err(format!("unsupported scalar type {other:?}")),
    }
}

fn wgsl_type(module: &naga::Module, ty: naga::Handle<naga::Type>) -> Result<String, String> {
    match &module.types[ty].inner {
        TypeInner::Scalar(s) => scalar_wgsl(s),
        TypeInner::Vector { size, scalar } => {
            Ok(format!("vec{}<{}>", *size as u8, scalar_wgsl(scalar)?))
        }
        TypeInner::Matrix {
            columns,
            rows,
            scalar,
        } => Ok(format!(
            "mat{}x{}<{}>",
            *columns as u8,
            *rows as u8,
            scalar_wgsl(scalar)?
        )),
        other => Err(format!("unsupported fragment input type {other:?}")),
    }
}

fn is_vec4_float(ty: &naga::Type) -> bool {
    matches!(
        ty.inner,
        TypeInner::Vector {
            size: VectorSize::Quad,
            scalar: naga::Scalar {
                kind: ScalarKind::Float,
                width: 4
            }
        }
    )
}

fn inspect_fragment_result(
    module: &naga::Module,
    result: &Option<naga::FunctionResult>,
) -> Result<(), String> {
    let Some(res) = result else {
        return Err("fragment shader has no color output".into());
    };
    match res.binding {
        Some(Binding::Location { location: 0, .. }) => {
            if is_vec4_float(&module.types[res.ty]) {
                Ok(())
            } else {
                Err("fragment output location 0 must be vec4".into())
            }
        }
        Some(Binding::Location { location, .. }) => Err(format!(
            "fragment output location {location} is not supported (only location 0)"
        )),
        Some(Binding::BuiltIn(b)) => Err(format!("unsupported fragment output builtin {b:?}")),
        None => match &module.types[res.ty].inner {
            TypeInner::Struct { members, .. } => {
                let locations: Vec<(u32, bool)> = members
                    .iter()
                    .map(|m| match m.binding {
                        Some(Binding::Location { location, .. }) => {
                            (location, is_vec4_float(&module.types[m.ty]))
                        }
                        _ => (u32::MAX, false),
                    })
                    .collect();
                if locations.len() == 1 && locations[0] == (0, true) {
                    Ok(())
                } else {
                    Err(format!(
                        "multiple or non-location-0 fragment outputs are not supported: {locations:?}"
                    ))
                }
            }
            _ => Err("fragment shader output is missing a location binding".into()),
        },
    }
}

fn collect_fragment_inputs(
    module: &naga::Module,
    func: &naga::Function,
) -> Result<Vec<FragmentInput>, String> {
    let mut inputs = Vec::new();
    for arg in &func.arguments {
        match arg.binding {
            Some(Binding::BuiltIn(_)) => {}
            Some(Binding::Location {
                location,
                interpolation,
                sampling,
                ..
            }) => {
                let wgsl_type = wgsl_type(module, arg.ty)?;
                let value = match &module.types[arg.ty].inner {
                    TypeInner::Scalar(naga::Scalar {
                        kind: ScalarKind::Float,
                        width: 4,
                    }) => Some("rsko_uv.x".to_string()),
                    TypeInner::Vector {
                        size: VectorSize::Bi,
                        scalar:
                            naga::Scalar {
                                kind: ScalarKind::Float,
                                width: 4,
                            },
                    } => Some("rsko_uv".to_string()),
                    TypeInner::Vector {
                        size: VectorSize::Tri,
                        scalar:
                            naga::Scalar {
                                kind: ScalarKind::Float,
                                width: 4,
                            },
                    } => Some("vec3<f32>(rsko_uv, 0.0)".to_string()),
                    TypeInner::Vector {
                        size: VectorSize::Quad,
                        scalar:
                            naga::Scalar {
                                kind: ScalarKind::Float,
                                width: 4,
                            },
                    } => Some("vec4<f32>(rsko_uv, 0.0, 1.0)".to_string()),
                    _ => None,
                };
                inputs.push(FragmentInput {
                    location,
                    wgsl_type,
                    interpolation,
                    sampling,
                    value,
                });
            }
            None => return Err("fragment input variable is missing a binding".into()),
        }
    }
    inputs.sort_by_key(|i| i.location);
    for w in inputs.windows(2) {
        if w[0].location == w[1].location {
            return Err(format!(
                "duplicate fragment input location {}",
                w[0].location
            ));
        }
    }
    Ok(inputs)
}

fn interpolation_attr(interp: Option<Interpolation>, samp: Option<Sampling>) -> String {
    let interp_name = |i: Interpolation| match i {
        Interpolation::Perspective => "perspective",
        Interpolation::Linear => "linear",
        Interpolation::Flat => "flat",
    };
    let samp_name = |s: Sampling| match s {
        Sampling::Center => "center",
        Sampling::Centroid => "centroid",
        Sampling::Sample => "sample",
        Sampling::First => "first",
        Sampling::Either => "either",
    };
    if samp.is_some() && samp != Some(Sampling::Center) {
        format!(
            "@interpolate({}, {}) ",
            interp_name(interp.unwrap_or(Interpolation::Perspective)),
            samp_name(samp.unwrap_or(Sampling::Center))
        )
    } else if interp.is_some() && interp != Some(Interpolation::Perspective) {
        format!("@interpolate({}) ", interp_name(interp.unwrap()))
    } else {
        String::new()
    }
}

fn build_vertex_wgsl(inputs: &[FragmentInput]) -> String {
    let mut s = String::from("struct RskoVsOut {\n    @builtin(position) rsko_pos: vec4<f32>,\n");
    for inp in inputs {
        s.push_str(&format!(
            "    {interp}@location({loc}) rsko_in_{loc}: {ty},\n",
            interp = interpolation_attr(inp.interpolation, inp.sampling),
            loc = inp.location,
            ty = inp.wgsl_type
        ));
    }
    s.push_str("}\n@vertex\nfn vs_main(@builtin(vertex_index) rsko_vi: u32) -> RskoVsOut {\n");
    s.push_str(
        "    var corners = array<vec2<f32>, 4>(\n        vec2<f32>(-1.0, -1.0),\n        vec2<f32>(1.0, -1.0),\n        vec2<f32>(-1.0, 1.0),\n        vec2<f32>(1.0, 1.0),\n    );\n",
    );
    s.push_str("    var rsko_vs_out: RskoVsOut;\n");
    s.push_str("    let rsko_ndc = corners[rsko_vi];\n");
    s.push_str("    let rsko_uv = rsko_ndc * vec2<f32>(0.5, 0.5) + vec2<f32>(0.5, 0.5);\n");
    s.push_str("    rsko_vs_out.rsko_pos = vec4<f32>(rsko_ndc, 0.0, 1.0);\n");
    for inp in inputs {
        if let Some(value) = &inp.value {
            s.push_str(&format!(
                "    rsko_vs_out.rsko_in_{loc} = {value};\n",
                loc = inp.location
            ));
        }
    }
    s.push_str("    return rsko_vs_out;\n}\n");
    s
}

fn uniform_field_kind(name: &str, ty: &TypeInner) -> Option<UniformFieldKind> {
    let (components, int) = match ty {
        TypeInner::Scalar(s) => (1u8, s.kind != ScalarKind::Float),
        TypeInner::Vector { size, scalar } => (*size as u8, scalar.kind != ScalarKind::Float),
        _ => return None,
    };
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "u_resolution" | "resolution" | "iresolution" | "u_viewport" | "viewport" | "u_res"
        | "res" | "u_screen_size" => Some(UniformFieldKind::Resolution { components, int }),
        "u_time" | "time" | "itime" | "rsko_time" => {
            Some(UniformFieldKind::Time { components, int })
        }
        "u_frame" | "frame" | "iframe" | "rsko_frame" => {
            Some(UniformFieldKind::Frame { components, int })
        }
        "u_rect" | "rect" | "rskorect" | "u_rect_size" => {
            Some(UniformFieldKind::Rect { components, int })
        }
        _ => None,
    }
}

fn collect_uniform_fields(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
) -> Vec<UniformField> {
    let mut fields = Vec::new();
    if let TypeInner::Struct { members, .. } = &module.types[ty].inner {
        for m in members {
            let Some(name) = m.name.as_deref() else {
                continue;
            };
            let member_ty = &module.types[m.ty].inner;
            if let Some(kind) = uniform_field_kind(name, member_ty) {
                fields.push(UniformField {
                    offset: m.offset,
                    kind,
                });
            }
        }
    }
    fields
}

fn is_rsko_uniform(module: &naga::Module, var: &naga::GlobalVariable) -> bool {
    if var.name.as_deref() == Some("rsko_u") {
        return true;
    }
    if let TypeInner::Struct { members, .. } = &module.types[var.ty].inner {
        let mut has_res = false;
        let mut has_rect = false;
        let mut has_time = false;
        for m in members {
            match m.name.as_deref() {
                Some("iResolution") => has_res = true,
                Some("rskoRect") => has_rect = true,
                Some("iTime") => has_time = true,
                _ => {}
            }
        }
        if has_res && has_rect && has_time {
            return true;
        }
    }
    false
}

fn classify_resource(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    space: &AddressSpace,
    layouter: &naga::proc::Layouter,
    var_name: Option<&str>,
) -> Result<ShaderResource, String> {
    match *space {
        AddressSpace::Uniform => {
            let raw = layouter[ty].size;
            let size = raw.max(16).div_ceil(16) * 16;
            let fields = match &module.types[ty].inner {
                TypeInner::Struct { .. } => collect_uniform_fields(module, ty),
                other => var_name
                    .and_then(|name| uniform_field_kind(name, other))
                    .map(|kind| vec![UniformField { offset: 0, kind }])
                    .unwrap_or_default(),
            };
            Ok(ShaderResource::Uniform { size, fields })
        }
        AddressSpace::Storage { access } => {
            let raw = layouter[ty].size;
            let size = raw.max(1024).div_ceil(16) * 16;
            Ok(ShaderResource::Storage {
                size,
                read_only: !access.contains(StorageAccess::STORE),
            })
        }
        AddressSpace::Handle => match &module.types[ty].inner {
            TypeInner::Image {
                dim,
                arrayed,
                class,
            } => {
                if matches!(class, ImageClass::External) {
                    return Err("external textures are not supported".into());
                }
                Ok(ShaderResource::Texture {
                    dim: *dim,
                    arrayed: *arrayed,
                    class: *class,
                })
            }
            TypeInner::Sampler { comparison } => Ok(ShaderResource::Sampler {
                comparison: *comparison,
            }),
            other => Err(format!("unsupported handle resource type {other:?}")),
        },
        ref other => Err(format!(
            "unsupported shader resource address space {other:?}"
        )),
    }
}

fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(e) = cur {
        out.push_str(": ");
        out.push_str(&e.to_string());
        cur = e.source();
    }
    out
}

fn finalize_module(mut module: naga::Module) -> Result<CompiledShader, String> {
    let mut layouter = naga::proc::Layouter::default();
    layouter
        .update(module.to_ctx())
        .map_err(|e| format!("type layout error: {e}"))?;

    let ep_idx = module
        .entry_points
        .iter()
        .position(|ep| ep.stage == ShaderStage::Fragment)
        .ok_or_else(|| "no fragment entry point found".to_string())?;
    let (inputs, _) = {
        let ep = &module.entry_points[ep_idx];
        inspect_fragment_result(&module, &ep.function.result)?;
        let inputs = collect_fragment_inputs(&module, &ep.function)?;
        (inputs, ())
    };

    let handles: Vec<naga::Handle<naga::GlobalVariable>> =
        module.global_variables.iter().map(|(h, _)| h).collect();
    let mut next_binding = 1u32;
    let mut bindings = Vec::new();
    for h in handles {
        let (ty, space, has_binding, is_rsko, var_name) = {
            let var = &module.global_variables[h];
            if var.binding.is_none() {
                continue;
            }
            (
                var.ty,
                var.space,
                var.binding.is_some(),
                is_rsko_uniform(&module, var),
                var.name.clone(),
            )
        };
        if !has_binding {
            continue;
        }
        if is_rsko {
            module.global_variables[h].binding = Some(naga::ResourceBinding {
                group: 0,
                binding: 0,
            });
            continue;
        }
        let binding = next_binding;
        next_binding = next_binding
            .checked_add(1)
            .ok_or_else(|| "too many shader resources".to_string())?;
        let resource = classify_resource(&module, ty, &space, &layouter, var_name.as_deref())?;
        module.global_variables[h].binding = Some(naga::ResourceBinding { group: 0, binding });
        bindings.push(ShaderBinding { binding, resource });
    }

    // Enable optional capabilities that may be available on the device; wgpu
    // still validates the generated WGSL against the adapter's real features
    // when creating the pipeline.
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::SHADER_FLOAT16_IN_FLOAT32
            | naga::valid::Capabilities::CUBE_ARRAY_TEXTURES,
    );
    let info = validator
        .validate(&module)
        .map_err(|e| format!("shader validation failed: {}", error_chain(&e)))?;
    let wgsl =
        naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty())
            .map_err(|e| format!("WGSL generation failed: {e}"))?;
    let vertex_wgsl = if inputs.is_empty() {
        None
    } else {
        Some(build_vertex_wgsl(&inputs))
    };
    Ok(CompiledShader {
        wgsl,
        vertex_wgsl,
        bindings,
    })
}

/// Small in-process cache of compiled GLSL sources. Repeated DCS/background
/// shader setup with the same source avoids another glslangValidator/naga run.
fn compile_cache() -> &'static Mutex<HashMap<u64, Result<CompiledShader, String>>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Result<CompiledShader, String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn source_hash(src: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in src.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn compile_prepared(full: &str) -> Result<CompiledShader, String> {
    let key = source_hash(full);
    if let Ok(cache) = compile_cache().lock() {
        if let Some(cached) = cache.get(&key) {
            return cached.clone();
        }
    }
    let result = match glslang_to_module(full).and_then(finalize_module) {
        Ok(c) => Ok(c),
        Err(glslang_err) => match naga_glsl_to_module(full).and_then(finalize_module) {
            Ok(c) => Ok(c),
            Err(naga_err) => Err(format!("glslang: {glslang_err}; naga GLSL: {naga_err}")),
        },
    };
    if let Ok(mut cache) = compile_cache().lock() {
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(key, result.clone());
    }
    result
}

/// Compile a custom shader source to WGSL. Auto-detects Shadertoy-style
/// `mainImage` shaders versus full GLSL 450 fragment shaders with their own
/// `void main()`.
pub fn compile_glsl_fragment(user: &str) -> Result<CompiledShader, String> {
    if user.trim().is_empty() {
        return Err("empty shader source".into());
    }
    let shadertoy = detect_shadertoy(user);
    let rewritten = rewrite_legacy_texture_calls(user);
    let expanded = split_combined_samplers(&rewritten)?;
    let full = if shadertoy {
        wrap_shadertoy(&expanded)
    } else {
        wrap_full(&expanded)
    };
    compile_prepared(&full)
}

/// Compile explicitly selecting the mode ("shadertoy", "full" or anything else
/// for auto-detection).
pub fn compile_glsl_with_mode(user: &str, mode: &str) -> Result<CompiledShader, String> {
    if user.trim().is_empty() {
        return Err("empty shader source".into());
    }
    let shadertoy = match mode {
        "shadertoy" => true,
        "full" => false,
        _ => detect_shadertoy(user),
    };
    let rewritten = rewrite_legacy_texture_calls(user);
    let expanded = split_combined_samplers(&rewritten)?;
    let full = if shadertoy {
        wrap_shadertoy(&expanded)
    } else {
        wrap_full(&expanded)
    };
    compile_prepared(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_shader(wgsl: &str) -> CompiledShader {
        CompiledShader {
            wgsl: wgsl.to_string(),
            vertex_wgsl: None,
            bindings: Vec::new(),
        }
    }

    #[test]
    fn compiles_shadertoy_style_glsl() {
        let shader = r#"
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = fragCoord / iResolution.xy;
    vec3 col = 0.5 + 0.5 * cos(iTime + uv.xyx + vec3(0.0, 2.0, 4.0));
    fragColor = vec4(col, 1.0);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("shader should compile");
        assert!(compiled.wgsl.contains("fn mainImage"));
        assert!(compiled.wgsl.contains("fn main"));
        assert!(!compiled.wgsl.contains("#version"));
    }

    #[test]
    fn compiles_bundled_example_shader() {
        let compiled = compile_glsl_fragment(include_str!("../../examples/plasma.glsl"))
            .expect("example plasma shader should compile");
        assert!(compiled.wgsl.contains("fn mainImage"));
    }

    #[test]
    fn compiles_full_glsl450_fragment_shader() {
        let shader = r#"#version 450 core
layout(location = 0) out vec4 color;
struct Palette { vec3 a; vec3 b; };
float wave(float x) { return 0.5 + 0.5 * sin(x); }
void main() {
    Palette p = Palette(vec3(0.1, 0.2, 0.3), vec3(0.9, 0.5, 0.2));
    float acc = 0.0;
    for (int i = 0; i < 4; i++) {
        switch (i) {
            case 0: acc += wave(gl_FragCoord.x * 0.1 + iTime); break;
            case 1: acc += wave(gl_FragCoord.y * 0.1); break;
            default: acc += 0.25 * float(i); break;
        }
    }
    vec2 uv = gl_FragCoord.xy / iResolution.xy;
    color = vec4(mix(p.a, p.b, clamp(acc, 0.0, 1.0)) * uv.x, 1.0);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("full GLSL 450 should compile");
        assert!(compiled.wgsl.contains("@fragment") && compiled.wgsl.contains("fn main"));
    }

    #[test]
    fn compiles_full_glsl_with_implicit_output() {
        let shader = r#"
void main() {
    gl_FragColor = vec4(gl_FragCoord.xy / iResolution.xy, 0.5, 1.0);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("implicit output should compile");
        assert!(compiled.wgsl.contains("@fragment"));
    }

    #[test]
    fn compiles_full_glsl_with_uniforms_textures_and_storage() {
        let shader = r#"#version 450 core
uniform float u_time;
uniform vec2 u_resolution;
layout(set = 0, binding = 0) uniform Params { vec4 tint; } params;
layout(std430, set = 0, binding = 1) buffer Data { float values[]; } data;
layout(set = 0, binding = 2) uniform sampler2D u_tex;
layout(set = 0, binding = 3, rgba8) uniform image2D u_img;
layout(location = 0) out vec4 fragColor;
void main() {
    vec2 uv = gl_FragCoord.xy / u_resolution;
    vec4 t = texture(u_tex, uv);
    data.values[0] = params.tint.r;
    fragColor = (t * params.tint + imageLoad(u_img, ivec2(0, 0))) * sin(u_time);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("advanced full shader should compile");
        assert!(compiled.bindings.len() >= 5, "{:?}", compiled.bindings);
        let uniform_fields: Vec<&UniformField> = compiled
            .bindings
            .iter()
            .filter_map(|b| match &b.resource {
                ShaderResource::Uniform { fields, .. } => Some(fields),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(uniform_fields
            .iter()
            .any(|f| matches!(f.kind, UniformFieldKind::Time { .. })));
        assert!(uniform_fields
            .iter()
            .any(|f| matches!(f.kind, UniformFieldKind::Resolution { .. })));
        assert!(compiled
            .bindings
            .iter()
            .any(|b| matches!(b.resource, ShaderResource::Texture { .. })));
        assert!(compiled
            .bindings
            .iter()
            .any(|b| matches!(b.resource, ShaderResource::Sampler { .. })));
        assert!(compiled
            .bindings
            .iter()
            .any(|b| matches!(b.resource, ShaderResource::Storage { .. })));
    }

    #[test]
    fn compiles_full_glsl_with_fragment_interpolants() {
        let shader = r#"#version 450 core
in vec2 uv;
flat in int idx;
out vec4 color;
void main() {
    color = vec4(uv, float(idx), 1.0);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("varying shader should compile");
        let vtx = compiled
            .vertex_wgsl
            .expect("fragment inputs require synthesized vertex stage");
        assert!(vtx.contains("@vertex"));
        assert!(vtx.contains("@location(0)"));
        assert!(vtx.contains("@interpolate(flat)"));
        assert!(compiled.wgsl.contains("@fragment"));
    }

    #[test]
    fn supports_frag_depth_and_legacy_names() {
        let shader = r#"
uniform sampler2D u_tex;
void main() {
    gl_FragDepth = 0.5;
    gl_FragColor = texture2D(u_tex, gl_FragCoord.xy / iResolution.xy);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("legacy-style names should compile");
        assert!(compiled.wgsl.contains("@fragment"));
    }

    #[test]
    fn naga_fallback_prelude_helpers_generate_valid_wgsl() {
        let shader = r#"#version 450 core
layout(location = 0) out vec4 color;
void main() {
    float ipart;
    float frac = modf(gl_FragCoord.x, ipart);
    int exp;
    float mant = frexp(gl_FragCoord.x + 1.0, exp);
    ivec2 e2;
    vec2 m2 = frexp(gl_FragCoord.xy, e2);
    vec2 i2;
    vec2 f2 = modf(gl_FragCoord.xy, i2);
    int bits = bitCount(int(gl_FragCoord.x));
    color = vec4(
        frac + mant + m2.x + f2.x,
        float(exp + e2.x + bits),
        float(isinf(gl_FragCoord.x)) + float(isnan(gl_FragCoord.y)),
        1.0
    );
}
"#;
        let rewritten = rewrite_legacy_texture_calls(shader);
        let expanded = split_combined_samplers(&rewritten).unwrap();
        let full = wrap_full(&expanded);
        let compiled = naga_glsl_to_module(&full)
            .and_then(finalize_module)
            .expect("naga fallback prelude helpers should compile");
        naga::front::wgsl::parse_str(&compiled.wgsl)
            .expect("naga fallback prelude helpers should generate valid WGSL");
    }

    #[test]
    fn naga_fallback_compiles_all_example_shaders() {
        for (name, src) in [
            ("plasma", include_str!("../../examples/plasma.glsl")),
            ("full", include_str!("../../examples/full.glsl")),
            (
                "cube_triangle",
                include_str!("../../examples/cube_triangle.glsl"),
            ),
            (
                "rgb_triangle",
                include_str!("../../examples/rgb_triangle.glsl"),
            ),
        ] {
            let rewritten = rewrite_legacy_texture_calls(src);
            let expanded = split_combined_samplers(&rewritten).unwrap();
            let full = if detect_shadertoy(&expanded) {
                wrap_shadertoy(&expanded)
            } else {
                wrap_full(&expanded)
            };
            let result = naga_glsl_to_module(&full).and_then(finalize_module);
            let compiled = result.unwrap_or_else(|e| panic!("{name} failed: {e}"));
            naga::front::wgsl::parse_str(&compiled.wgsl)
                .unwrap_or_else(|e| panic!("{name} generated invalid WGSL: {e}"));
            if let Some(vertex) = &compiled.vertex_wgsl {
                naga::front::wgsl::parse_str(vertex)
                    .unwrap_or_else(|e| panic!("{name} generated invalid vertex WGSL: {e}"));
            }
            if name == "full" {
                let fields: Vec<&UniformField> = compiled
                    .bindings
                    .iter()
                    .filter_map(|b| match &b.resource {
                        ShaderResource::Uniform { fields, .. } => Some(fields),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                assert!(fields
                    .iter()
                    .any(|f| matches!(f.kind, UniformFieldKind::Time { .. })));
                assert!(fields
                    .iter()
                    .any(|f| matches!(f.kind, UniformFieldKind::Resolution { .. })));
            }
        }
    }

    #[test]
    fn compiles_bundled_full_example_shader() {
        let compiled = compile_glsl_fragment(include_str!("../../examples/full.glsl"))
            .expect("example full GLSL shader should compile");
        assert!(compiled.wgsl.contains("@fragment"));
        let fields: Vec<&UniformField> = compiled
            .bindings
            .iter()
            .filter_map(|b| match &b.resource {
                ShaderResource::Uniform { fields, .. } => Some(fields),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(fields
            .iter()
            .any(|f| matches!(f.kind, UniformFieldKind::Time { .. })));
        assert!(fields
            .iter()
            .any(|f| matches!(f.kind, UniformFieldKind::Resolution { .. })));
    }

    #[test]
    fn shadertoy_keeps_standard_uniform_binding() {
        let compiled = compile_glsl_fragment(include_str!("../../examples/plasma.glsl"))
            .expect("example plasma shader should compile");
        assert!(compiled.bindings.is_empty());
        assert!(compiled.wgsl.contains("@binding(0)"));
        assert!(compiled.wgsl.contains("rsko_u"));
    }

    #[test]
    fn compiles_glsl450_builtin_workarounds() {
        let shader = r#"#version 450 core
uniform sampler2DShadow u_shadow;
uniform samplerCubeArray u_cube;
layout(location = 0) out vec4 color;
void main() {
    int bits = bitCount(uint(gl_FragCoord.x)) + bitCount(int(gl_FragCoord.y));
    ivec2 vbits = bitCount(uvec2(gl_FragCoord.xy));
    bvec2 nan_mask = isnan(gl_FragCoord.xy);
    bool inf = isinf(gl_FragCoord.x);
    float ipart;
    float frac = modf(gl_FragCoord.x, ipart);
    int exp;
    float mant = frexp(gl_FragCoord.x + 1.0, exp);
    vec4 cube = texture(u_cube, vec4(0.5, 0.5, 0.5, 0.0));
    float sh = texture(u_shadow, vec3(0.5));
    color = vec4(float(bits + vbits.x) + frac + mant + sh, float(exp), cube.r, float(inf) + float(nan_mask.x));
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("GLSL 450 builtins should compile");
        assert!(compiled.wgsl.contains("@fragment"));
        assert!(compiled.bindings.iter().any(|b| matches!(
            b.resource,
            ShaderResource::Texture {
                dim: naga::ImageDimension::Cube,
                ..
            }
        )));
    }

    #[test]
    fn rewrites_legacy_glsl_constructs() {
        let shader = r#"#version 330
uniform sampler2D u_tex;
varying vec2 uv;
out vec4 outColor;
void main() {
    outColor = texture2D(u_tex, uv);
}
"#;
        let compiled = compile_glsl_fragment(shader).expect("legacy GLSL should compile");
        assert!(compiled.vertex_wgsl.is_some());
        assert!(compiled.wgsl.contains("@fragment"));
    }

    #[test]
    fn rejects_invalid_glsl() {
        assert!(
            compile_glsl_fragment("void mainImage(out vec4 c, in vec2 p) { c = nope; }").is_err()
        );
        assert!(compile_glsl_fragment("").is_err());
        assert!(compile_glsl_fragment(
            "#version 450 core\nlayout(location=0) out vec4 a; layout(location=1) out vec4 b;\nvoid main(){ a=vec4(1); b=vec4(0); }"
        )
        .is_err());
    }

    #[test]
    fn async_compile_fills_placeholder_and_ignores_stale_results() {
        let mut store = ShaderStore::new();
        let now = Instant::now();
        let (id, uid) = store.reserve(5, 8, 4, false, 10, 2, now);
        assert_eq!(id, 5);
        assert!(store.placements()[0].shader.is_none());
        assert!(store.finish_compile(uid, Ok(dummy_shader("wgsl"))));
        assert!(store.placements()[0].wgsl().contains("wgsl"));
        // A result arriving after delete/clear is ignored.
        assert!(store.delete(5));
        assert!(!store.finish_compile(uid, Ok(dummy_shader("late"))));
        assert!(store.placements().is_empty());
        // Compile errors remove the placeholder.
        let (_, uid2) = store.reserve(6, 8, 4, false, 0, 0, now);
        assert!(store.finish_compile(uid2, Err("bad".into())));
        assert!(store.placements().is_empty());
    }

    #[test]
    fn store_sets_replaces_deletes_and_limits() {
        let mut store = ShaderStore::new();
        let now = Instant::now();
        let id = store.set(0, dummy_shader("wgsl"), 10, 5, false, 3, 2, now);
        assert_eq!(id, 1);
        assert_eq!(store.placements().len(), 1);
        let p = &store.placements()[0];
        assert_eq!((p.cols, p.rows, p.anchor_abs, p.col), (10, 5, 3, 2));
        // Replacing the same id keeps one placement.
        let id2 = store.set(1, dummy_shader("wgsl2"), 4, 2, false, 0, 0, now);
        assert_eq!(id2, 1);
        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements()[0].cols, 4);
        assert!(store.delete(1));
        assert!(store.placements().is_empty());
        // Alt clear only removes alt placements.
        store.set(2, dummy_shader("a"), 1, 1, true, 0, 0, now);
        store.set(3, dummy_shader("b"), 1, 1, false, 0, 0, now);
        store.clear_alt();
        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements()[0].id, 3);
    }
}
