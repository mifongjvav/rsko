<p align="center">
  <img src="assets/logo.svg" width="128" alt="rsko logo">
</p>

# rsko

[中文](README.md) | English

[![License](https://img.shields.io/badge/license-MPL--2.0-blue.svg)](LICENSE)
[![Version](https://img.shields.io/badge/version-0.4.2-informational.svg)](Cargo.toml)
![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)
![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20WebGPU-lightgrey.svg)
[![Build](https://img.shields.io/github/actions/workflow/status/mifongjvav/rsko/build.yml?branch=main&label=build)](https://github.com/mifongjvav/rsko/actions/workflows/build.yml)

rsko is a GPU terminal emulator written in Rust and wgpu, primarily targeting Linux/Wayland with experimental support for Windows and the browser (WebGPU / wasm32). It supports a single-window multi-tab interface, stacked-card and 3D cube overview switchers, unlimited scrollback, search, Sixel, in-terminal GLSL shaders, and native extensions.

## Features

- **GPU rendering**: wgpu linear-light HDR pipeline (Vulkan/OpenGL ES, Direct3D 12, WebGPU); FreeType fonts with rustybuzz ligatures; Nerd Font/CJK/Emoji fallback; procedurally drawn block elements and box-drawing characters; Sixel images.
- **Terminal**: common VT/ANSI sequences, true color, alternate screen, bracketed paste, synchronized output 2026, Kitty keyboard protocol, mouse reporting, wide characters/combining marks, DECSCUSR; OSC 52/8/7/133; Linux/Wayland, Windows, and browser clipboard support.
- **Search and links**: incremental `Ctrl+Shift+F` search (regex, case sensitivity, whole word, OSC 133 command-block scope); URLs and local paths with wavy hover underlines, opened with `Ctrl+Click` or `Ctrl+Shift+U`; `Ctrl+Shift+P` copies the path and `Ctrl+Shift+X` copies command output.
- **Tabs and overview**: `Ctrl+Shift+O` opens the overview, stacked cards by default, with `S` switching to the 3D cube style; live tab previews; on Unix, tabs can be dragged out into standalone windows or moved between rsko windows.
- **Background and entry animation**: disabled by default (`kind = "none"`), with optional per-tab image, GLSL, or video backgrounds (video requires `ffmpeg`/`ffprobe`); supports `cover` / `contain` / `stretch` / `center` / `tile` cropping, position, offset, scale, opacity, dimming, and blur; on entry or tab switch terminal text fades in and grows up from small by default (Hyprland-style spring scaling), and a configured background fades in and zooms down from large.
- **Motion**: `ui.spring_animations` elastic animations (on by default: scaling, slides, switching, cursor moves, and automatic output scrolling overshoot and bounce back; manual wheel/page scrolling stays smoothly damped without bounce); Neovide-style cursor spring, trails, and particles; smooth scrolling; new-text fade-in; ANSI blink fade-in/fade-out; fixed-cadence frame pacing.
- **In-terminal GLSL shaders**: `rsko-cli shader` renders a fragment shader live inside the terminal grid with built-in `iTime`, `iResolution`, and other uniforms; see [docs/en/custom-shaders.md](docs/en/custom-shaders.md) for the protocol and examples.
- **Native extensions**: ABI v2 dynamic-library extensions that can hot-edit config, intercept input/output, operate on tabs, and draw overlays; see [docs/en/extensions.md](docs/en/extensions.md) for formats and APIs.
- **Tools**: `rsko-cli` provides Sixel image output, GLSL shader DCS, ANSI tests, and a nested Wayland WM toggle; the repo also includes man pages, fish/bash/zsh completions, and a desktop entry.

## Quick start

Requirements: Rust 1.88+, FreeType 2, fontconfig, Wayland client libraries, and a Vulkan or OpenGL ES driver. On Arch Linux:

```bash
sudo pacman -S --needed base-devel rustup pkgconf \
  freetype2 fontconfig libxkbcommon wayland mesa vulkan-icd-loader \
  ttf-cascadia-code noto-fonts-cjk noto-fonts-emoji
```

```bash
cargo build --release
./target/release/rsko
```

`rsko-cli` is built alongside it at `target/release/rsko-cli`. The default config uses `Cascadia Code NF`, `Noto Sans Mono CJK SC`, and `Noto Color Emoji`; missing fonts fall back to a system monospace font. On Linux, first launch writes `applications/rsko.desktop` and hicolor icons under `$XDG_DATA_HOME`; disable this with `RSKO_NO_DESKTOP_INTEGRATION=1`.

### Browser (WebGPU / wasm32, experimental)

The browser must support WebGPU and serve the page over HTTP(S) (the clipboard API requires `localhost` or HTTPS). Building requires the `wasm32-unknown-unknown` target and a `wasm-bindgen-cli` version matching `Cargo.lock`:

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.131 --locked
./web/build.sh
python3 web/serve.py 8080
```

- `http://localhost:8080/?pty=/ws`: connects to a local real shell (`web/serve.py` serves the static page and bridges `/ws` to a PTY).
- `http://localhost:8080/`: uses the built-in demo shell (`help` lists commands).
- The page reads `/rsko.toml` at startup (`serve.py` serves your user config first; override with `?config=URL`); refresh the page after editing config. Hot reload is not supported.
- The browser build uses Canvas2D fonts and falls back to the naga GLSL frontend when `glslangValidator` is unavailable (the bundled example shaders work). Native extensions, client/server mode, and cross-window tab dragging are unavailable; IME and browser-reserved shortcuts are limited.

### Windows (experimental)

Run `cargo build --release` and then `target\release\rsko.exe`. Defaults are `Consolas` + `Microsoft YaHei UI` fallback, `pwsh.exe`/`powershell.exe`/`cmd.exe`, `opacity = 0.5`, and `backdrop = "mica"`; Windows 10 falls back to Acrylic client-area blur. GPU backends are probed in DX12 → Vulkan → OpenGL order and can be selected with `WGPU_BACKEND`. Full GLSL compilation needs `glslangValidator.exe` (next to `rsko.exe` or set via `RSKO_GLSLANG`); otherwise it falls back to naga.

## Configuration

First launch creates `$XDG_CONFIG_HOME/rsko/rsko.toml` (`~/.config/rsko/rsko.toml` by default; `%APPDATA%\rsko\rsko.toml` on Windows). The repository's [`rsko.toml`](rsko.toml) is the fully commented default config. Changes hot-reload in about 0.4 seconds; `shell` changes and switching a window from opaque to transparent require a restart. See [docs/en/configuration.md](docs/en/configuration.md) for all options, hot-reload behavior, and transparency/blur (niri) setup, and [docs/en/keybindings.md](docs/en/keybindings.md) for keybindings.

On Unix, first launch automatically starts `rsko --server` in the background; later launches fork new windows from the server, reusing preloaded config and fonts. See `man ./man/rsko.1` for details.

## CLI and environment variables

```text
rsko [--config FILE] [-C DIR] [-e COMMAND...]
rsko --server [--config FILE] [--socket PATH]
```

`RSKO_GPU_POWER=high|low|auto` controls the GPU power preference, `WGPU_BACKEND` selects a backend, `RSKO_GLSLANG` sets the `glslangValidator` path, and `RUST_LOG=rsko=debug` enables debug logging. See [`man/rsko.1`](man/rsko.1) for the full reference.

## Testing and development

```bash
cargo test --locked
cargo test --locked -p extension-wayland-wm
./target/release/rsko-cli ansi-test
```

There are currently 132 unit tests (127 in the root package + 5 in `rsko-cli`) and 10 plugin tests. Architecture and implementation notes are in [docs/en/architecture.md](docs/en/architecture.md) and [AGENTS.md](AGENTS.md).

## Known limitations

- No split panes or session save/restore; Sixel is the only image protocol; cross-window tab dragging relies on a Unix socket and `SCM_RIGHTS` within the same user/machine.
- No BiDi / RTL reordering; search matches line by line; OSC 133 prompt jumps, scoped search, and copying command output require the shell to emit A/B/C/D marks.
- Transparent windows depend on the compositor; rsko does not request blur itself, so the compositor needs a window rule for `app-id=rsko` (niri example in [docs/en/configuration.md](docs/en/configuration.md)).
- A few rare DEC/ANSI extensions are unimplemented (SGR 51/52, font selection, proportional spacing, double-width/double-height lines, DEC rectangular operations, selective erase, DRCS, and the standalone modifyOtherKeys 2048 path).
- On Linux, clipboard access relies on `wl-copy`/`wl-paste` with `xclip`/`xsel` fallbacks; the alternate screen has no scrollback, and the wheel is translated into arrow keys.
- The browser build lacks native extensions, client/server mode, cross-window tab dragging, and config hot reload; it uses Canvas2D fonts, and IME and browser-reserved shortcuts are limited.

## License

Mozilla Public License 2.0 (MPL-2.0), see [`LICENSE`](LICENSE). Behavior, config naming, and protocol design reference kitty, foot, and neovide; the code is an original Rust implementation. The One Half Dark palette comes from Son A. Pham's [onehalf](https://github.com/sonph/onehalf) (MIT); see [docs/en/configuration.md](docs/en/configuration.md) for palette notes.
