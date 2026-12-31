# 配置

[中文](configuration.md) | [English](en/configuration.md)

首次运行且未指定 `--config` 时，会在 Unix 的 `$XDG_CONFIG_HOME/rsko/rsko.toml`（默认 `~/.config/rsko/rsko.toml`）或 Windows 的 `%APPDATA%\rsko\rsko.toml` 生成一份带中文注释的默认配置。仓库根目录的 [`rsko.toml`](../rsko.toml) 即该模板。

## 配置项

| 段              | 说明                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `[font]`        | `family`、`fallback`、`size`、`line_height`、`weight`、`ligatures`、`features`、`hinting`（`none` / `slight` / `normal`）                                                                                                                                                                                                                                                                                                                                                           |
| `[window]`      | `title`、`cols`、`rows`、`padding_x/y`、`opacity`、`background_gradient`、`backdrop`（Windows：`none` / `mica` 默认 / `mica_alt` / `acrylic`）、`decorations`（默认 `true`；`false` 隐藏标题栏/窗口边框）                                                                                                                                                                                                                                                                           |
| `[colors]`      | 可选的 One Half Dark 覆盖项：背景/前景/光标/选区/匹配高亮/UI 颜色，以及 16 色 `palette`                                                                                                                                                                                                                                                                                                                                                                                             |
| `[cursor]`      | `style`（默认 `bar`，可选 `block`/`underline`）、`blink`、`blink_style`（`expand` 默认 / `smooth` / `blink`）、`blink_interval_ms`、`smooth`、`duration_ms`（默认 90）、`short_duration_ms`（默认 45）、`trail`、`trail_size`（默认 0.8）、`trail_length`（默认 0）、`glow`、`glow_intensity`、`vfx`（默认 `["railgun", "torpedo", "pixiedust"]`）、`vfx_opacity`、`vfx_particle_lifetime`、`vfx_particle_density`、`vfx_particle_speed`、`vfx_particle_phase`、`vfx_particle_curl` |
| `[scrolling]`   | `smooth`、`duration_ms`、`wheel_lines`                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `[ui]`          | `overview_style`（`stack` 默认 / `cube`）、`animations`、`spring_animations`（弹性动画，默认 true）、`fade_ms`、`text_fade`（默认 true）、`text_fade_ms`（默认 70，0 关闭）、`text_fade_exclude_apps`（默认 `["cava"]`）、`text_blink_fade`（ANSI 闪烁淡入淡出，默认 false）、`cube_invert_x` / `cube_invert_y`、`text_shadow`（默认 true）、`scrollbar`、`scrollbar_fade_ms`、`frame_pacing`（默认 true）、`frame_rate`（15–240 或 `"display"`，默认 60）                          |
| `[shell]`       | `program`（留空则 Unix 用 `$SHELL`，Windows 优先 pwsh/powershell，回退 cmd.exe）、`args`                                                                                                                                                                                                                                                                                                                                                                                            |
| `[behavior]`    | `copy_on_select`、`bold_brightens`、`osc52`、`open_urls`（默认 true）、`link_click`（`ctrl` 默认 / `direct`；Shift+单击仍可选中）                                                                                                                                                                                                                                                                                                                                                   |
| `[keybindings]` | `style`（`linux` 默认 / `windows`）及所有应用级快捷键，详见 [keybindings.md](keybindings.md)                                                                                                                                                                                                                                                                                                                                                                                        |
| `[background]`  | 标签页背景：`kind`（`none` / `image` / `glsl` / `video`）、`path`/`source`、`fit`、`position_x/y`、`offset_x/y`、`scale`、`opacity`、`dim`、`blur`、`entry_zoom`、`entry_ms`、`loop` 及 `[[background.tabs]]` 每标签页覆盖；详见下文                                                                                                                                                                                                                                                |

[`rsko.toml`](../rsko.toml) 的注释里也逐项说明了各字段。

### 弹性动画（`ui.spring_animations`）

默认开启（`true`）。开启后，界面中的位移、缩放、旋转、切换与弹簧类动画统一使用带回弹的弹性曲线：概览打开/关闭缩放、卡片弹入/删除/补位、堆叠滚动与立方体旋转/俯仰/缩放、标签页旋转切换、查找栏与右键菜单、自动输出平滑滚动、光标四角跟随以及背景/文字进入动画都会出现过冲回弹后稳定。手动滚轮/翻页/跳转滚动保持无回弹的平滑缓动，避免眩晕。设为 `false` 恢复为不带过冲的普通缓动/临界阻尼动画。透明度淡入淡出仍保持单调，不受弹性曲线影响。

## 背景（`[background]`）

背景默认关闭（`kind = "none"`，使用主题纯色或 `window.background_gradient`），但 `[background]` 的默认配置已包含进入缩放动画参数（`entry_zoom = 1.15`、`entry_ms = 600`）：即使未配置背景，启动或切换标签页时终端文字也会渐入并由小放大；配置背景后背景同时渐入并从大缩放到正常大小。动画参考 Hyprland：缩放使用 `windowsIn` 的 `easy` 弹簧（带轻微回弹），渐入使用独立的 `almostLinear` 贝塞尔曲线并在约 30% 时长内完成。配置后在终端内容下方绘制图片、GLSL 或视频背景，支持每个标签页单独设置：

```toml
[background]
# kind: none | image | glsl | video
kind = "image"
# 图片/视频/GLSL 文件路径；相对本配置文件目录，支持 ~/ 开头
path = "~/Pictures/background.png"
# kind = "glsl" 时也可以用 source = """...""" 直接写 GLSL（支持 Shadertoy mainImage 或完整 GLSL 450）
# fit: cover 裁剪填满 | contain 完整显示 | stretch 拉伸 | center 原始大小 | tile 平铺
fit = "cover"
# 裁剪/对齐锚点（0.0 - 1.0），额外偏移（逻辑像素）与缩放倍率
position_x = 0.5
position_y = 0.5
offset_x = 0.0
offset_y = 0.0
scale = 1.0
# 不透明度与压暗（0.0 - 1.0）
opacity = 1.0
dim = 0.0
# 模糊半径（逻辑像素，0 关闭）
blur = 0.0
# 进入/切换标签页时背景从 entry_zoom 倍缩放到 1.0，终端文字反向从 1/entry_zoom 放大到 1.0
entry_zoom = 1.15
entry_ms = 600
# 视频循环播放
loop = true

# 每个标签页可单独指定完整背景配置（tab 为 1-based 标签页序号；未列出的标签页使用上面的默认值）
[[background.tabs]]
tab = 2
kind = "video"
path = "~/Videos/background.mp4"
fit = "cover"
loop = true
```

- `image` 支持 PNG / JPEG / GIF（首帧）/ BMP，过长边会缩放到 4096 以内；`video` 通过 `ffmpeg`/`ffprobe` 解码循环播放（最长边限制为 1920），需要系统安装这两个命令。
- `glsl` 与终端内自定义 shader 共用编译链（优先 `glslangValidator`，缺失时回退 naga）；背景 shader 的 `iResolution` 为窗口尺寸。浏览器版支持内联 GLSL 背景，图片/视频背景仅桌面版支持。
- 进入缩放动画默认参数为 `entry_zoom = 1.15`、`entry_ms = 600`，需要 `ui.animations = true`、`entry_ms > 0` 且 `entry_zoom > 1.0`（上限 4.0）；设为 `entry_ms = 0` 或 `entry_zoom = 1.0` 可关闭。每个 `[[background.tabs]]` 是完整配置，未写字段取默认值。

## 热重载

保存配置文件后约 0.4 秒内自动重载，无需重启：颜色主题、字体/字号/行高、内边距、光标样式与闪烁、滚动与动画、查找栏/菜单、VFX、透明度（仅窗口本来就是透明模式时）等即时生效；TOML 解析或校验失败时保留旧配置并在日志里报错，不会崩溃。

`shell` 配置不会影响已运行的进程，需重启 rsko 生效；不透明启动的窗口无法在运行中切换为透明。配置错误会带文件名、行列和字段名报错；所有字段都有默认值。

## 透明与背景模糊（niri）

rsko 负责输出半透明窗口（`window.opacity`），背景模糊由合成器的窗口规则完成。以 niri 26.04+ 为例，在 `~/.config/niri/config.kdl` 中添加：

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

niri 会热重载配置，无需重启 rsko；`xray false` 表示模糊窗口后方的实际内容，`noise` / `saturation` 可自行调整。其它合成器使用等价的窗口模糊规则。rsko 自身不通过 `ext-background-effect-v1` 主动请求模糊，没有配置规则的合成器上只会透明不会模糊。

## 浏览器配置

`web/serve.py` 在 `/rsko.toml` 提供配置：优先读取 `$XDG_CONFIG_HOME/rsko/rsko.toml` 或 `~/.config/rsko/rsko.toml`，不存在时回退仓库根 `rsko.toml`。`web/index.html` 启动时通过 `fetch` 读取并作为 `globalThis.rskoConfigText` 交给 wasm 解析，`?config=URL` 可指定其它 TOML 地址；地址返回 404 或解析失败时回退内置默认配置。浏览器版配置在页面启动时读取一次，修改后刷新页面生效，**不支持运行中热重载**。

## 配色说明

One Half Dark 调色板来自 Son A. Pham 的 [onehalf](https://github.com/sonph/onehalf)（MIT），具体色值取自 foot 的主题文件。原版把 ANSI 0（black）设成与背景相同的 `#282c34`，导致 fastfetch 的 16 色色块左上角不可见；rsko 保留 `#282c34` 背景，但把 ANSI 0 调成 `#1e222a`。需要原版配色时可在 `[colors]` 中显式设置 16 色 `palette`。
