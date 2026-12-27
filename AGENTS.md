# AGENTS.md — rsko 开发指南

本文件面向在本仓库工作的 AI 编码代理（以及人类贡献者）。开始改动前请先读一遍。

## 项目概述

- rsko 是一个 Rust + wgpu 的 GPU 加速终端模拟器（单窗格，MPL-2.0）。
- 主平台 Linux/Wayland（niri 配合透明模糊窗口规则），并实验性支持 Windows（DX12、ConPTY、DWM Mica/Acrylic、原生剪贴板、IME、Windows 默认配置）。
- 用户通常在真实桌面上自行测试 GUI；不要主动做 headed 桌面自动化操作。
- 代码或行为改动后同步更新 `README.md`。
- **每次任务完成必须 `git commit`**（用户明确要求），不要留下未提交的改动。

## 构建与测试

- 单元测试：`cargo test`（当前 87 项全部通过）。
- Linux release ELF：`cargo build --release` → `target/release/rsko`。
- Windows 交叉编译（llvm-mingw；本机工具链在 `/tmp/opencode/llvm-mingw/bin`，不存在时按 README 准备）：

  ```bash
  export PATH=/tmp/opencode/llvm-mingw/bin:$PATH
  export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-clang
  export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
  export RANLIB_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ranlib
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-clang
  cargo build --release --target x86_64-pc-windows-gnu
  ```

  - llvm-mingw 的 `x86_64-w64-mingw32/lib/` 下需要有 `libgcc.a`/`libgcc_eh.a` → `libunwind.a` 的符号链接（本机已配置）。
  - `build.rs` 用 `windres`/`llvm-windres` 把 `assets/icon.ico` 编进 exe 资源；找不到工具时只警告并跳过。
- **构建产物检查**：改完代码后 Linux ELF 和 Windows exe 都要重新构建，确保都比源码新。`cargo fmt` 会更新源文件时间戳；如果先构建后格式化，必须再构建一次。
- 发布产物：
  - Linux：`target/release/rsko`
  - Windows：`target/x86_64-pc-windows-gnu/release/rsko.exe`（同目录放 `glslangValidator.exe` 可获得完整 GLSL 450 支持）
- Wine 冒烟测试（Linux host；`~/.wine` 是现有前缀，装有 PowerShell 7.4.11 + `powershell.exe` wrapper）：

  ```bash
  WINEPREFIX=/home/argon/.wine WINEDEBUG=-all timeout 8 wine target/x86_64-pc-windows-gnu/release/rsko.exe
  ```

  超时退出码 124 表示进程一直运行、没有立即退出。Wine 不支持透明窗口会回退 opacity 1.0，属正常现象。
- 其它调试：
  - `RUST_LOG=rsko=debug` 打开调试日志。
  - 常用环境变量：`RSKO_GLSLANG`（指定 `glslangValidator` 路径）、`WGPU_BACKEND`（如 `dx12`/`vulkan`/`gl`）、`RSKO_GPU_POWER`（`high|low|auto`）。
  - Wine 下的 PowerShell 需要 TTY；交互测试用 `script -qec "..." /dev/null`。Wine 前缀里的 `powershell.exe` 是 winetricks 的 wrapper（启动 PowerShell 7），真正的 Windows PowerShell 5.1 在 Wine 中不可用。

## 目录与架构

- `src/main.rs`：入口与 clap CLI（`--config`、`-C/--working-directory`、`-e/--command`）。Windows 下在 `main()` 最开头先调用 `pty::run_conpty_helper()`，命中 helper 环境变量时直接运行 helper 并退出。
- `src/app/mod.rs`：winit 窗口创建（标题、尺寸、`assets/icon.png` 窗口/任务栏图标、Windows class/透明/DirectComposition）、事件循环、配置热重载、`load_window_icon()`；Windows 背景材质模块 `win_backdrop`（Win11 DWM Mica/Mica Alt/Acrylic，Win10 回退 `SetWindowCompositionAttribute` Acrylic）。
- `src/app/input.rs`：键盘/鼠标/IME/滚轮、Ctrl+滚轮字号缩放（1pt/格，6–72pt，重建字体/布局/PTY）、选区、链接。
- `src/app/render.rs`：每帧场景布局、文本阴影（粗体阴影用字符色 RGB×0.4、alpha 0.55）、光标、搜索栏、菜单绘制。
- `src/app/cursor.rs` / `fade.rs` / `vfx.rs`：Neovide 风格光标弹簧/拖尾/粒子、新文本淡入。
- `src/app/clipboard.rs`：Linux 用 wl-copy/wl-paste（xclip/xsel 回退）/OSC52，Windows 原生 Win32 剪贴板。
- `src/pty.rs`：portable-pty PTY 启动、reader 线程、shell 解析；Windows 默认 shell `pwsh.exe` → `powershell.exe` → `COMSPEC`/`cmd.exe`；Unix `shutdown()` 发 SIGHUP。Wine ConPTY helper 位于 `mod conpty_helper`。
- `src/server.rs`（Unix）：Client/Server 模式。`rsko --server` 预加载配置与 `FontEngine`（字体数据库 + FreeType 库）并监听 Unix socket（默认 `$XDG_RUNTIME_DIR/rsko.sock`，`--socket` 可覆盖）；普通 `rsko` 若有服务端则发送 cwd/config/command 后立即退出，服务端 `fork` 子进程并通过 `FontEngine::reconfigure()` 复用继承的字体数据库来启动窗口。**服务端无需手动启动**：普通 `rsko` 发现没有服务端时会 `setsid` 后台同步启动 `rsko --server`（继承客户端环境，日志写 socket 同名 `.log`），等待 socket 就绪后提交请求；启动失败/超时才回退单进程。配置以服务端为准，客户端显式 `--config` 不同则回退单进程；服务端每次请求前检查配置变化。
- `src/config.rs`：TOML 配置、校验、默认配置文本（`default_config_text()`：Linux 用 `rsko.toml` 模板；Windows 替换字体为 Consolas + Microsoft YaHei 回退、opacity 0.5、backdrop mica）、默认路径（XDG vs `%APPDATA%\rsko\rsko.toml`）。
- `src/font.rs`：FreeType + fontdb 字体发现/回退、rustybuzz shaping 连字、合成粗斜体、Nerd Font 变体自动回退、Emoji 采样、程序化方块/制表符/圆角度量。
- `src/renderer.rs`：wgpu 渲染器；Linux Vulkan→GLES，Windows DX12（默认，可切 Vulkan/GL）；Windows DirectComposition 透明交换链；自定义 GLSL shader 两遍渲染（离屏 Rgba8UnormSrgb → 合成）。
- `src/term/`：终端核心；`parser.rs` 用 vte 解析 VT/OSC/DCS（Sixel DCS、自定义 shader DCS `ESC P + s ... ESC \`）；`shaders.rs` 负责 GLSL→SPIR-V（优先 `glslangValidator -V -R --amb --aml --quiet -S frag`）→naga `spv-in`→WGSL，回退 naga `glsl-in`，并做源码重写/自动绑定/内置 uniforms，失败结果会缓存；`tests.rs` 单测。
- `src/search.rs` / `src/theme.rs`：增量查找、One Half Dark 主题与调色板。
- `assets/`：Logo 源文件（`icon.svg`、`logo.svg`、`logo-wide.svg`、`icon-wide.svg`）及生成的 `icon.png`/`icon.ico`、Windows 资源 `rsko.rc`。
- `examples/*.glsl`：自定义着色器示例；`shaders/*.wgsl`：内置 WGSL；`tools/rsko-shader.py` 与 `tools/rsko-shader.ps1`：通过 DCS 发送 shader 的脚本；`README.md` 顶部引用 Logo。
- `vendor/portable-pty/`：仅有一处必要的 Wine 兼容补丁（`src/win/psuedocon.rs` 中 Wine 下不传 `PSUEDOCONSOLE_INHERIT_CURSOR`，因为 Wine conhost 不认识 `--inheritcursor` 会立刻退出），通过 `[patch.crates-io]` 引入；不要随意改动或删除。

## 关键实现细节 / 坑

- **Wine ConPTY helper**：Wine 10.0 不会给带 `STARTF_USESTDHANDLES` 无效句柄的 ConPTY 子进程初始化 ConDrv 标准句柄，直接启动 shell 会立刻退出。因此检测到 Wine（`ntdll!wine_get_version`）时，`pty.rs` 用 `CommandBuilder` 启动当前 `rsko.exe` 自身作为 helper，把真实 shell 完整命令行编码进环境变量 `RSKO_CONPTY_HELPER_CMD`（base64 UTF-16LE）；`main()` 最前面的 `run_conpty_helper()` 打开 `CONIN$`/`CONOUT$`，用可继承句柄 `CreateProcessW` 启动真实 shell，并用 Job Object（`KILL_ON_JOB_CLOSE`）保证 rsko 退出时 shell 也被清理。真实 Windows 不走 helper。不要删掉 `main()` 顶部的 helper 检查。
- **自定义 shader DCS**：`ESC P + s cmd=set id=<u32> cols=<n> rows=<n> mode=auto|full|shadertoy\n<GLSL 源码> ESC \`，以及 `cmd=delete id=N`、`cmd=clear`。header 用 `split_whitespace` 解析（可容忍 ConPTY 的 `\r`）；最多 32 个 shader，区域随滚动/回滚移动，`CSI 2J`、切备用屏等会清理。`glslangValidator` 查找顺序：`RSKO_GLSLANG` → exe 同目录 → PATH；没有它时回退 naga `glsl-in` 子集。
- **Windows 默认值**：`rsko.toml` 模板保持 Linux 默认（Cascadia Code NF、opacity 1.0）；`config.rs::default_config_text()` 在 Windows 目标下用精确字符串替换生成 Windows 模板（Consolas + YaHei 回退、opacity 0.5、backdrop mica）。改模板时同步两处，保持 `config.rs` 中相关测试通过。
- **配置热重载**：修改配置后重算字体/布局/PTY、背景材质等，不要破坏窗口标题等热更新逻辑。
- **Linux 透明**：依赖合成器窗口规则（niri app-id `^rsko$`）；不支持时回退 opacity 1.0。Windows 透明依赖 DX12 DirectComposition（`WGPU_BACKEND=vulkan/gl` 时不可用，仅警告回退）。
- **许可证**：MPL-2.0；新 Rust 源文件沿用现有文件头风格（`//! ...` + `SPDX-License-Identifier: MPL-2.0`）。
- **测试**：`cargo test`（当前 87 passed）。解析/配置/shader/服务端协议有单测；GUI/Windows 专属路径主要靠手动/Wine 冒烟与日志验证。
- **脚本兼容性**：`tools/rsko-shader.ps1` 需兼容 Windows PowerShell 5.1（不要用 `??`、三元运算符、`` `e `` 等新语法）。
- `.gitignore` 忽略 `target/`、`*.log`、`*.exe`；根目录的 `glslangValidator.exe` 例外入库（静态 Windows 分发二进制，供 CI 打包 Release，许可证见 `glslangValidator.LICENSE.txt`）。
- **CI 与 Release**：`.github/workflows/build.yml` 在 push 到 `main` 或手动触发时构建 Linux ELF / Windows EXE 并上传 `rsko-linux-x86_64`、`rsko-windows-x86_64` artifacts（也作为可复用 workflow 被 Release 调用）；`.github/workflows/release.yml` 只能手动 `workflow_dispatch`，输入 tag（和是否 prerelease），构建后通过 `gh release create` 创建 GitHub Release 并上传两个压缩包（已存在则用 `gh release upload --clobber` 更新）。`dev` 分支用于日常开发，开发完成后合并到 `main` 触发构建。

## 协作约定

- 用户用中文交流；回复简洁清晰，说明改了哪些文件、如何验证。
- 一次只做用户要求的一项，完成后汇报结果，等用户测试/确认后再继续下一项（除非用户明确要求连续完成多项）。
- 每个任务完成立即 `git commit`，提交信息简短概括改动（如 `Add ...` / `Fix ...`），提交后保持工作区干净。
