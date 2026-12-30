# Configuration

[中文](../configuration.md) | English

On first launch without `--config`, rsko generates a default configuration with Chinese comments at `$XDG_CONFIG_HOME/rsko/rsko.toml` (default `~/.config/rsko/rsko.toml`) on Unix or `%APPDATA%\rsko\rsko.toml` on Windows. The repository's [`rsko.toml`](../../rsko.toml) is that template.

## Options

| Section         | Description                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `[font]`        | `family`, `fallback`, `size`, `line_height`, `weight`, `ligatures`, `features`, `hinting` (`none` / `slight` / `normal`)                                                                                                                                                                                                                                                                                                                                                                        |
| `[window]`      | `title`, `cols`, `rows`, `padding_x/y`, `opacity`, `background_gradient`, `backdrop` (Windows: `none` / `mica` default / `mica_alt` / `acrylic`), `decorations` (default `true`; `false` hides title bar/window borders)                                                                                                                                                                                                                                                                        |
| `[colors]`      | Optional One Half Dark overrides: background/foreground/cursor/selection/search highlight/UI colors, plus the 16-color `palette`                                                                                                                                                                                                                                                                                                                                                                |
| `[cursor]`      | `style` (default `bar`, or `block`/`underline`), `blink`, `blink_style` (`expand` default / `smooth` / `blink`), `blink_interval_ms`, `smooth`, `duration_ms` (default 90), `short_duration_ms` (default 45), `trail`, `trail_size` (default 0.8), `trail_length` (default 0), `glow`, `glow_intensity`, `vfx` (default `["railgun", "torpedo", "pixiedust"]`), `vfx_opacity`, `vfx_particle_lifetime`, `vfx_particle_density`, `vfx_particle_speed`, `vfx_particle_phase`, `vfx_particle_curl` |
| `[scrolling]`   | `smooth`, `duration_ms`, `wheel_lines`                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `[ui]`          | `overview_style` (`stack` default / `cube`), `animations`, `fade_ms`, `text_fade` (default true), `text_fade_ms` (default 70, 0 disables), `text_fade_exclude_apps` (default `["cava"]`), `text_blink_fade` (smooth ANSI blink fade, default false), `cube_invert_x` / `cube_invert_y`, `text_shadow` (default true), `scrollbar`, `scrollbar_fade_ms`, `frame_pacing` (default true), `frame_rate` (15–240 or `"display"`, default 60)                                                         |
| `[shell]`       | `program` (empty uses `$SHELL` on Unix; Windows prefers pwsh/powershell and falls back to cmd.exe), `args`                                                                                                                                                                                                                                                                                                                                                                                      |
| `[behavior]`    | `copy_on_select`, `bold_brightens`, `osc52`, `open_urls` (default true), `link_click` (`ctrl` default / `direct`; Shift+click still selects)                                                                                                                                                                                                                                                                                                                                                    |
| `[keybindings]` | `style` (`linux` default / `windows`) and all application shortcuts; see [keybindings.md](keybindings.md)                                                                                                                                                                                                                                                                                                                                                                                       |

The comments in [`rsko.toml`](../../rsko.toml) also describe each field.

## Hot reload

Saving the config file triggers a reload within about 0.4 seconds without restarting: color theme, font/size/line height, padding, cursor style and blinking, scrolling and animations, find bar/menu, VFX, and opacity (only if the window already started transparent) apply immediately. Invalid TOML or validation failures keep the old config and log an error without crashing.

`shell` settings do not affect already-running processes and require a restart. A window started opaque cannot switch to transparent at runtime. Config errors include the file name, line/column, and field name; every field has a default, so only overrides need to be written.

## Transparency and background blur (niri)

rsko outputs a semi-transparent window (`window.opacity`); background blur is done by a compositor window rule. For niri 26.04+, add this to `~/.config/niri/config.kdl`:

```kdl
window-rule {
    match app-id=r#"^rsko$"#
    draw-border-with-background false
    background-effect {
        blur true
        xray false
        noise 0.02
        saturation 1.2
    }
}
```

niri hot-reloads its config without restarting rsko. `xray false` blurs the actual content behind the window; adjust `noise` / `saturation` as desired. Other compositors need equivalent window blur rules. rsko does not request blur itself via `ext-background-effect-v1`, so compositors without a matching rule only make the window transparent, not blurred.

## Browser configuration

`web/serve.py` serves configuration at `/rsko.toml`: it prefers `$XDG_CONFIG_HOME/rsko/rsko.toml` or `~/.config/rsko/rsko.toml` and falls back to the repository's `rsko.toml` if missing. At startup, `web/index.html` fetches it and passes it to wasm as `globalThis.rskoConfigText`; `?config=URL` selects another TOML URL. A 404 or parse error falls back to the built-in default config. The browser reads config once at page load; refresh the page after editing. **Hot reload is not supported in the browser.**

## Palette notes

The One Half Dark palette comes from Son A. Pham's [onehalf](https://github.com/sonph/onehalf) (MIT), with color values taken from foot's theme file. The original sets ANSI 0 (black) to the same `#282c34` as the background, which makes the top-left cell of fastfetch's 16-color block invisible; rsko keeps the `#282c34` background but uses `#1e222a` for ANSI 0. To use the exact original palette, set the 16-color `palette` explicitly under `[colors]`.
