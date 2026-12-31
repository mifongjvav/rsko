# 架构概览

[中文](architecture.md) | [English](en/architecture.md)

```text
src/
  main.rs          CLI、日志、事件循环启动；wasm 入口（#[wasm_bindgen(start)]）
  bin/rsko-cli/    rsko-cli 辅助工具（Sixel 图片、GLSL shader DCS、ANSI 测试、WM 开关）
  font_wasm.rs     wasm 字体后端（Canvas 2D 度量/栅格化 + 浏览器字体回退）
  pty_wasm.rs      wasm 终端后端（内置演示 shell / WebSocket raw-bytes PTY + resize 控制帧）
  extensions_wasm.rs  wasm 扩展空实现
  web/             浏览器加载页（index.html）、wasm 构建脚本（build.sh）与本地 PTY 桥（serve.py）
  config.rs        TOML 配置结构、默认值、校验与首次生成
  keybindings.rs   快捷键解析/匹配与 Linux/Windows 风格配置
  theme.rs         One Half Dark、颜色打包（RGB/调色板/默认色）、sRGB ↔ 线性光
  extensions/
    mod.rs         扩展加载（dlopen/LoadLibrary）、ABI 校验、宿主 API、hooks 与事件队列
    manifest.rs    extensions.toml 解析、get.binary/command/git 安装与缓存
    abi.rs         C ABI v2 结构体与常量（与 include/rsko_ext.h、sdk/rsko-ext 对应）
  term/
    cell.rs        16 字节 Cell、Row、稀疏行扩展数据（grapheme/下划线色/链接）
    mod.rs         Terminal 核心：网格、光标、滚动、备用屏、模式、resize/reflow
    parser.rs      vte::Perform 实现：CSI/OSC/ESC/DCS、SGR、查询响应
    input.rs       传统编码 + Kitty 键盘协议编码
  font.rs          fontdb 字体发现、FreeType（raw FFI）光栅化、rustybuzz 连字
  search.rs        回滚历史增量查找与命中索引、词选择辅助
  server.rs        Unix socket 客户端/服务端：预加载配置/字体、fork 窗口进程
  pty.rs           portable-pty 启动 shell、PTY 读写线程、winit 事件代理
  renderer.rs      wgpu 表面/管线/线性场景/字形图集/最终 sRGB 合成
  app/
    mod.rs         winit ApplicationHandler、状态、布局、动画时钟
    background.rs  图片/GLSL/视频背景加载、每标签页配置解析与进入动画、ffmpeg 视频线程
    anim.rs        缓动与弹性/回弹动画辅助（ui.spring_animations）
    input.rs       键盘/IME/鼠标/选区/菜单/滚动交互
    links.rs       URL/本地路径识别、光标处链接操作与 OSC 133 命令输出提取
    clipboard.rs   系统剪贴板（wl-clipboard/xclip/xsel 与 Win32）与 OSC 52
    render.rs      每帧显示列表：单元格、连字 run、装饰线、光标、滚动条、查找栏、菜单
include/
  rsko_ext.h       C ABI 头文件（扩展开发）
sdk/rsko-ext/      Rust 扩展 SDK（安全 trait + export_extension! 宏）
examples/extension-demo/  可编译的示例 cdylib 扩展
examples/extension-notify/ 启动时发送 XDG 测试通知的测试插件
examples/extension-wayland-wm/ 终端网格内嵌套 Wayland 合成器/WM 插件
shaders/
  ui.wgsl          圆角矩形、描边、渐变、柔光/阴影 SDF
  glyph.wgsl       字形图集采样（灰度文字 + 彩色 Emoji）
  blit.wgsl        线性 HDR 场景 → sRGB 表面最终输出（支持预乘 alpha 透明）
```

## 弹性动画

- `ui.spring_animations`（默认开启）统一控制回弹效果：`app/anim.rs` 提供 overshoot 的 back-out 进度、欠阻尼弹簧解析步进以及缓动函数；界面中的位移/缩放/补位动画使用弹性进度，自动输出平滑滚动（`ScrollAnim.elastic`）与光标四角使用欠阻尼弹簧（手动滚轮/跳转滚动重置为非弹性），概览的堆叠滚动、立方体旋转/俯仰/缩放使用较小的阻尼系数，背景/文字进入动画在弹性开启时使用 Hyprland 弹簧。透明度淡入淡出保持单调。

## 背景与进入动画

- 背景资源由 `app/background.rs` 管理：图片用 `image` 解码为 `ImageData`，GLSL 走 `term/shaders.rs` 编译并缓存，视频通过 `ffmpeg` 以原始 RGBA 帧经后台线程送入 `UserEvent::BackgroundFrame`。
- `Renderer` 在场景 pass 之前绘制背景层（可带 cover/contain/stretch/center/tile 裁剪、偏移、缩放、压暗、模糊与透明度）；背景进入动画期间终端前景先渲染到透明 Rgba16Float 离屏纹理，再按反向缩放（背景大→小、文字小→大）与渐入合成到场景目标，动画结束后恢复单 pass 路径并释放离屏纹理。缩放曲线参考 Hyprland 的 `easy` 弹簧（轻微过冲回弹），渐入用独立的 `almostLinear` 贝塞尔曲线（约占总时长 30%）。

## 内存模型

- `Cell` 固定 16 字节：`char` 4 + `fg` 4 + `bg` 4 + `meta`（属性/宽度）4；颜色使用打包的 RGB / 调色板索引 / 默认色，调色板变化能立即反映到已有内容。
- 组合字符、显式下划线颜色、OSC 8 链接 ID 等罕见数据放在每行的稀疏 `RowExtras` 里，不拖累普通单元格。
- 滚动历史是 `Vec<Row>`，不封顶；清空历史（`CSI 3 J` 或菜单“清除回滚历史”）会 `shrink_to_fit()`。
- 字体文件用 `mmap` 共享给 FreeType 与 rustybuzz，多个字重/变体共享映射，服务端与窗口进程共享文件页缓存，避免整份字体复制到堆。
- 渲染侧内存：Vulkan 使用 `MemoryHints::MemoryUsage`（8 MiB 设备内存子分配块，替代默认 128 MiB 块）；只初始化选中的 wgpu 后端；字形图集默认 1024²、满时增长到 2048²；全窗口 blur/TAA 纹理仅在 3D 立方体概览或标签旋转时创建，标签页预览纹理仅在概览打开时存在；`Frame` 顶点缓冲跨帧复用。
- Linux + NVIDIA Vulkan（默认配置 954×1034 空闲窗口）实测：窗口 PSS 约 47–54 MiB（随系统其他进程共享驱动库略有波动；RSS 约 113–118 MiB），其中 `nvidiactl` 约 15 MiB、NVIDIA 驱动共享库约 15–20 MiB、heap 约 9 MiB（其中约 5–6 MiB 也是驱动宿主分配）、rsko 二进制约 7 MiB；`rsko --server` PSS 约 3.5 MiB。优化前同一场景窗口 PSS 约 219 MiB（128 MiB 来自 Vulkan 默认分配块，另约 34 MiB 来自提前初始化 GL/Mesa）。匿名内存约 15 MiB，2 万行输出约增加 20 MB。

## 渲染与字形缓存

- 每个可见行按「字体选择 + 前景色」划分 run，用 rustybuzz 形状化后把整段缩放到精确的单元格宽度；Cascadia Code 这类把连字拆成「主字形 + 空 LIG 占位字形」的字体也能正确铺满 N 格。
- 形状结果按 `(字体, 单元格数, 文本)` 缓存（每项上限 1024 条，超出自动清空）。像 `fastfetch | lolcat` 这样每个字符颜色都不同的彩虹输出，每字符都会单独成 run；命中缓存后不再重复解析字体/跑 HarfBuzz。
- 字形经 FreeType 光栅化后写入 `Rgba8UnormSrgb` 图集（初始 1024²，满时自动增长到 2048² 并清空缓存重绘）；每个字形四周保留 1px 透明边距防止线性采样渗色；2048² 也满时重置并在下一帧重建（不丢字）。
- 颜色 Emoji 位图（如 Noto Color Emoji 固定 136×128 点阵）在 CPU 端用预乘面积滤波缩到 2 格宽，再进图集，避免巨大 Emoji 或硬缩锯齿。

## 参考项目

`kitty`、`foot`、`neovide` 等参考项目仅作为行为、配置命名、渲染思路和协议细节的参考；rsko 的代码是从零编写的 Rust 实现，没有复制它们的源代码，因此不存在 GPL 代码传染问题。项目整体以 **MPL-2.0** 发布（见 [`LICENSE`](../LICENSE)）。
