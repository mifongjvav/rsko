# Architecture overview

[中文](../architecture.md) | English

```text
src/
  main.rs          CLI, logging, event loop startup; wasm entry (#[wasm_bindgen(start)])
  bin/rsko-cli/    rsko-cli tools (Sixel images, GLSL shader DCS, ANSI test, WM toggle)
  font_wasm.rs     wasm font backend (Canvas 2D metrics/rasterization + browser font fallback)
  pty_wasm.rs      wasm terminal backend (built-in demo shell / WebSocket raw-bytes PTY + resize frames)
  extensions_wasm.rs  no-op wasm extension stubs
  web/             browser page (index.html), wasm build script (build.sh), local PTY bridge (serve.py)
  config.rs        TOML config structs, defaults, validation, first-run generation
  keybindings.rs   keybinding parsing/matching and Linux/Windows styles
  theme.rs         One Half Dark, packed colors (RGB/palette/default), sRGB <-> linear light
  extensions/
    mod.rs         extension loading (dlopen/LoadLibrary), ABI checks, host API, hooks/event queue
    manifest.rs    extensions.toml parsing, get.binary/command/git installation and caching
    abi.rs         C ABI v2 structs/constants (matches include/rsko_ext.h and sdk/rsko-ext)
  term/
    cell.rs        16-byte Cell, Row, sparse per-row extras (grapheme/underline color/link)
    mod.rs         Terminal core: grid, cursor, scrolling, alternate screen, modes, resize/reflow
    parser.rs      vte::Perform implementation: CSI/OSC/ESC/DCS, SGR, query responses
    input.rs       legacy encoding + Kitty keyboard protocol encoding
  font.rs          fontdb discovery, FreeType (raw FFI) rasterization, rustybuzz shaping
  search.rs        incremental scrollback search/indexing and word selection helpers
  server.rs        Unix-socket client/server: preloaded config/fonts, forked window process
  pty.rs           portable-pty shell launch, PTY reader/writer threads, winit event proxy
  renderer.rs      wgpu surface/pipelines/linear scene/glyph atlas/final sRGB composite
  app/
    mod.rs         winit ApplicationHandler, state, layout, animation clock
    background.rs  image/GLSL/video background loading, per-tab config, entry animation, ffmpeg video thread
    anim.rs        easing and elastic/rebound helpers (ui.spring_animations)
    input.rs       keyboard/IME/mouse/selection/menu/scrolling interaction
    links.rs       URL/local-path detection, link actions, OSC 133 command-output extraction
    clipboard.rs   system clipboard (wl-clipboard/xclip/xsel and Win32) and OSC 52
    render.rs      per-frame display list: cells, shaped runs, decorations, cursor, scrollbar, find bar, menu
include/
  rsko_ext.h       C ABI header for extension authors
sdk/rsko-ext/      Rust extension SDK (safe traits + export_extension! macro)
examples/extension-demo/         buildable example cdylib extension
examples/extension-notify/       test plugin that sends an XDG notification at startup
examples/extension-wayland-wm/   nested Wayland compositor/WM plugin inside the terminal grid
shaders/
  ui.wgsl          rounded rect, outline, gradient, glow/shadow SDFs
  glyph.wgsl       glyph atlas sampling (grayscale text + color emoji)
  blit.wgsl        linear HDR scene -> sRGB surface composite (supports premultiplied alpha)
```

## Elastic animations

- `ui.spring_animations` (enabled by default) controls the rebound effect: `app/anim.rs` provides overshooting back-out progress, an analytic under-damped spring step, and easing helpers; slide/scale/shift animations use elastic progress, automatic smooth output scrolling (`ScrollAnim.elastic`) and the four cursor corners use under-damped springs (manual wheel/jump scrolling resets to non-elastic), overview stack scrolling and cube rotation/pitch/zoom use lower damping, and background/text entry uses the Hyprland spring when enabled. Opacity fades stay monotonic.

## Backgrounds and entry animation

- Background assets are managed by `app/background.rs`: images are decoded through `image` into `ImageData`, GLSL goes through the `term/shaders.rs` pipeline and cache, and videos stream raw RGBA frames from an `ffmpeg` worker thread via `UserEvent::BackgroundFrame`.
- Before the scene pass, `Renderer` draws the background layer (with cover/contain/stretch/center/tile cropping, offset, scale, dim, blur, and opacity). While the entry animation runs, terminal foreground content renders into a transparent Rgba16Float offscreen texture and is composited with the inverse scale (background large-to-small, text small-to-large) and a fade-in; after settling it returns to the single-pass path and releases the offscreen texture. The scale mirrors Hyprland's `easy` spring (with a slight overshoot bounce) and the fade uses the independent `almostLinear` bezier over about 30% of the duration.

## Memory model

- `Cell` is a fixed 16 bytes: `char` 4 + `fg` 4 + `bg` 4 + `meta` (attributes/width) 4. Colors use packed RGB / palette index / default values, so palette changes immediately affect existing content.
- Rare data such as combining marks, explicit underline colors, and OSC 8 link IDs live in a sparse per-row `RowExtras`, keeping ordinary cells small.
- Scrollback is an unbounded `Vec<Row>`; clearing history (`CSI 3 J` or the context-menu clear) calls `shrink_to_fit()`.
- Font files are shared via `mmap` between FreeType and rustybuzz; weights/variants share mappings, and the server and window processes share file page cache instead of copying fonts onto the heap.
- Renderer memory: Vulkan keeps `MemoryHints::MemoryUsage` (8 MiB device suballocation chunks instead of the default 128 MiB); only the selected wgpu backend is initialized; the glyph atlas starts at 1024² and grows to 2048² as needed; full-window blur/TAA textures exist only during 3D cube overview or tab rotation, tab preview textures only while the overview is open, and `Frame` vertex buffers are reused across frames.
- Measured on Linux + NVIDIA Vulkan (default config, 954×1034 idle window): window PSS about 47–54 MiB (RSS about 113–118 MiB), including `nvidiactl` ~15 MiB, NVIDIA driver shared libraries ~15–20 MiB, heap ~9 MiB (about 5–6 MiB of which is host allocations from the driver), and the rsko binary ~7 MiB; `rsko --server` PSS ~3.5 MiB. Before optimization the same window was about 219 MiB PSS (128 MiB from Vulkan's default allocation and ~34 MiB from eagerly initializing GL/Mesa). Anonymous memory is about 15 MiB; 20k lines of output add about 20 MB.

## Rendering and glyph cache

- Each visible row is split into runs by font selection + foreground color, shaped with rustybuzz, and scaled to the exact cell width. Fonts like Cascadia Code that split ligatures into a main glyph plus an empty LIG placeholder still fill all N cells correctly.
- Shaping results are cached by `(font, cell count, text)` (up to 1024 entries per key, cleared on overflow). Rainbow output such as `fastfetch | lolcat` has a separate run per color character; cache hits avoid re-parsing fonts or running HarfBuzz.
- Glyphs are rasterized by FreeType into an `Rgba8UnormSrgb` atlas (1024² initial, grows to 2048² and clears/redraws when full), with 1 px transparent padding around each glyph to prevent linear-sampling bleed; if 2048² also fills, the atlas resets and rebuilds on the next frame without dropping glyphs.
- Color emoji bitmaps (for example Noto Color Emoji's fixed 136×128 bitmaps) are downscaled on the CPU with premultiplied area filtering to two cells wide before entering the atlas, avoiding oversized emoji or hard downscaling artifacts.

## Reference projects

`kitty`, `foot`, `neovide`, and similar projects serve only as references for behavior, configuration naming, rendering ideas, and protocol details; rsko is written from scratch in Rust and does not copy their source code, so there is no GPL licensing issue. The project is released under **MPL-2.0** (see [`LICENSE`](../../LICENSE)).
