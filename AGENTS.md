# AGENTS.md — rsko 开发指南

本文件面向在本仓库工作的 AI 编码代理（以及人类贡献者）。开始改动前请先读一遍。

## 项目概述

- rsko 是一个 Rust + wgpu 的 GPU 加速终端模拟器（单窗口多标签页 + 概览切换器：默认 iOS 堆叠卡片样式，可切换 3D 立方体样式，MPL-2.0）。
- 主平台 Linux/Wayland（niri 配合透明模糊窗口规则），并实验性支持 Windows（DX12、ConPTY、DWM Mica/Acrylic、原生剪贴板、IME、Windows 默认配置）。
- 用户通常在真实桌面上自行测试 GUI；不要主动做 headed 桌面自动化操作。
- 代码或行为改动后同步更新 `README.md`。
- **每次任务完成必须 `git commit`**（用户明确要求），不要留下未提交的改动。

## 构建与测试

- 用户日常使用 Linux。**不要在本机交叉编译 Windows 版**（除非用户明确要求调试 Windows/Wine）；Windows EXE 由 GitHub Actions 在 push 到 `main` 或手动运行 Release workflow 时编译（`.github/workflows/build.yml` 使用 llvm-mingw 20261215 + `windres` 嵌图标）。
- 单元测试：`cargo test`（当前 110 项全部通过）。
- Linux release ELF：`cargo build --release` → `target/release/rsko`。
- **构建产物检查**：改完代码后重新构建 Linux ELF（`target/release/rsko`），确保比源码新。`cargo fmt` 会更新源文件时间戳；如果先构建后格式化，必须再构建一次。
- 其它调试：
  - `RUST_LOG=rsko=debug` 打开调试日志。
  - 常用环境变量：`RSKO_GLSLANG`（指定 `glslangValidator` 路径）、`WGPU_BACKEND`（如 `vulkan`/`gl`）、`RSKO_GPU_POWER`（`high|low|auto`）。
  - 仅在用户要求调试 Wine 时：`~/.wine` 是现有前缀（装有 PowerShell 7.4.11 + `powershell.exe` wrapper），可用 `WINEPREFIX=/home/argon/.wine WINEDEBUG=-all timeout 8 wine <rsko.exe>` 冒烟；Wine 不支持透明窗口会回退 opacity 1.0，属正常现象。Wine 下 PowerShell 需要 TTY（用 `script -qec "..." /dev/null`）。

## 目录与架构

- `src/main.rs`：入口与 clap CLI（`--config`、`-C/--working-directory`、`-e/--command`）。Windows 下在 `main()` 最开头先调用 `pty::run_conpty_helper()`，命中 helper 环境变量时直接运行 helper 并退出。
- `src/app/mod.rs`：winit 窗口创建（标题、尺寸、`assets/icon.png` 窗口/任务栏图标、Windows class/透明/DirectComposition）、事件循环、配置热重载、`load_window_icon()`；Windows 背景材质模块 `win_backdrop`（Win11 DWM Mica/Mica Alt/Acrylic，Win10 回退 `SetWindowCompositionAttribute` Acrylic）。`handle_resize` 立即调整渲染表面/裁剪，活动终端的 reflow 与 PTY 尺寸更新经 `pending_window_size`/`active_resize_due` 去抖 100ms（类似 foot `resize-delay-ms`，避免 fish/Tide 在连续 SIGWINCH 重绘中留下碎片）；配置重载、字号缩放、缩放因子变化会取消该待处理项；后台扩展安装完成后 `restart_prompt` 模态确认框与 `restart_rsko()` 重启逻辑也在 `app/mod.rs`。扩展钩子接入：`init_extensions`/`shutdown_extensions`、`apply_config` 末尾发 `ConfigLoaded`、创建/激活/关闭/导入标签页发事件、活动/后台 PTY 输出前过滤并检测标题/CWD 变化、`handle_keyboard` 开头发 `on_key`（可拦截全局快捷键）、`about_to_wait` 发 `on_frame`、`render` 在 `build_frame` 后发 `on_render`（宿主覆盖层写 `frame.cube_ui`/`cube_glyphs`，在 UI pass 清晰绘制）。
- `src/app/input.rs`：键盘/鼠标/IME/滚轮、Ctrl+滚轮字号缩放（1pt/格，6–72pt，重建字体/布局/PTY）、选区、链接。
- `src/app/render.rs`：每帧场景布局、文本阴影（粗体阴影用字符色 RGB×0.4、alpha 0.55）、光标、搜索栏、菜单绘制。
- `src/app/cursor.rs` / `fade.rs` / `vfx.rs`：Neovide 风格光标弹簧/拖尾/粒子、新文本淡入。
- `src/app/clipboard.rs`：Linux 用 wl-copy/wl-paste（xclip/xsel 回退）/OSC52，Windows 原生 Win32 剪贴板。
- `src/pty.rs`：portable-pty PTY 启动、reader 线程、shell 解析；Windows 默认 shell `pwsh.exe` → `powershell.exe` → `COMSPEC`/`cmd.exe`；Unix `shutdown()` 发 SIGHUP。Unix 写入端必须用 `dup` master fd 的普通 `File`，不要用 portable-pty 的 `take_writer()`（其 `UnixMasterWriter::drop` 会向 shell 发送 EOT，导致标签页转移/撕下独立窗口时 shell 立刻退出）。Wine ConPTY helper 位于 `mod conpty_helper`。
- `src/extensions/`：原生扩展系统（ABI v1）。`extensions.toml` 与 `rsko.toml` 同目录；`manifest.rs` 解析顶层数组/`extensions = [...]`/`[[extensions]]`，安装/缓存到 `~/.local/share/rsko/extensions/<sanitized-name>/`（指纹 `.rsko-installed`）：`get.binary` 解 base64（`sha256` 仅对 binary 校验，不匹配警告并拒绝启用；git 忽略 sha256），`get.command` 在配置目录运行并要求末尾 `!["path",...]!` JSON 数组（复制文件并选动态库），`get.path` 直接解析本地动态库文件或含唯一动态库的目录（相对路径相对配置目录），启用时在主线程 `load_extension`，不走后台/缓存/重启提示，`get.git=true` clone 顶层 `git` URL 后按 Cargo.toml（`cargo build --release` 找 `target/release/*.so|dll|dylib`）/build.sh/Makefile/已有库构建；条目默认 `enabled = false`，仅 `enabled = true` 才加载；`get` 必须且只能是 git/binary/command/path 之一，`sha256` 仅对 binary 校验。`ExtensionManager::install_or_queue` 在启动时先在主线程用 `cached_install` 快速筛出已缓存条目（启用者立即加载），未缓存/指纹变化的条目交给后台线程 `rsko-ext-install` 顺序安装并通过 `EventLoopProxy` 发送 `UserEvent::ExtensionsInstalled(ExtensionInstallReport)`；本会话不加载待安装条目，避免与服务端/缓存替换竞态。所有后台任务完成后，若报告里有成功安装的启用扩展，`App::user_event` 设置模态 `App::restart_prompt`（`RestartPrompt`），`render_restart_prompt` 用 `frame.cube_ui`/`cube_glyphs` 绘制全窗口遮罩+面板+“立即重启/稍后”按钮（标题/正文使用通用“扩展已安装/已就绪”，不声称“编译完成”）；`input.rs` 在 prompt 打开时拦截键盘（Enter/Y 重启、Esc/N/点击稍后）、鼠标、滚轮和 IME；`App::restart_rsko` 用 `current_exe --config <canonical> [-C cwd] [-e ...]` 通过 `setsid`（Unix）/`DETACHED_PROCESS`（Windows）启动新进程后设置 `quit_requested` 退出旧窗口。`mod.rs` 通过 libloading 加载动态库并校验 `rsko_extension_entry` 的 `abi_version`/hooks 表大小；`HostBridge` 提供 C ABI 宿主函数（日志、`config_get`/`config_set` 点分键名经 `toml::Value` + `Config::parse_text` + `App::apply_config` 热应用、标签页查询/创建/关闭/切换、PTY 输入、窗口标题、重绘、剪贴板、覆盖层 `draw_rect`/`draw_text`）；hook 事件队列通过 `ExtensionManager::placeholder` 临时替换 `App::extensions` 避免宿主回调重入借用/重入死锁（host 重入触发的 ConfigLoaded/Tab* 等事件排入 placeholder 的 pending，恢复真实 manager 后按序 flush，单次 flush 预算 4096 条）。ABI 结构必须与 `include/rsko_ext.h`、`sdk/rsko-ext/src/lib.rs` 保持一致；`Cargo.toml` 根是 workspace（default-members 为根包），成员含 SDK、`examples/extension-demo` 与 `examples/extension-notify`（测试插件：`on_startup` 调用 `notify-send` 通过会话 D-Bus `org.freedesktop.Notifications.Notify` 发送 XDG 测试通知）。
- `src/app/cube.rs`：**概览**（原“立方体”）标签页切换器，支持两种样式（`[ui] overview_style = "stack" | "cube"`，默认 `stack`；概览内按 `S` 或右上角样式按钮临时切换）：`stack` 为 iOS 风格横向重叠圆角卡片（`draw_stack_overview`，`stack_scroll/stack_scroll_vel` 弹性滚动，`shaders/cube.wgsl` 用 `CubeFaceDraw::shape` 的解析 SDF 绘制圆角/边框，卡片阴影/标题胶囊/关闭按钮，滚轮切换）；`cube` 为 KDE 3D 立方体（`CubeView`、yaw/pitch 旋转/吸附、默认左拖顺时针/右拖逆时针、`cube_invert_x/y` 反转、滚轮缩放 `zoom` 0.45–1.35、中性 GI + AO）。两种样式共享 `Ctrl+Shift+C`/右键“概览…”开关、`+ 新建`、`×` 关闭、拖出时被拖项变暗、拖出/拖入动画、`工作区 X / N` OSD。概览动画由 `CubeState::{closing, anim_hold_until, shift_anims, appear, appear_pending, last_face_quads}` 驱动并在 `update_cube(now)` 中清理：删除时记录 `ClosingItem` 幽灵（堆叠卡片按旧 scroll 位置计算、立方体面用 `last_face_quads` 快照）在 `DELETE_ANIM_SECS`（0.16s）内轻微缩小淡出，同时 `anim_hold_until` 在淡出期间暂停布局/旋转弹簧且隐藏选中高亮；淡出结束后堆叠样式用带 `delay=DELETE_ANIM_SECS` 的 `ShiftAnim` 给后续卡片平滑补位、弹簧/立方体旋转再平滑切到新选中标签页；新标签页预览首次渲染完成后进 `appear` 做弹入淡入；`cube_motion_animating()` 把未过期动画计为运动以持续重绘；`render.rs` 每帧 `retain_previews` 额外保留 `closing` 的预览 key，切换样式时 `reset_overview_style_motion()` 清空动画并触发短暂 `anim` 淡入过渡。标签页存放在 `App::tabs`（ID 顺序）、`App::inactive_tabs`（后台 `TabSession`）与活动 `State` 中，`State::swap_session` 在切换时交换终端/PTY/选区/查找/光标等字段；预览采用全分辨率 sRGB `PREVIEW_FORMAT` 纹理并保留终端 alpha（`Renderer::render_preview` 用 `shaders/preview_blit.wgsl` 从线性 HDR scene 转换），`render.rs::render_tab_previews_batch()` 每帧最多轮询渲染 2 个缺预览标签页，`preview_dirty` 记录有新输出的标签页由 `render_dirty_previews()` 最多 2 个/40ms 增量重绘（空闲时不重绘预览）；窗口 resize 时活动终端先即时调整渲染表面，终端 reflow/PTY resize 通过 `App::pending_window_size/active_resize_due` 去抖 100ms（配置/字号/缩放变化会取消）；`App::inactive_resize_due/queue` 对非活动标签页做 120ms 去抖并每轮最多处理 3 个，避免同时 reflow 几十个终端。立方体样式参考 KDE `kdeplasma-addons/kwin/effects/cube`（45° 透视相机、面与窗口等比、棱柱间距、双面不剔除、中性半球光+主光+AO 无彩色光晕）；`Ctrl+Shift+←/→`（概览关闭时）通过 `App::tab_rotate`/`CubeView::fullscreen` 直接把当前与目标标签页内容作为全屏相邻面绕竖轴旋转切换（保留窗口 alpha，显示工作区编号），不显示概览；立方体样式 `Frame::anti_alias` 生效：运动期间 `shaders/fxaa.wgsl` FXAA，静止后 `App::taa_*`/`taa_jitter()` 给 `CubeView::clip` 加 Halton 亚像素抖动并走 `shaders/taa.wgsl` 累积 8 帧 TAA（3×3 邻域 clamp，历史纹理 `Renderer::taa_history_*`；预览更新设 `taa_reset_pending` 重置历史），堆叠样式不做 TAA/FXAA（SDF 圆角自带解析抗锯齿）；渲染顺序 scene pass → `shaders/blur.wgsl` 背景模糊+压暗 → cube art pass（face/shadow/card 进 AA）→ FXAA/TAA → cube UI pass（`cube_cursor`/`cube_ui`/`cube_glyphs` 在 AA 之后画到最终 target，文字/按钮不受 AA 模糊也不进入 TAA 历史）→ output blit；标题、提示、按钮、标题栏均在全窗口覆盖层绘制（不受终端 scissor 裁剪）。
- `src/term/transfer.rs` 与 `src/tab_transfer.rs`（Unix）：跨窗口/撕下标签页。活动标签页拖出窗口后发布一次性 Unix socket offer 文件，其他 rsko 窗口在指针进入时 claim；通过 `SCM_RIGHTS` 传递 PTY master fd，并序列化终端画面/回滚/模式/颜色；无人认领时源窗口 `spawn` 自身 `--import-tab <socket>` 创建独立新窗口。`src/pty.rs` 的 `PtySession::{prepare_transfer,mark_transferred,adopt}` 与 `RawMaster`/`DetachedChild` 负责停止/恢复 reader 线程并接管 fd。
- `src/server.rs`（Unix）：Client/Server 模式。`rsko --server` 预加载配置与 `FontEngine`（字体数据库 + FreeType 库）并监听 Unix socket（默认 `$XDG_RUNTIME_DIR/rsko.sock`，`--socket` 可覆盖）；普通 `rsko` 若有服务端则发送 cwd/config/command 后立即退出，服务端 `fork` 子进程并通过 `FontEngine::reconfigure()` 复用继承的字体数据库来启动窗口。**服务端无需手动启动**：普通 `rsko` 发现没有服务端时会 `setsid` 后台同步启动 `rsko --server`（继承客户端环境，日志写 socket 同名 `.log`），等待 socket 就绪后提交请求；启动失败/超时才回退单进程。配置以服务端为准，客户端显式 `--config` 不同则回退单进程；服务端每次请求前检查配置变化。
- `src/config.rs`：TOML 配置、校验、默认配置文本（`default_config_text()`：Linux 用 `rsko.toml` 模板；Windows 替换字体为 Consolas + Microsoft YaHei 回退、opacity 0.5、backdrop mica）、默认路径（XDG vs `%APPDATA%\rsko\rsko.toml`）。
- `src/font.rs`：FreeType + fontdb 字体发现/回退、rustybuzz shaping 连字、合成粗斜体、Nerd Font 变体自动回退、Emoji 采样、程序化方块/制表符/圆角度量。
- `src/renderer.rs`：wgpu 渲染器；Linux Vulkan→GLES，Windows DX12（默认，可切 Vulkan/GL）；Windows DirectComposition 透明交换链；自定义 GLSL shader 两遍渲染（离屏 Rgba8UnormSrgb → 合成）。`atlas_alloc_in` 分配 2048×2048 字形图集时按含 1px 边距的 `(w+2) x (h+2)` 上传尺寸检查边界（`x+w+2 <= ATLAS_SIZE`、`y+h+2 <= ATLAS_SIZE`），防止 `Queue::write_texture` 越界 panic；图集满时 `reset_atlas_allocator` 清空并置 `atlas_overflowed` 使下一帧重绘。
- `src/term/`：终端核心；`parser.rs` 用 vte 解析 VT/OSC/DCS（Sixel DCS、自定义 shader DCS `ESC P + s ... ESC \`）；`shaders.rs` 负责 GLSL→SPIR-V（优先 `glslangValidator -V -R --amb --aml --quiet -S frag`）→naga `spv-in`→WGSL，回退 naga `glsl-in`，并做源码重写/自动绑定/内置 uniforms，失败结果会缓存；`mod.rs` 的 `Terminal::resize`/`reflow_main` 在行数或列宽重排时会用 `Row::is_blank` 去掉光标下方的空白填充行，避免把真实行误推入回滚历史；`tests.rs` 单测。
- `src/search.rs` / `src/theme.rs`：增量查找、One Half Dark 主题与调色板。
- `assets/`：Logo 源文件（`icon.svg`、`logo.svg`、`logo-wide.svg`、`icon-wide.svg`）及生成的 `icon.png`/`icon.ico`、Windows 资源 `rsko.rc`。
- `examples/*.glsl`：自定义着色器示例；`shaders/*.wgsl`：内置 WGSL；`tools/rsko-shader.py` 与 `tools/rsko-shader.ps1`：通过 DCS 发送 shader 的脚本；`README.md` 顶部引用 Logo。
- `vendor/portable-pty/`：仅有一处必要的 Wine 兼容补丁（`src/win/psuedocon.rs` 中 Wine 下不传 `PSUEDOCONSOLE_INHERIT_CURSOR`，因为 Wine conhost 不认识 `--inheritcursor` 会立刻退出），通过 `[patch.crates-io]` 引入；不要随意改动或删除。

## 关键实现细节 / 坑

- **Wine ConPTY helper**：Wine 10.0 不会给带 `STARTF_USESTDHANDLES` 无效句柄的 ConPTY 子进程初始化 ConDrv 标准句柄，直接启动 shell 会立刻退出。因此检测到 Wine（`ntdll!wine_get_version`）时，`pty.rs` 用 `CommandBuilder` 启动当前 `rsko.exe` 自身作为 helper，把真实 shell 完整命令行编码进环境变量 `RSKO_CONPTY_HELPER_CMD`（base64 UTF-16LE）；`main()` 最前面的 `run_conpty_helper()` 打开 `CONIN$`/`CONOUT$`，用可继承句柄 `CreateProcessW` 启动真实 shell，并用 Job Object（`KILL_ON_JOB_CLOSE`）保证 rsko 退出时 shell 也被清理。真实 Windows 不走 helper。不要删掉 `main()` 顶部的 helper 检查。
- **自定义 shader DCS**：`ESC P + s cmd=set id=<u32> cols=<n> rows=<n> mode=auto|full|shadertoy\n<GLSL 源码> ESC \`，以及 `cmd=delete id=N`、`cmd=clear`。header 用 `split_whitespace` 解析（可容忍 ConPTY 的 `\r`）；最多 32 个 shader，区域随滚动/回滚移动，`CSI 2J`、切备用屏等会清理。`glslangValidator` 查找顺序：`RSKO_GLSLANG` → exe 同目录 → PATH；没有它时回退 naga `glsl-in` 子集。
- **Windows 默认值**：`rsko.toml` 模板保持 Linux 默认（Cascadia Code NF、opacity 1.0）；`config.rs::default_config_text()` 在 Windows 目标下用精确字符串替换生成 Windows 模板（Consolas + YaHei 回退、opacity 0.5、backdrop mica）。改模板时同步两处，保持 `config.rs` 中相关测试通过。
- **配置热重载**：修改配置后重算字体/布局/PTY、背景材质等，不要破坏窗口标题等热更新逻辑。`Config` 及子结构派生 `Serialize + Deserialize`，扩展 `config_set`/`config_get` 依赖它做整树 TOML 转换与校验。
- **扩展系统**：默认 `enabled = false`（启动只安装/缓存不加载）；`extensions.toml` 的 `get` 必须且只能有一个方式（`git = true` / `binary` / `command`）；`get.command` 的最后输出块是 `!["path"]!`（解析时取最后一个 `![` 到末尾 `]!`，中间按 JSON 数组解析）；扩展与 rsko 同进程运行，无沙箱。`config_set` 触发 `apply_config` 时若正处于 hook 回调中，会排入 placeholder pending 而不是递归回调；不要绕过 `queue_extension_event`/`flush_extension_events` 直接调用 extension hooks。
- **Linux 透明**：依赖合成器窗口规则（niri app-id `^rsko$`）；不支持时回退 opacity 1.0。Windows 透明依赖 DX12 DirectComposition（`WGPU_BACKEND=vulkan/gl` 时不可用，仅警告回退）。
- **窗口装饰 / Windows 10 Acrylic**：`[window] decorations`（默认 true，false = 无边框隐藏标题栏）。Windows 10 / 旧版 Win11 没有 DWM 系统 backdrop（`win_backdrop::supports_system_backdrop()` 用 `RtlGetVersion` 判断 build >= 22621），SWCA Acrylic 在标准窗口框上会向窗口外泄漏模糊；因此 `decorations = true` 且需要回退 Acrylic 时自动创建无边框窗口并启用客户端标题栏（`State::titlebar_h` 计入 `pad_y`，标题栏/按钮通过 `cube_ui`/`cube_glyphs` 全窗口 overlay 绘制 `draw_custom_titlebar`；输入侧 `State::titlebar_button_at` 处理拖动 `drag_window()`/双击最大化/最小化/关闭）。Win11 22H2+ 仍使用原生标题栏 + DWM `SYSTEMBACKDROP_TYPE`。
- **许可证**：MPL-2.0；新 Rust 源文件沿用现有文件头风格（`//! ...` + `SPDX-License-Identifier: MPL-2.0`）。
- **测试**：`cargo test`（当前 110 passed）。解析/配置/shader/服务端协议/终端快照/fd 传递有单测；GUI/Windows 专属路径主要靠手动/Wine 冒烟与日志验证。
- **脚本兼容性**：`tools/rsko-shader.ps1` 需兼容 Windows PowerShell 5.1（不要用 `??`、三元运算符、`` `e `` 等新语法）。
- `.gitignore` 忽略 `target/`、`*.log`、`*.exe`；根目录的 `glslangValidator.exe` 例外入库（静态 Windows 分发二进制，供 CI 打包 Release，许可证见 `glslangValidator.LICENSE.txt`）。
- **CI 与 Release**：`.github/workflows/build.yml` 在 push 到 `main` 或手动触发时构建 Linux ELF / Windows EXE 并上传 `rsko-linux-x86_64`、`rsko-windows-x86_64` artifacts（也作为可复用 workflow 被 Release 调用）；`.github/workflows/release.yml` 只能手动 `workflow_dispatch`，输入 tag（和是否 prerelease），构建后通过 `gh release create` 创建 GitHub Release 并上传两个压缩包（已存在则用 `gh release upload --clobber` 更新）。`dev` 分支用于日常开发，开发完成后合并到 `main` 触发构建。

## 协作约定

- 用户用中文交流；回复简洁清晰，说明改了哪些文件、如何验证。
- 一次只做用户要求的一项，完成后汇报结果，等用户测试/确认后再继续下一项（除非用户明确要求连续完成多项）。
- 每个任务完成立即 `git commit`，提交信息简短概括改动（如 `Add ...` / `Fix ...`），提交后保持工作区干净。
