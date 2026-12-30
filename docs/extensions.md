# 扩展

[中文](extensions.md) | [English](en/extensions.md)

rsko 支持进程内原生扩展（动态库，Rust `cdylib` 或 C ABI 共享库），扩展通过宿主 API 可以修改配置、拦截键盘与 PTY 输出、操作标签页/窗口/剪贴板、绘制 UI 覆盖层等。

`extensions.toml` 与 `rsko.toml` 位于同一目录（默认 `~/.config/rsko/extensions.toml`）。文件内容是一个扩展对象数组，支持三种等价写法：顶层数组 `[ { ... } ]`、`extensions = [...]` 或 `[[extensions]]` 表。

```toml
[
  {
    name = "demo",
    description = "示例扩展",
    author = "someone",
    email = "someone@example.com",
    # git URL 与 get.git = true 配合使用：启动时自动 clone 并编译安装
    git = "https://example.com/my-rsko-extension.git",
    get = { git = true },
    # 默认只安装不加载；必须显式 enabled = true 才会启用
    enabled = true,
  },
  {
    name = "prebuilt",
    get = { binary = "f0VMRg..." }, # 动态库文件的 base64
    sha256 = "0123...cdef",         # get.binary 时校验；不匹配拒绝启用并日志警告
    enabled = false,
  },
  {
    name = "downloaded",
    # 在 extensions.toml 所在目录执行；最后必须输出 !["文件路径"]!（JSON 字符串数组）
    get = { command = "my-downloader --output --print-path" },
    enabled = false,
  },
]
```

| 字段               | 说明                                                                                                                                                                                                                                                  |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`             | 扩展名称（必填，也用作安装目录名）                                                                                                                                                                                                                    |
| `description`      | 扩展描述（可选）                                                                                                                                                                                                                                      |
| `git`              | 远程仓库 URL（`get.git = true` 时必填）                                                                                                                                                                                                               |
| `get.git`          | 布尔值；为 `true` 时 clone 顶层 `git` URL 并编译安装                                                                                                                                                                                                  |
| `get.binary`       | 动态库文件内容的 base64（支持换行/空白）                                                                                                                                                                                                              |
| `get.command`      | 自定义下载命令（字符串经 `sh -c`/`cmd /C` 执行，或字符串数组直接 exec）。命令必须最后输出 `!["/path/a.so", ...]!`（JSON 字符串数组，路径可为相对配置文件目录的相对路径），解析成功并复制文件后才算成功；会自动挑选动态库                              |
| `get.path`         | 直接从本地路径加载动态库（不下载、不复制、不编译）：可以是动态库文件路径，或包含唯一可识别动态库的目录；相对路径相对 `extensions.toml` 所在目录解析。启用时在启动阶段直接加载，不走后台安装流程，也不会弹出重启提示（修改 `enabled` 后仍需重启 rsko） |
| `sha256`           | 可选。仅对 `get.binary` 校验解码后的字节；不匹配则拒绝启用并在日志中警告。`get.git`、`get.command`、`get.path` 时忽略                                                                                                                                 |
| `author` / `email` | 作者与可选邮箱                                                                                                                                                                                                                                        |

每个条目的 `get` 必须且只能指定 `git = true` / `binary` / `command` / `path` 其中一种，否则会警告并跳过。

安装与加载策略：

- **启动时后台安装/缓存，不阻塞窗口显示**：窗口先正常显示；已缓存且 `enabled = true` 的扩展以及 `get.path` 本地路径扩展立即加载，需要新装或更新的条目交给后台线程安装/编译（日志仍会逐步输出 `installing...` / `ready`）。全部后台任务结束后，若至少有一个启用的扩展成功安装/更新，界面会弹出“扩展已安装”确认框（不会对仅下载/复制/未编译的扩展声称“编译完成”），可选择“立即重启”（或按 `Enter` / `Y`）以应用更改，或“稍后”（`Esc` / `N` / 点击按钮）继续当前会话；重启会用相同的配置文件、工作目录与初始 `-e` 命令启动新 rsko 进程并关闭当前窗口，新进程从缓存立即加载扩展。修改 `extensions.toml` 后仍需重启 rsko（`pkill -f 'rsko --server'` 后重新启动若使用服务端）。
- 安装到用户数据目录 `~/.local/share/rsko/extensions/<name>/`（Windows 为 `%APPDATA%\rsko\extensions\<name>\`）。按条目内容计算指纹并写入 `.rsko-installed` 缓存标记；条目未变化时跳过重新下载/编译。修改条目或删除对应目录可强制重新安装。
- **默认不启用**。只有 `enabled = true` 的条目才会在启动时加载（本窗口启动时尚未缓存的新条目在本次会话中不会加载，需要重启后生效；`get.path` 从本地读取，启用后在启动时直接加载）。
- `get.git = true`：`git clone --depth 1` 到临时目录；若仓库根目录有 `Cargo.toml`，自动执行 `cargo build --release` 并从 `target/release/` 选择 cdylib（`*.so` / `*.dll` / `*.dylib`，也可按 `[lib] name` / 包名匹配）；否则依次尝试 `build.sh`、`Makefile` 或仓库内已有动态库。构建产物复制到安装目录，临时源码/构建目录会清理。
- 任何下载、构建、sha256 校验失败都只会记录警告并跳过该扩展，不影响 rsko 其余功能。
- 扩展与 rsko **同进程运行**，拥有完整进程权限（可读写文件、网络等）；请只启用可信扩展。扩展崩溃也可能带走 rsko。

扩展 API（ABI v2）：

- 动态库导出 `const RskoExtensionInfo *rsko_extension_entry(const RskoHostApi *host)`，返回 ABI 版本（必须为 `2`）、名称和回调表 `RskoExtensionHooks`；宿主加载时校验 ABI 版本与表大小。ABI v2 与 v1 不兼容，旧版示例 `.so` 需重新构建（`cargo build --release -p extension-demo -p extension-notify -p extension-wayland-wm`）。
- 回调（均为可选）：`on_early_init`（扩展加载后、首个 PTY shell 启动前调用；可安全调用 `log`/`config_*`/`set_shell_env`/`wake`）、`on_startup`、`on_shutdown`、`on_config_loaded`、`on_frame`、`on_render`（通过宿主 `draw_rect`/`draw_text` 在全窗口 UI 层绘制覆盖层，不经 FXAA/TAA 模糊；`image_draw` 在终端网格内绘制图像）、`on_key`（返回非零可拦截任意按键；`KeyEvent.keycode` 提供 Linux evdev 键码）、`on_mouse_move`/`on_mouse_button`/`on_mouse_wheel`（坐标物理像素；返回非零可消费鼠标移动/按键/滚轮，阻止终端选区、鼠标上报与滚动）、`on_pty_output`（可就地修改/缩短或丢弃 PTY 输出块）、`on_tab_created`、`on_tab_closed`、`on_tab_activated`、`on_title_changed`、`on_cwd_changed`。`RenderInfo` 还包含活动网格裁剪矩形 `grid_x/grid_y/grid_width/grid_height`（物理像素）。
- 宿主服务：日志、`config_get`/`config_set`（点分键名如 `window.title`、`font.size`、`colors.background`，自动解析校验并热应用配置）、标签页数量/列表/信息/创建/关闭/切换、向活动或指定标签页 PTY 写入原始输入、设置窗口标题、请求重绘、写剪贴板、覆盖层圆角矩形与文本绘制；新增 `set_shell_env`（为当前及后续新建标签页的 PTY shell 设置环境变量覆盖）、`wake`（可从扩展后台线程安全唤醒主事件循环）、`image_upload`/`image_remove`/`image_draw`（注册 straight-alpha RGBA/BGRA 图像并在终端网格裁剪的 overlay 层绘制，位于终端文字/光标之上、rsko 自带 UI 之下；单张不超过 8192×8192 / 64MB）。
- Rust 扩展使用 SDK [`sdk/rsko-ext`](../sdk/rsko-ext/src/lib.rs)（提供安全 trait 与 `export_extension!` 宏），C 扩展使用头文件 [`include/rsko_ext.h`](../include/rsko_ext.h)；完整示例见 [`examples/extension-demo`](../examples/extension-demo/src/lib.rs)。Rust 扩展仓库可在 `Cargo.toml` 中设置 `crate-type = ["cdylib"]` 并依赖 `rsko-ext`（可写 `rsko-ext = { git = "https://github.com/mifongjvav/rsko", package = "rsko-ext" }` 或本地 path）。构建示例：`cargo build --release -p extension-demo`，产物为 `target/release/librsko_demo_extension.so`（可用于 `get.binary` 的 base64 配置测试，默认快捷键 `Ctrl+Alt+F2` 切换窗口标题，并在右上角绘制 `EXT` 覆盖层）。
- **测试插件（启动时发送 XDG 通知）**：[`examples/extension-notify`](../examples/extension-notify/src/lib.rs) 在 `on_startup` 中调用 `notify-send`，通过会话 D-Bus 的 XDG Desktop Notifications 接口（`org.freedesktop.Notifications.Notify`）发送“rsko 扩展测试通知”。构建：`cargo build --release -p extension-notify`，产物为 `target/release/librsko_notify_extension.so`（需要系统安装 `notify-send`/libnotify 以及运行中的通知守护进程）。在 `rsko.toml` 同目录创建 `extensions.toml` 即可测试（把路径换成实际仓库路径）：

  ```toml
  [
    {
      name = "rsko-notify-test",
      description = "rsko 启动时通过 XDG 通知协议发送测试通知",
      author = "rsko",
      get = { path = "/path/to/rsko/target/release/librsko_notify_extension.so" },
      enabled = true
    }
  ]
  ```

  `get.path` 不需要复制/编译，重启 rsko 后加载插件即直接发送测试通知，不会弹出重启确认框。

- **嵌套 Wayland 合成器 / 窗口管理器插件**：[`examples/extension-wayland-wm`](../examples/extension-wayland-wm/src/lib.rs) 把当前终端网格变成最小嵌套 Wayland 合成器/WM，让 Wayland 程序以浮动窗口形式渲染在终端文字上方，并让 `fastfetch` 把 WM 识别为 `rsko`。
  - 原理：插件在 `on_early_init` 中创建符号链接 `$XDG_RUNTIME_DIR/rsko-wm-<pid>`，默认指向进入 rsko 前的宿主 `WAYLAND_DISPLAY` socket，并把 shell 的 `WAYLAND_DISPLAY` 设为这个符号链接。收到启用命令时把符号链接原子切换到插件进程内嵌套 socket，关闭时切回宿主 socket；之后在 shell 中启动的所有进程（包括已有 shell 的子进程）无需重新注入环境变量即可切换目标。嵌套 socket 由 rsko 进程监听，`SO_PEERCRED` 的 peer PID 对应 `rsko`，因此 `fastfetch` 报告 WM 为 `rsko`。
  - 构建：`cargo build --release -p extension-wayland-wm`，产物 `target/release/librsko_wayland_wm.so`。在 `extensions.toml` 中启用（路径替换为实际仓库路径）：

    ```toml
    [[extensions]]
    name = "wayland-wm"
    enabled = true
    get = { path = "/path/to/rsko/target/release/librsko_wayland_wm.so" }
    ```

    重启 rsko（使用服务端时先 `pkill -f 'rsko --server'`）后，新 shell 会自动带有指向宿主的 `WAYLAND_DISPLAY` 符号链接。

  - 开关：通过 PTY DCS 序列控制（插件会从输出中剥离该序列）：`rsko-cli wm on|off|toggle`（等价于 `printf '\033P+rsko-wm;on\033\\'` 等）。启用后运行 `foot &` 等 Wayland 客户端，其窗口会浮在终端网格内；此时运行 `fastfetch` 会显示 `WM: rsko`。`off` 后新启动的程序回到宿主合成器，已运行窗口保留在嵌套合成器中，再次 `on` 可恢复显示。
  - 交互：支持 xdg-shell toplevel、`wl_shm`（ARGB8888/XRGB8888）、`wl_seat` 指针/键盘（xkbcommon 键位映射）、`wl_output`、server-side 标题栏（标题、聚焦高亮、关闭 `×`）以及 `wl_subcompositor` 占位。点击窗口聚焦并置顶；点击窗口外的终端区域把键盘焦点还给终端；标题栏拖动移动；左右/下边缘外侧约 6px（随 UI 缩放）与顶边拖动缩放；滚轮与键盘事件转发给焦点客户端（按键重复由客户端按 `repeat_info` 自行处理）。窗口与输入裁剪在当前活动标签页的终端网格内。窗口图像位于宿主终端普通文字以及方块/象限/制表等程序化字符之上（`Frame::term_fg` 先于 `overlay_images` 绘制），而搜索栏、右键菜单、滚动条等 rsko UI 仍绘制在窗口之上。
  - 限制：仅支持 `wl_shm` 软件缓冲（无 dmabuf/GPU 加速）；未实现 xdg-popup、text-input/IME、剪贴板/拖放同步（`wl_data_device_manager` 为空实现，仅用于满足 foot 等客户端启动检查）、layer-shell、工作区；不绘制客户端自定义光标（宿主文字光标仍可见）；嵌套客户端按 1x 逻辑像素渲染，标题栏/按钮随宿主 UI 缩放；窗口透明区域会先合成到不透明深色背景（不保留半透明穿透终端文字/模糊效果）；概览打开时隐藏窗口与输入。仅支持 Unix。
