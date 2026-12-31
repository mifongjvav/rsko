# In-terminal GLSL shaders

[中文](../custom-shaders.md) | English

A custom DCS sequence `ESC P + s <header>\n<GLSL source> ESC \` embeds and renders a GLSL fragment shader inside the terminal grid in real time.

On native builds, compiling a new shader on first render happens on a background thread (`glslangValidator`/naga), so terminal input and rendering do not stall; the browser build compiles synchronously because it has no worker threads. Identical sources hit a compilation cache. Shader sources support UTF-8 comments and CRLF line endings (the DCS payload is collected as raw bytes).

## Protocol

The header is whitespace-separated `key=value` pairs:

- `cmd=set|delete|clear`
- `id=<u32>`: `0` or omitted allocates an ID; a repeated ID replaces the old shader
- `cols=<columns>`, `rows=<rows>` in terminal cells
- `mode=auto|full|shadertoy`: defaults to `auto`; wraps as Shadertoy when `mainImage` is defined and `main` is absent, otherwise treats the source as full GLSL

## Supported features

- **Full GLSL 450 fragment shaders**: own `#version`/`void main()`, functions, structs, arrays, matrices, loops, `switch`, bit operations, derivatives, `discard`, custom output variables (`gl_FragColor` fallback and safe ignore of `gl_FragDepth`); `in` varyings get a synthesized fullscreen-quad vertex stage (`vec2` is uv inside the rect, scalar is u, int/uint is 0), so no vertex shader is required; legacy `varying` and `texture2D()` style are also accepted.
- **Built-ins and automatic bindings**: `iResolution` (vec3), `iTime` (float, seconds), `iFrame` (int), and `rskoFragCoord` are always available. Default uniforms named `u_time`/`time`, `u_frame`/`frame`, `u_resolution`/`resolution`/`u_viewport`, or `u_rect`/`rect` are populated every frame. Other default uniforms, custom uniform blocks, SSBO/storage buffers, `sampler2D`/`samplerCube`/shadow/integer samplers, and `image2D` storage images get bindings assigned automatically with lazily created default resources (white placeholder textures, zeroed SSBOs; writes never affect the terminal); combined samplers are split into texture + sampler.
- **Compilation pipeline**: prefers system `glslangValidator` (`-V -R --amb --aml`, e.g. Arch's `glslang`) to SPIR-V, then converts to WGSL through `naga` (`spv-in` + `wgsl-out`) and validates it. Without glslang it falls back to naga's `glsl-in`; the wasm browser build always uses this path, automatically adding `layout(binding=...)` for plain `uniform`/samplers and `layout(location=...)` for `in`/`out`, and mapping standalone uniforms to auto-filled resources. The bundled `examples/plasma.glsl`, `examples/full.glsl`, `examples/cube_triangle.glsl`, and `examples/rgb_triangle.glsl` all run in the browser build.
- **Output and animation**: fragment output is interpreted as sRGB, composited through an offscreen target with premultiplied alpha blending (`discard`/transparency reveal the terminal background); time starts when the shader is placed, and visible shaders trigger continuous redraws.
- **Layout and lifecycle**: regions are anchored to absolute rows/columns, move with text scrollback and smooth scrolling, and are clipped to the terminal grid; after display the cursor advances to the start of the row below the rect; `CSI 2J`, alternate-screen switches, and scrollback clear remove shaders; at most 32 shaders. Syntax errors are only logged and do not take over the terminal.

## Usage

Send shaders with `rsko-cli`:

```bash
./target/release/rsko-cli shader examples/plasma.glsl --id 1 --cols 50 --rows 20
./target/release/rsko-cli shader examples/full.glsl --id 2 --mode full --cols 50 --rows 20
./target/release/rsko-cli shader examples/cube_triangle.glsl --id 3 --mode full --cols 60 --rows 22
./target/release/rsko-cli shader examples/rgb_triangle.glsl --id 4 --cols 50 --rows 20
./target/release/rsko-cli shader --delete 1
./target/release/rsko-cli shader --clear
```

The legacy Python script `tools/rsko-shader.py` and PowerShell 5.1-compatible `tools/rsko-shader.ps1` remain available:

```powershell
.\tools\rsko-shader.ps1 examples\plasma.glsl -Id 1 -Cols 50 -Rows 20
.\tools\rsko-shader.ps1 -Clear
```

If execution policy blocks scripts, run `powershell -ExecutionPolicy Bypass -File .\tools\rsko-shader.ps1 ...`.

On Windows, full GLSL 450 compilation needs `glslangValidator.exe`: install the Vulkan SDK (or `glslang`), place `glslangValidator.exe` next to `rsko.exe`, or set `RSKO_GLSLANG`; otherwise rsko falls back to the naga frontend.

## Limitations

- No real external textures, `iChannel*`, or `iMouse`.
- No arbitrary custom vertex shaders (fragment only; `in` varyings use the synthesized vertex stage), no texture/sampler arrays, and no passing `sampler2D` as a function argument (combined samplers are rewritten as texture + sampler and constructors must appear directly in sampling calls).
- Limited by naga: `textureQueryLod`, `interpolateAt*`, `samplerBuffer`, `switch` fall-through, `imulExtended`/`umulExtended`, and a few other features are unsupported; advanced features such as shadow samplers may also be limited on the naga GLSL path.
