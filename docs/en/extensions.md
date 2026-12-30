# Extensions

[中文](../extensions.md) | English

rsko supports in-process native extensions (dynamic libraries, Rust `cdylib`, or C ABI shared libraries). Through the host API, extensions can modify config, intercept keyboard and PTY output, operate on tabs/windows/clipboard, and draw UI overlays.

`extensions.toml` lives in the same directory as `rsko.toml` (default `~/.config/rsko/extensions.toml`). The file is an array of extension objects; three equivalent forms are accepted: a top-level array `[ { ... } ]`, `extensions = [...]`, or `[[extensions]]` tables.

```toml
[
  {
    name = "demo",
    description = "Example extension",
    author = "someone",
    email = "someone@example.com",
    # Used with get.git = true: clone and build at startup
    git = "https://example.com/my-rsko-extension.git",
    get = { git = true },
    # Installed but not loaded by default; must set enabled = true explicitly
    enabled = true,
  },
  {
    name = "prebuilt",
    get = { binary = "f0VMRg..." }, # base64 of the dynamic library bytes
    sha256 = "0123...cdef",         # verified for get.binary; mismatch refuses to enable and logs a warning
    enabled = false,
  },
  {
    name = "downloaded",
    # Runs in the extensions.toml directory; must print !["path", ...]! (JSON string array) at the end
    get = { command = "my-downloader --output --print-path" },
    enabled = false,
  },
]
```

| Field              | Description                                                                                                                                                                                                                                                                                                                                                       |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`             | Extension name (required; also used as the install directory name)                                                                                                                                                                                                                                                                                                |
| `description`      | Optional description                                                                                                                                                                                                                                                                                                                                              |
| `git`              | Remote repository URL (required when `get.git = true`)                                                                                                                                                                                                                                                                                                            |
| `get.git`          | Boolean; when `true`, clones the top-level `git` URL and builds/installs it                                                                                                                                                                                                                                                                                       |
| `get.binary`       | Base64 of the dynamic library bytes (whitespace/newlines allowed)                                                                                                                                                                                                                                                                                                 |
| `get.command`      | Custom download command (string runs via `sh -c`/`cmd /C`, or string array is exec'd directly). The command must finally print `!["/path/a.so", ...]!` (a JSON string array; paths may be relative to the config directory); success requires parsing and copying the file. A dynamic library is chosen automatically                                             |
| `get.path`         | Loads a dynamic library directly from a local path (no download/copy/build): either the library file or a directory containing a single recognizable library; relative paths resolve against the directory containing `extensions.toml`. Loaded directly at startup without the background install flow or restart prompt (restart rsko after changing `enabled`) |
| `sha256`           | Optional. Only verified for `get.binary` against the decoded bytes; a mismatch refuses to enable and logs a warning. Ignored for `get.git`, `get.command`, and `get.path`                                                                                                                                                                                         |
| `author` / `email` | Author and optional email                                                                                                                                                                                                                                                                                                                                         |

Each entry's `get` must specify exactly one of `git = true` / `binary` / `command` / `path`; otherwise a warning is logged and the entry is skipped.

## Installation and loading

- **Background install/cache at startup does not block window display**: the window appears immediately; cached `enabled = true` extensions and `get.path` local extensions load immediately, while new or updated entries are installed/built by a background thread (logs still report `installing...` / `ready`). After all background work finishes, if at least one enabled extension was newly installed/updated, a modal "extensions installed" dialog appears (it does not claim "compiled" for entries that were only downloaded/copied/not built). Choose **Restart now** (`Enter` / `Y`) to apply changes or **Later** (`Esc` / `N` / click) to continue; restarting launches a new rsko process with the same config file, working directory, and initial `-e` command and closes the current window; the new process loads extensions immediately from cache. Changing `extensions.toml` still requires restarting rsko (`pkill -f 'rsko --server'` first if using the server).
- Installed under the user data directory `~/.local/share/rsko/extensions/<name>/` (`%APPDATA%\rsko\extensions\<name>\` on Windows). A fingerprint is written to the `.rsko-installed` cache marker; unchanged entries skip re-downloading/building. Edit the entry or delete the directory to force a reinstall.
- **Disabled by default.** Only entries with `enabled = true` load at startup (new entries not cached when this window started do not load in the current session and need a restart; `get.path` is local and loads immediately at startup when enabled).
- `get.git = true`: `git clone --depth 1` into a temp directory; if the repo root has `Cargo.toml`, runs `cargo build --release` and selects a cdylib from `target/release/` (`*.so` / `*.dll` / `*.dylib`, matched by `[lib] name` / package name when needed); otherwise tries `build.sh`, `Makefile`, or an existing library in the repo. The built artifact is copied to the install directory and temporary source/build directories are cleaned up.
- Download, build, or sha256 failures only log a warning and skip that extension without affecting the rest of rsko.
- Extensions run **in the same process as rsko** with full process permissions (filesystem, network, etc.); only enable trusted extensions. An extension crash can take down rsko.

## Extension API (ABI v2)

- The dynamic library exports `const RskoExtensionInfo *rsko_extension_entry(const RskoHostApi *host)`, returning ABI version (must be `2`), name, and callback table `RskoExtensionHooks`; the host verifies the ABI version and table size on load. ABI v2 is incompatible with v1; rebuild old example `.so` files with `cargo build --release -p extension-demo -p extension-notify -p extension-wayland-wm`.
- Callbacks (all optional): `on_early_init` (called after the extension loads and before the first PTY shell starts; safe to call `log`/`config_*`/`set_shell_env`/`wake`), `on_startup`, `on_shutdown`, `on_config_loaded`, `on_frame`, `on_render` (draw overlays on the full-window UI layer via host `draw_rect`/`draw_text`, unaffected by FXAA/TAA; `image_draw` draws images clipped to the terminal grid), `on_key` (non-zero consumes any key; `KeyEvent.keycode` provides the Linux evdev keycode), `on_mouse_move`/`on_mouse_button`/`on_mouse_wheel` (physical pixel coordinates; non-zero consumes the mouse move/button/wheel and prevents terminal selection, mouse reporting, and scrolling), `on_pty_output` (modify, shorten, or drop PTY output chunks in place), `on_tab_created`, `on_tab_closed`, `on_tab_activated`, `on_title_changed`, `on_cwd_changed`. `RenderInfo` also includes the active grid clip rect `grid_x/grid_y/grid_width/grid_height` (physical pixels).
- Host services: logging, `config_get`/`config_set` (dotted keys like `window.title`, `font.size`, `colors.background`, parsed/validated and hot-applied), tab count/list/info/create/close/activate, writing raw input to the active or a specified tab's PTY, setting the window title, requesting redraw, writing the clipboard, overlay rounded-rect and text drawing; plus `set_shell_env` (environment overrides for the current and future tab PTY shells), `wake` (thread-safe wake of the main event loop from extension background threads), and `image_upload`/`image_remove`/`image_draw` (register straight-alpha RGBA/BGRA images and draw them in the overlay layer clipped to the terminal grid, above terminal text/cursor and below rsko's own UI; max 8192×8192 / 64 MB per image).
- Rust extensions use the [`sdk/rsko-ext`](../../sdk/rsko-ext/src/lib.rs) SDK (safe traits and the `export_extension!` macro); C extensions use [`include/rsko_ext.h`](../../include/rsko_ext.h). See [`examples/extension-demo`](../../examples/extension-demo/src/lib.rs) for a complete example. Rust extension repos can set `crate-type = ["cdylib"]` in `Cargo.toml` and depend on `rsko-ext` (`rsko-ext = { git = "https://github.com/mifongjvav/rsko", package = "rsko-ext" }` or a local path). Build the example with `cargo build --release -p extension-demo`, producing `target/release/librsko_demo_extension.so` (suitable for `get.binary` base64 config tests; its default shortcut `Ctrl+Alt+F2` toggles the window title and draws an `EXT` overlay in the top-right corner).
- **Test plugin (sends an XDG notification at startup)**: [`examples/extension-notify`](../../examples/extension-notify/src/lib.rs) calls `notify-send` in `on_startup` to send an "rsko extension test notification" over the session D-Bus XDG Desktop Notifications interface (`org.freedesktop.Notifications.Notify`). Build with `cargo build --release -p extension-notify`, producing `target/release/librsko_notify_extension.so` (requires `notify-send`/libnotify and a running notification daemon). Create `extensions.toml` next to `rsko.toml` to test (replace the path with your repo path):

  ```toml
  [
    {
      name = "rsko-notify-test",
      description = "Send a test notification via the XDG notification protocol when rsko starts",
      author = "rsko",
      get = { path = "/path/to/rsko/target/release/librsko_notify_extension.so" },
      enabled = true
    }
  ]
  ```

  `get.path` needs no copy or build; restarting rsko loads the plugin and sends the test notification immediately without a restart prompt.

- **Nested Wayland compositor / window manager plugin**: [`examples/extension-wayland-wm`](../../examples/extension-wayland-wm/src/lib.rs) turns the current terminal grid into a minimal nested Wayland compositor/WM, rendering Wayland clients as floating windows over terminal text and making `fastfetch` report the WM as `rsko`.
  - Design: in `on_early_init`, the plugin creates a symlink `$XDG_RUNTIME_DIR/rsko-wm-<pid>` pointing at the host's `WAYLAND_DISPLAY` socket and sets the shell's `WAYLAND_DISPLAY` to that symlink. When enabled, the symlink is atomically switched to the nested socket inside the plugin process; on disable it switches back to the host socket. All processes started in that shell (including children of the existing shell) switch targets without re-injecting environment variables. The nested socket is owned by the rsko process, and `SO_PEERCRED`'s peer PID is `rsko`, so `fastfetch` reports `WM: rsko`.
  - Build: `cargo build --release -p extension-wayland-wm`, producing `target/release/librsko_wayland_wm.so`. Enable it in `extensions.toml` (replace the path with your repo path):

    ```toml
    [[extensions]]
    name = "wayland-wm"
    enabled = true
    get = { path = "/path/to/rsko/target/release/librsko_wayland_wm.so" }
    ```

    Restart rsko (run `pkill -f 'rsko --server'` first when using the server); new shells automatically get the host-pointing `WAYLAND_DISPLAY` symlink.

  - Toggle: controlled via PTY DCS sequences (stripped by the plugin from output): `rsko-cli wm on|off|toggle` (equivalent to `printf '\033P+rsko-wm;on\033\\'`, etc.). When enabled, launching a Wayland client such as `foot &` shows its window floating inside the terminal grid; `fastfetch` then reports `WM: rsko`. `off` returns newly started programs to the host compositor while already-running windows remain in the nested compositor; `on` again re-enables display.
  - Interaction: supports xdg-shell toplevels, `wl_shm` (ARGB8888/XRGB8888), `wl_seat` pointer/keyboard (xkbcommon keymap), `wl_output`, server-side title bars (title, focus highlight, close `×`), and a placeholder `wl_subcompositor`. Clicking a window focuses/raises it; clicking outside windows in the terminal returns keyboard focus to the terminal; drag title bars to move; drag approximately 6 px outside the left/right/bottom edges (scaled with UI scale) or the top edge to resize; wheel and keyboard events are forwarded to the focused client (key repeat handled by the client's `repeat_info`). Window images and input are clipped to the active tab's terminal grid. Window images draw above host terminal text and procedural block/quadrant/box-drawing glyphs (`Frame::term_fg` draws before `overlay_images`), while the search bar, context menu, scrollbar, and other rsko UI draw above windows.
  - Limitations: software `wl_shm` buffers only (no dmabuf/GPU acceleration); no xdg-popup, text-input/IME, clipboard/drag-and-drop synchronization (`wl_data_device_manager` is an empty implementation only to satisfy client startup checks like foot's), layer-shell, or workspaces; no custom client cursors (host text cursor remains visible); nested clients render at 1x logical pixels with title bars/buttons scaled with host UI; transparent window areas are composited onto an opaque dark background (no see-through text/blur); windows and input are hidden while the overview is open. Unix only.
