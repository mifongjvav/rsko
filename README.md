<p align="center">
  <img src="assets/logo.svg" width="128" alt="rsko logo">
</p>

# rsko

中文 | [English](README.en.md)

[![License](https://img.shields.io/badge/license-MPL--2.0-blue.svg)](LICENSE)
[![Version](https://img.shields.io/badge/version-0.4.2-informational.svg)](Cargo.toml)
![Rust](https://img.shields.io/badge/rust-1.88%2B-orange.svg)
![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20WebGPU-lightgrey.svg)
[![Build](https://img.shields.io/github/actions/workflow/status/mifongjvav/rsko/build.yml?branch=main&label=build)](https://github.com/mifongjvav/rsko/actions/workflows/build.yml)

rsko 是一个用 Rust + wgpu 编写的 GPU 终端模拟器，主要面向 Linux/Wayland，并实验性支持 Windows 与浏览器（WebGPU / wasm32）。支持单窗口多标签页、卡片/3D 立方体概览、无限回滚、查找、Sixel、终端内 GLSL 着色器与原生扩展。

## 功能

- **GPU 渲染**：wgpu 线性光 HDR 渲染管线（Vulkan/OpenGL ES、Direct3D 12、WebGPU）；FreeType 字体、rustybuzz 连字、Nerd Font/CJK/Emoji 回退；方块元素与制表符程序化绘制；Sixel 图片。
- **终端**：常用 VT/ANSI、真彩色、备用屏、括号粘贴、同步输出 2026、Kitty 键盘协议、鼠标上报、宽字符/组合字符、DECSCUSR；OSC 52/8/7/133；Linux/Wayland、Windows、浏览器剪贴板。
- **查找与链接**：`Ctrl+Shift+F` 增量查找（正则、大小写、整词、OSC 133 命令块范围）；URL 与本地路径悬停波浪线，`Ctrl+单击` 或 `Ctrl+Shift+U` 打开，`Ctrl+Shift+P` 复制路径，`Ctrl+Shift+X` 复制命令输出。
- **标签页与概览**：`Ctrl+Shift+O` 打开概览，默认堆叠卡片样式，按 `S` 切换 3D 立方体样式；实时标签预览；Unix 下可把标签页拖为独立窗口或移动到其他 rsko 窗口。
- **背景与进入动画**：背景默认关闭（`kind = "none"`），可为每个标签页配置图片、GLSL 或视频背景（视频需 `ffmpeg`/`ffprobe`）；支持 `cover` / `contain` / `stretch` / `center` / `tile` 裁剪、位置、偏移、缩放、透明度、压暗与模糊；进入或切换标签页时终端文字默认渐入并由小放大（Hyprland 风格弹簧缩放），配置背景后背景同时渐入并从大缩放到正常大小。
- **动效**：`ui.spring_animations` 弹性动画（默认开启，缩放/滑动/切换/光标移动与自动输出滚动带过冲回弹；手动滚轮/翻页滚动保持无回弹的平滑缓动）；Neovide 风格光标弹簧、拖尾与粒子；平滑滚动；新文本淡入；ANSI 闪烁淡入淡出；固定节奏帧提交。
- **终端内 GLSL shader**：`rsko-cli shader` 在终端网格中实时渲染 fragment shader，内置 `iTime`、`iResolution` 等 uniform；协议与示例见 [docs/custom-shaders.md](docs/custom-shaders.md)。
- **原生扩展**：ABI v2 动态库扩展，可热改配置、拦截输入输出、操作标签页并绘制覆盖层；格式与 API 见 [docs/extensions.md](docs/extensions.md)。
- **辅助工具**：`rsko-cli` 提供 Sixel 图片输出、GLSL shader DCS、ANSI 测试与嵌套 Wayland WM 开关；附带 man page、fish/bash/zsh 补全与桌面条目。

## 快速开始

依赖 Rust 1.88+、FreeType 2、fontconfig、Wayland 客户端库，以及 Vulkan 或 OpenGL ES 驱动。Arch Linux：

```bash
sudo pacman -S --needed base-devel rustup pkgconf \
  freetype2 fontconfig libxkbcommon wayland mesa vulkan-icd-loader \
  ttf-cascadia-code noto-fonts-cjk noto-fonts-emoji
```

```bash
cargo build --release
./target/release/rsko
```

`rsko-cli` 会一并构建到 `target/release/rsko-cli`。默认配置使用 `Cascadia Code NF`、`Noto Sans Mono CJK SC` 与 `Noto Color Emoji`，字体缺失时自动回退到系统等宽字体。Linux 下首次启动会在 `$XDG_DATA_HOME` 写入 `applications/rsko.desktop` 与 hicolor 图标，可用 `RSKO_NO_DESKTOP_INTEGRATION=1` 禁用。

### 浏览器（WebGPU / wasm32，实验性）

浏览器需支持 WebGPU，并通过 HTTP(S) 访问（剪贴板 API 需要 `localhost` 或 HTTPS）。构建需要 `wasm32-unknown-unknown` 和与 `Cargo.lock` 匹配的 `wasm-bindgen-cli`：

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.131 --locked
./web/build.sh
python3 web/serve.py 8080
```

- `http://localhost:8080/?pty=/ws`：连接本地真实 shell（`web/serve.py` 提供静态页面并将 `/ws` 桥接到 PTY）。
- `http://localhost:8080/`：使用内置演示 shell（`help` 查看命令）。
- 页面启动时读取 `/rsko.toml`（`serve.py` 优先读取用户配置，可用 `?config=URL` 覆盖）；修改配置后刷新页面生效，不支持运行中热重载。
- 浏览器版使用 Canvas2D 字体；没有 `glslangValidator` 时回退到 naga GLSL 前端（仓库示例 shader 均可运行）。原生扩展、Client/Server、跨窗口标签页拖拽不可用，IME 与部分浏览器保留快捷键受限。

### Windows（实验性）

`cargo build --release` 后运行 `target\release\rsko.exe`。默认使用 `Consolas` + `Microsoft YaHei UI` 回退、`pwsh.exe`/`powershell.exe`/`cmd.exe`、`opacity = 0.5` 与 `backdrop = "mica"`；Windows 10 自动回退为 Acrylic 客户区模糊。GPU 后端按 DX12 → Vulkan → OpenGL 顺序探测，可用 `WGPU_BACKEND` 指定。完整 GLSL 编译需要 `glslangValidator.exe`（放在 `rsko.exe` 同目录或用 `RSKO_GLSLANG` 指定）；缺失时回退 naga。

## 配置

首次运行会生成 `$XDG_CONFIG_HOME/rsko/rsko.toml`（默认 `~/.config/rsko/rsko.toml`；Windows 为 `%APPDATA%\rsko\rsko.toml`）。仓库中的 [`rsko.toml`](rsko.toml) 是带中文注释的完整默认配置；修改后约 0.4 秒热重载，`shell` 配置与从透明切换为不透明需要重启。全部选项、热重载规则与透明/模糊（niri）配置见 [docs/configuration.md](docs/configuration.md)，快捷键见 [docs/keybindings.md](docs/keybindings.md)。

Unix 上首次启动会自动在后台启动 `rsko --server`，后续启动由服务端 fork 新窗口并复用预加载的配置和字体；细节见 `man ./man/rsko.1`。

## 命令行与环境变量

```text
rsko [--config FILE] [-C DIR] [-e COMMAND...]
rsko --server [--config FILE] [--socket PATH]
```

`RSKO_GPU_POWER=high|low|auto` 控制 GPU 电源偏好，`WGPU_BACKEND` 指定后端，`RSKO_GLSLANG` 指定 `glslangValidator` 路径，`RUST_LOG=rsko=debug` 打开调试日志。完整说明见 [`man/rsko.1`](man/rsko.1)。

## 测试与开发

```bash
cargo test --locked
cargo test --locked -p extension-wayland-wm
./target/release/rsko-cli ansi-test
```

当前包含 132 项单元测试（根包 127 + `rsko-cli` 5）与插件测试 10 项。架构与实现细节见 [docs/architecture.md](docs/architecture.md) 与 [AGENTS.md](AGENTS.md)。

## 已知限制

- 不支持分屏与会话保存；图片仅支持 Sixel；跨窗口标签页拖拽依赖同一用户/同一机器的 Unix socket 与 `SCM_RIGHTS`。
- 不支持 BiDi / RTL 重排；查找为逐行匹配；OSC 133 提示符跳转、范围筛选和复制命令输出需要 shell 发出 A/B/C/D 标记。
- 透明窗口依赖合成器；rsko 不主动请求模糊，需要为 `app-id=rsko` 配置合成器窗口规则（niri 示例见 [docs/configuration.md](docs/configuration.md)）。
- 少数冷门 DEC/ANSI 扩展未实现（SGR 51/52、字体选择、比例间距、双宽/双高行、DEC 矩形操作、选择性擦除、DRCS，以及独立的 modifyOtherKeys 2048 路径）。
- Linux 剪贴板依赖 `wl-copy`/`wl-paste`（回退 `xclip`/`xsel`）；备用屏没有回滚历史，滚轮会转换为方向键。
- 浏览器版缺少原生扩展、Client/Server、跨窗口标签页拖拽和配置热重载；字体使用 Canvas2D；IME 与浏览器保留快捷键受限。

## 许可证

Mozilla Public License 2.0（MPL-2.0），详见 [`LICENSE`](LICENSE)。行为、配置命名与协议设计参考 kitty、foot、neovide；代码为从零编写的 Rust 实现。One Half Dark 调色板来自 Son A. Pham 的 [onehalf](https://github.com/sonph/onehalf)（MIT），配色说明见 [docs/configuration.md](docs/configuration.md)。
