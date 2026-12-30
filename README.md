<p align="center">
  <img src="assets/logo.svg" width="128" alt="rsko logo">
</p>

# rsko

> **rs**（Rust）+ 猫（Ne**ko**）—— 一个以 Wayland 为主、并实验性支持 Windows 与浏览器（WebGPU / wasm32）的现代 GPU 终端模拟器。

rsko 用 Rust 从零实现，目标是把三件事同时做好：

- **像 Neovide 一样好看**：GPU 线性光渲染、清晰锐利的 FreeType 字体、编程连字；默认光标是 Neovide 风格的细竖线（随输入平滑滑动，带四角弹簧拖尾、粒子 VFX 与柔光），另有平滑滚动和界面淡入动效。
- **像 Kitty 一样功能齐全**：无限滚动历史、完整选区与剪贴板、增量查找、右键菜单、Kitty 键盘协议、鼠标上报、真彩色、下划线样式、OSC 52 / 8 / 133 等。
- **像 foot 一样轻快**：紧凑的 16 字节单元格、按需加载并共享 mmap 的字体数据、空闲时几乎零重绘、无多余 UI 框架。

支持**单窗口多标签页**与**概览**切换界面（默认 iOS 风格堆叠卡片，可切换回 KDE 3D 立方体样式；标签页可拖出为独立窗口或在 rsko 窗口间移动），不做分屏与会话保存；默认使用 **One Half Dark** 配色与 **TOML** 配置。

---

## 功能

### 渲染与字体

- **GPU 渲染**：`wgpu`（Linux/BSD 用 Vulkan，回退 OpenGL ES；Windows 优先 Direct3D 12，回退 Vulkan / OpenGL；浏览器版使用 WebGPU），场景渲染在线性光 `Rgba16Float` HDR 目标里，所有混合在线性光下完成（和 Kitty / Neovide 一样），最后统一做 sRGB 编码输出。这样文字边缘更干净，发光与渐变不会出现 sRGB 空间混合的灰边。启动时按顺序逐个探测后端、只初始化实际使用的那个（Linux 先 Vulkan 后 GLES，Windows 先 DX12 后 Vulkan/GL），避免同时拉起 GL/Mesa 共享库；Vulkan 使用低内存分配策略（8 MiB 子分配块，替代默认 128 MiB 块），显著降低常驻内存。
- **FreeType 清晰字体**：
  - 默认使用 `light` 微调（slight hinting），并可通过 `font.hinting = "none" | "slight" | "normal"` 调整；
  - 真实 Bold / Italic 字体优先，缺失时自动合成粗体与斜体；
  - 字体数据通过 fontdb 的共享 `mmap` 按文件映射后交给 FreeType 与 rustybuzz，多个字重/变体复用同一映射，不再整份复制到堆，降低常驻内存。
- **显存与帧开销**：字形图集从 1024²（4 MiB）起步，需要时自动增长到 2048²；立方体概览/标签旋转用的全窗口模糊与 TAA 中间纹理、标签页预览纹理都只在需要时创建；每帧的 `Frame` 顶点缓冲在帧之间复用容量。
- **Nerd Font 图标**：Linux 默认主字体是 Nerd Font 变体 `Cascadia Code NF`，因此 fish/tide、starship 等提示符里的 Powerline 分隔符、文件夹、时钟等图标与正文用同一套字体和度量渲染，不会错位或变成奇怪的替代字形；Windows 默认使用 `Consolas`，需要 Nerd Font 图标可自行改成已安装的 Nerd Font。即使主字体配成普通 `Cascadia Code`，也会自动优先寻找已安装的 `Cascadia Code NF` / `... Nerd Font Mono` 等同族变体作为图标回退。
- **字体回退**：Linux 下中文默认回退到 `Noto Sans Mono CJK SC`，Emoji 回退到 `Noto Color Emoji`，其它符号回退到 `DejaVu Sans Mono`；Windows 下默认主字体为 `Consolas`，默认回退链为 `Microsoft YaHei UI` → `Microsoft YaHei` → `Segoe UI Emoji`；主字体缺失时优先尝试系统等宽字体再任意兜底；Emoji 位图会自动做面积重采样到两格宽；还内置全系统字体扫描作为最后兜底。
- **方块元素与制表符**：U+2580–U+259F 方块元素与 U+2500–U+257F 制表符（细/粗/双线、圆角、虚线）按像素网格程序化绘制，跨行跨列无缝衔接，不受 1.3 倍行高留下的字体行间隙影响；圆角 `╭╮╯╰` 由 GPU shader 用抗锯齿的四分之一圆弧 SDF 绘制（不再堆叠小方块，因此没有毛边或台阶）；斜线等少数符号回退到字体字形。
- **编程连字**：用 rustybuzz（HarfBuzz 算法）对整个单元运行做 OpenType shaping，支持 `calt`/`liga`/`clig` 以及自定义 OpenType 特性（如 `ss01`、`zero`）。Cascadia Code 的 `===`、`-->`、`!=`、`<=`、`www` 等均已验证。
- **Sixel 图片协议**：支持 DEC Sixel（`chafa --format sixel`、`img2sixel` 等）：RGB/HLS 调色板、`!` 重复、`$`/`-` 控制、透明/不透明背景与 raster 尺寸；`DA1` 回报 `4` 表示支持 Sixel。解码为 RGBA 后上传 GPU 纹理，按绝对行锚点随文本滚动/回滚和输出平滑滚动移动；显示完成后光标自动换行到图片下方一行的行首（必要时滚动屏幕）；`CSI 2J`/清屏/切备用屏会清理对应图片；最多保存 128 张/96MB，超出自动淘汰旧图。
- **Unicode 支持**：宽字符（CJK 两格）、组合字符、ZWJ Emoji 序列、Emoji 变体选择符、DEC 特殊图形字符集、6 种下划线（单线、双线、波浪、点线、虚线）以及带颜色的下划线。
- **方块元素无间隙**：U+2580–U+259F（`█` `▀` `▄` 以及八分之一/象限/阴影块）由 GPU 按单元格边界程序化绘制，不再受字体行距影响；fastfetch / chafa 等用方块拼出的图形上下行之间不会出现细缝。

### 终端能力

- **无限滚动历史**：`history` 是只增不减的 `Vec<Row>`，不设行数上限，也没有隐藏的环形缓冲截断；列宽变化时会重排（reflow）保留全部内容与宽字符；仅改变行数或列宽重排时会忽略光标下方的空白填充行，避免把真实内容误推进回滚历史。
- **窗口缩放去抖**：连续拖动窗口时只立即调整渲染表面/裁剪区域，活动终端在停止改变大小约 100ms 后才统一 reflow 并向 PTY 发送一次最终尺寸（类似 foot 的 `resize-delay-ms`），避免 fish + Tide 等提示符在连续 SIGWINCH 与重绘竞态中留下残影或碎片；非活动标签页继续 120ms 去抖并分批 reflow。
- **VT 兼容性**：完整实现常用控制序列与模式：
  - C0/C1 控制、CSI 光标/擦除/插入/删除/滚动、滚动区域 DECSTBM、原点模式、插入模式、制表位、DECALN、软/硬复位；
  - 备用屏幕（47 / 1047 / 1048 / 1049）以及主/备屏独立的 Kitty 键盘栈；
  - 真彩色（分号与冒号两种 SGR 38/48/58 形式）、256 色、`38/48/58` 的颜色，以及粗体/暗色/斜体/下划线样式与下划线颜色/慢闪(5)/快闪(6)/反显/隐藏/删除线/上划线/上标(73)/下标(74) 等 SGR 属性；慢闪与快闪文本会按 1s / 0.5s 周期真正闪烁（默认硬开/硬关；`ui.text_blink_fade = true` 时平滑淡入淡出）；
  - Kitty 键盘协议：`CSI > flags u` 压栈、`CSI < n u` 出栈、`CSI = flags ; mode u` 增强、`CSI ? u` 查询；支持消歧、事件上报、备用键值、全键上报、文本上报与序列号；
  - 鼠标上报：X10 / 1000 / 1002 / 1003，编码支持 SGR (1006)、UTF-8 (1005)、urxvt (1015)、X10；备用屏滚轮在没有鼠标上报时会转换为方向键，方便 `less`/`man` 滚动；
  - 括号粘贴（2004）、焦点上报（1004）、同步输出（2026，真正延迟合帧，收到关闭序列或 150ms 安全超时后统一刷新）、修改其他键状态（2048）等；
  - OSC：标题（0/2）、调色板（4/104）、当前目录（7）、超链接（8）、默认前景/背景/光标颜色与查询（10/11/12/110/111/112）、剪贴板（52，受 `behavior.osc52` 控制）、OSC 133 提示符与命令块标记（A/B/C/D，用于查找范围筛选、`Ctrl+Shift+↑/↓` 提示符跳转及 `Ctrl+Shift+PageUp/PageDown` 命令块跳转）；
  - 查询响应：DA1/DA2/DA3、DSR、DECRQM、DECRQSS（SGR / 光标样式 / 滚动区域）、XTWINOPS 14/18/21；
  - DECSCUSR 光标样式（块/下划线/竖线，闪烁或常亮）。
- **光标与选区**：
  - 默认光标为 Neovide 风格竖线（`style = "bar"`）：宽为单元格的 25%、占满行高、左对齐于单元格（同 Neovim `ver25` / Neovide）；光标是一个由四个角定义的四边形，四角各自用临界阻尼弹簧追踪目标，短距离移动（同行 ≤2 格）用更快的 `short_duration_ms`；可在配置中改为 `block` 或 `underline`，程序也可通过 DECSCUSR 临时改变；
  - 鼠标拖拽选区、双击选词、三击选逻辑行（包含软换行）、`Ctrl+Shift+A` 全选可见屏；
  - 复制（`Ctrl+Shift+C`，兼容 `Ctrl+Shift+Insert`）、粘贴（`Ctrl+Shift+V`）、中键粘贴 primary 选区、`copy_on_select` 可选；
  - Wayland 下通过 `wl-copy`/`wl-paste`（并带 `xclip`/`xsel` 回退）读写系统剪贴板；Windows 下使用原生 Win32 剪贴板（无需外部程序，自动处理 CRLF）。
- **链接与路径**：OSC 8 超链接、纯文本 `http(s)://`、`file://`、`www.` 链接，以及磁盘上存在的本地路径（`/...`、`~/...`、`./...`、相对路径，支持尾部 `:行` / `:行:列`，相对路径按 OSC 7 当前目录解析）在悬停时会显示与文本同色的波浪下划线并切换指针；`behavior.link_click = "ctrl"`（默认，按住 Ctrl 悬停/单击）或 `"direct"`（直接悬停/单击打开；Shift+单击仍可选中/拖选）。`Ctrl+单击`/直接单击、`open_link` 快捷键（默认 `Ctrl+Shift+U`，作用于鼠标所在或终端光标处）在 Linux 用 `xdg-open`、在 Windows 用 `rundll32 url.dll,FileProtocolHandler` 打开。`copy_path`（默认 `Ctrl+Shift+P`）复制鼠标/光标下的路径或链接（没有命中链接时复制光标下的词）；右键菜单也提供“打开路径/链接”“复制路径/链接”。
- **复制命令输出**：`copy_output`（默认 `Ctrl+Shift+X`）或右键菜单“复制命令输出”复制当前鼠标/光标所在 OSC 133 命令块的输出（在空闲提示符处自动取上一条有输出的命令），同时把该输出块设为选区；需要 shell 发出 OSC 133 A/B/C/D 标记。
- **输入法（IME）**：通过 winit 的 Wayland `text-input`（Linux）或 Windows IME 支持中文等输入法；预编辑（拼音）直接内联显示在终端光标所在行的单元格上，`set_ime_cursor_area` 把候选窗锚定在预编辑末尾下方，因此候选窗不会挡住拼音；查找栏内同样可以输入法输入。
- **点击终端即聚焦**，并自动把 IME 光标区域同步到光标位置。

### 标签页与概览

- **多标签页**：每个标签页有独立的终端状态、无限回滚历史、PTY/shell、查找状态、选区、光标动画和前端预加载；后台标签页继续解析 PTY 输出、响应 DA/DSR 等查询，切换回来立即显示。
- **概览**（默认 `Ctrl+Shift+O` 或右键菜单“概览…”打开/关闭，原“立方体”）有两种可切换样式：
  - **iOS 风格堆叠卡片（默认，`[ui] overview_style = "stack"`）**：
    - 所有标签页以圆角预览卡片横向重叠排列，选中的卡片居中放大，两侧卡片带透视缩小、轻微下移和阴影；卡片标题以胶囊标签显示在卡片上方，选中卡片带中性亮边与 `×` 关闭按钮；
    - 背景全屏高斯模糊并压暗；卡片圆角/描边由 `shaders/cube.wgsl` 的解析 SDF 抗锯齿绘制；标签页预览为全分辨率 sRGB 纹理（离屏渲染真实内容，有输出时增量刷新）；
    - `←`/`→`（或 `↑`/`↓`/`PageUp`/`PageDown`）或鼠标滚轮切换卡片，水平拖动浏览并带回弹吸附；`Enter`/`Space` 或单击卡片切换到该标签页并关闭概览；`Esc`/右键关闭；
    - 底部 `+ 新建标签页` 按钮（或 `n`/`+`）创建新标签页并滚动到它；`×`（或选中后 `Backspace`/`Delete`/`x`）关闭标签页；`工作区 X / N` OSD 实时显示当前位置；按住卡片拖出窗口即可撕下/移动到其他 rsko 窗口（被拖动卡片会变暗）。
  - **KDE 风格 3D 立方体样式（`[ui] overview_style = "cube"`）**：
    - 标签页排列在可旋转的 3D 立方体/棱柱侧面上（参考 KDE Plasma 6 立方体效果：每个面与窗口等比，面与面之间留出间距；双面渲染，背面可透过缝隙看到）；每个面显示标签页真实渲染内容、标签标题和中性标题条；
    - 中性全局光照（半球环境光 + 主方向光 + 地面/接触阴影 + 边缘/角落 AO 压暗，无蓝色光晕）；抗锯齿采用 **TAA + FXAA 混合**：运动期间 FXAA，静止后 Halton 亚像素抖动累积 8 帧 TAA（3×3 邻域 clamp 防鬼影）；
    - `←`/`→`/PageUp/PageDown` 旋转选择，**鼠标滚轮缩放立方体**（0.45×–1.35×）；水平拖动旋转（默认向左拖顺时针、右拖逆时针），垂直拖动上下倾斜；`ui.cube_invert_x` / `cube_invert_y` 可分别反转水平/垂直拖动（`cube_invert_x` 也反转堆叠卡片拖动）；
    - 其他创建/关闭/切换/拖出操作与堆叠样式一致。
  - **切换样式**：在概览界面右上角点击 `概览样式：堆叠/立方体` 按钮，或按 `S` 键可即时切换（带短暂缩放/淡入过渡）；也可在 `rsko.toml` 的 `[ui] overview_style` 中设置默认样式。
  - **概览动画**：打开/关闭时卡片从下方弹入/滑出并淡入淡出；新建标签页时新卡片弹出淡入（立方体样式新面淡入）；**删除标签页分两段**：先让被删卡片/立方体面在约 0.16s 内轻微缩小淡出（其余卡片与高亮短暂停留），随后再用约 0.28s 弹性/缓动平滑切换到相邻标签页（堆叠卡片滑入居中、后续卡片补位；立方体样式延迟后旋转到新选中面）；滚轮/方向键切换卡片带弹性吸附，立方体旋转/缩放/TAA 收敛动画保持原样。
  - 背景模糊/压暗覆盖整个窗口（不受终端网格裁剪区限制）；**抗锯齿只作用于概览的卡片/立方体面与模糊背景，标题、提示、按钮、OSD 等 UI 文字在 AA 之后单独绘制，保持原生清晰度**；标签页数量多时预览按每帧最多 2 个轮询增量渲染，并通过脏标记只重绘有新输出的标签页/活动标签页（空闲时不再定时重绘全部预览）；窗口 resize 时非活动标签页的 reflow 会去抖并分批处理，避免几十个标签页同时更新造成卡顿。
- **快捷键旋转切换**：`Ctrl+Shift+←` / `Ctrl+Shift+→` 直接切换到相邻标签页，并播放短暂的**全窗口内容旋转过渡**（把当前标签页和相邻标签页的真实渲染内容作为相邻面绕竖轴旋转切换，带 FXAA 抗锯齿，不显示概览界面、模糊遮罩或标题/按钮）；过渡期间保留窗口透明度（预览/面纹理携带终端 alpha），并在底部显示目标 `工作区 X / N` 编号。
- **拖拽标签页**：
  - 在概览（堆叠卡片或立方体样式）中按住某个标签页/面拖出窗口即可把它拖走；被拖动项变暗；
  - 松手时如果落点在其他 rsko 窗口上，该窗口会接管这个标签页（通过 Unix socket + `SCM_RIGHTS` 传递 PTY master fd，并序列化终端画面/回滚/模式/颜色，**shell 进程继续运行**），并用概览动画把新标签页接入；
  - 如果没有其他 rsko 窗口接收，则自动**撕下为独立的新 rsko 窗口**，同样保留正在运行的 shell 和终端内容。标签拖出后原概览淡出并移除该标签页；仅剩最后一个标签页被拖出时源窗口关闭。

### 查找与菜单

- **查找栏**（`Ctrl+Shift+F` 或右键菜单“查找…”）：
  - 增量查找整个回滚历史 + 当前屏（备用屏时只查当前备用屏）；
  - 所有匹配高亮为黄色，当前匹配高亮为强调蓝，右上角显示 `当前/总数`；非法正则显示 `正则错误`；
  - 搜索栏内按钮（也可用键盘切换）：`.*` 正则（Rust regex 语法，`Alt+R`）、`Aa` 区分大小写（`Alt+C`）、`W` 整词匹配（`Alt+W`）、`全部/输出/命令` 范围筛选（`Alt+F` 循环）；按 **OSC 133 A/B/C/D** 命令块范围筛选时，`输出` 只查命令输出（C–D），`命令` 只查提示符/命令行（A–C）；没有 OSC 133 标记时范围筛选为空；
  - `Enter` / `↓` / `Tab` 下一个，`Shift+Enter` / `↑` / `Shift+Tab` 上一个，**自动平滑滚动**到匹配位置；没有匹配时显示 `0/0`；
  - 支持正常文本编辑按键：`←/→`、`Home/End`、`Ctrl+A/E`、`Backspace/Delete`、`Ctrl+W`、`Ctrl+U`，以及 IME 组合输入；
  - `Esc` 或点击栏外关闭；右上角 `↑` `↓` `×` 与筛选按钮均可点击并带悬停高亮。
- **右键菜单**（右键或 `Shift+F10` / 菜单键）：
  - 复制（有选区时可用）、粘贴、全选、查找…、清除回滚历史；
  - 支持鼠标悬停点击与键盘 `↑/↓/Enter/Esc` 导航；带圆角、描边、阴影与淡入动画。
  - 当运行中的程序捕获了鼠标（如 vim 鼠标模式）时，按住 `Shift` 再右键可强制打开 rsko 的菜单，`Shift+左键` 同样可强制本地选择。

### 动效（默认全部开启，均可在 TOML 关闭）

- **平滑光标**：借鉴 Neovide 的四角临界阻尼弹簧（`ω = 4 / animation_length`，解析解积分），每个角独立运动；短跳用 `short_duration_ms`（默认 45ms），长跳用 `duration_ms`（默认 90ms），`smooth = false` 时瞬移。
- **光标拖尾**：像 Neovide 一样按运动方向计算每个角与移动方向的对齐度，前角先到、后角滞后（`trail_size`，默认 0.8）；竖线水平移动时会像橡皮筋一样横向拉伸，斜向移动时四角错开。想要额外的离散残影可设 `trail_length > 0`（默认 0 关闭）。
- **光标轻微阴影**：`cursor.glow = true` 时不再给光标套大范围光晕，而是使用与光标完全同心（0 偏移）的紧凑光标色柔光（颜色取 `colors.cursor`，约 2px 模糊、低透明度）；光晕随光标呼吸缩放，并沿用网格边缘淡出，不会溢出内边距或覆盖其他 UI。`glow_intensity` 控制阴影深浅。
- **紧凑面板阴影**：查找栏阴影从 18px 大光晕缩小到约 5px 的柔和投影，不再拖出巨大黑边。
- **光标粒子 VFX（Neovide 同款）**：沿光标移动轨迹生成粒子，默认开启全部三种 `["railgun", "torpedo", "pixiedust"]`，可多选 `railgun`（螺旋小环）、`torpedo`（散射圆环）、`pixiedust`（漂浮方块）。物理参数与 Neovide 对齐（`vfx_opacity`、`vfx_particle_lifetime`、`vfx_particle_density`、`vfx_particle_speed`、`vfx_particle_phase`、`vfx_particle_curl`），所有特效都裁剪在终端网格内并在边界柔和淡出，不会溢出窗口或被裁出硬边。
- **新文本淡入**：正常屏幕（主屏）底部新写入/变化的字符与色块按 `ui.text_fade`（默认开启）与 `ui.text_fade_ms`（默认 70ms，`0` 关闭）从透明平滑淡入；整行新输出共享同一出生时间所以仍按整段 shaping，逐字流式输出也不会卡。删除/清空立即生效不淡出；历史回滚行、备用屏（vim/btop 等 TUI）、`ui.animations = false`、`ui.text_fade = false`，以及前台进程名命中 `ui.text_fade_exclude_apps`（默认 `["cava"]`，Linux 按 `/proc/<pgrp>/comm` 探测、不区分大小写）时不启用，避免 cava 等持续重绘程序闪烁。
- **ANSI 闪烁文本淡入淡出**：`SGR 5/6` 默认按周期硬切显示/隐藏；在配置中开启 `ui.text_blink_fade = true` 后改为平滑的余弦淡入淡出（默认关闭）。
- **自制着色器渲染协议（终端内 GLSL）**：通过自定义 DCS `ESC P + s <header>\n<GLSL 源码> ESC \` 在终端里嵌入并实时渲染 GLSL fragment shader：
  - header 使用空白分隔的 `key=value`：`cmd=set|delete|clear`、`id=<u32>`（0/省略自动分配，重复 id 会替换旧 shader）、`cols=<单元格列数>`、`rows=<单元格行数>`、`mode=auto|full|shadertoy`（默认 auto：定义 `mainImage` 且无 `main` 时按 Shadertoy 包装，否则按完整 GLSL 处理）；
  - **完整 GLSL 450 fragment shader**：自有 `#version`/`void main()`、多个函数/结构体/数组/矩阵/循环/`switch`/位运算/导数/`discard`、自定义输出变量（支持 `gl_FragColor` 回退与 `gl_FragDepth` 安全忽略）；`in` varying 会自动合成一个全屏四边形顶点阶段（`vec2` 为矩形内 uv、标量取 u、int/uint 为 0），无需另写 vertex shader；同时兼容旧式 `varying`、`texture2D()` 等写法；
  - **内置与自动绑定**：`iResolution`（vec3）、`iTime`（float，秒）、`iFrame`（int）、`rskoFragCoord` 始终可用；默认 uniform 块中名为 `u_time`/`time`、`u_frame`/`frame`、`u_resolution`/`resolution`/`u_viewport`、`u_rect`/`rect` 的成员每帧自动填值；其余默认 uniform、自定义 uniform 块、SSBO/storage buffer、`sampler2D`/`samplerCube`/shadow/integer sampler、`image2D` storage image 都会自动分配绑定并惰性创建默认资源（采样纹理为纯白占位、SSBO 清零，写操作不会影响终端）；组合 sampler 自动拆成 texture + sampler；
  - **编译链路**：优先调用系统 `glslangValidator`（`-V -R --amb --aml`，Arch 上安装 `glslang` 即可）编译为 SPIR-V，再经 `naga`（`spv-in` + `wgsl-out`）转成 WGSL 并校验；若系统无 glslang 则回退到 naga 自带 `glsl-in`（覆盖较基础的 450 子集）；语法错误只记日志，不接管终端，同 id 的替换/删除/清屏与旧协议一致；GPU 管线按 shader 资源惰性创建并缓存（自动申请可选的 storage texture / f16 / cube array 设备能力）；
  - **输出与动画**：fragment 输出按 sRGB 解释、经离屏目标合成并预乘 alpha 混合（`discard`/半透明可透出终端背景）；时间从 shader 放置时刻起算，存在可见 shader 时持续按刷新率重绘；
  - **布局与生命周期**：区域按绝对行/列锚定，随文本滚动、回滚、输出平滑滚动移动，裁剪在终端网格内；显示后光标自动换到矩形下方行首；`CSI 2J`、备用屏切换、清除回滚会清理；最多 32 个 shader；
  - 仓库附带示例，推荐用内置 CLI 发送：
    ```bash
    ./target/release/rsko-cli shader examples/plasma.glsl --id 1 --cols 50 --rows 20
    ./target/release/rsko-cli shader examples/full.glsl --id 2 --mode full --cols 50 --rows 20
    ./target/release/rsko-cli shader examples/cube_triangle.glsl --id 3 --mode full --cols 60 --rows 22
    ./target/release/rsko-cli shader --delete 1
    ./target/release/rsko-cli shader --clear
    ```
    旧的 Python 脚本 `tools/rsko-shader.py` 与兼容 Windows PowerShell 5.1 的 `tools/rsko-shader.ps1` 仍保留可用：
    ```powershell
    .\tools\rsko-shader.ps1 examples\plasma.glsl -Id 1 -Cols 50 -Rows 20
    .\tools\rsko-shader.ps1 -Clear
    ```
    若系统执行策略阻止运行脚本，可用 `powershell -ExecutionPolicy Bypass -File .\tools\rsko-shader.ps1 ...`。
  - 限制：没有真实外部纹理/`iChannel*`/`iMouse`；不支持任意自定义 vertex shader（仅 fragment，`in` varying 使用合成顶点阶段）、纹理/sampler 数组、把 `sampler2D` 作为函数参数传递（组合 sampler 会被改写为 texture + sampler，构造器须直接用于采样调用）；受 naga 限制，`textureQueryLod`、`interpolateAt*`、`samplerBuffer`、`switch` 贯穿 fall-through、`imulExtended`/`umulExtended` 等少数特性暂不支持。
- **文本阴影**：终端字符（含方块元素 `█▀▄`、阴影块与制表符等程序化字符）绘制前先画一层偏移投影（普通字符约 0.75×1px，程序化字符取整 1px）：普通字符使用深色阴影（黑色、约 55% 透明），**粗体字符的阴影使用字符自身色相的暗化版本（RGB × 0.4、约 55% 不透明度）**，让文字在透明/模糊背景上保持立体感但不会出现过亮的彩色光晕；可用 `ui.text_shadow = false` 关闭（支持热重载）。
- **光标呼吸/缩放闪烁**：默认 `blink_style = "expand"`（同 VSCode `expand`）：光标不再硬开/硬关，而是以余弦曲线在 `blink_interval_ms` 半周期内从完整高度平滑收缩到中心并淡隐，再平滑展开回来；`smooth` 仅做呼吸淡隐，`blink` 保留传统硬闪。静态光标与传统 `blink` 仍用单元格反色；`expand`/`smooth` 下块光标用真实四边形缩放淡隐，避免文字在脉冲满值时闪进闪出；光晕随光标一起呼吸。
- **平滑滚动**：滚轮、`Shift+PageUp/PageDown`、`Ctrl+Shift+Home/End`、查找跳转与提示符跳转都使用平滑滚动；**新文本输出**入滚动历史时也复用同一缓动（视口先保持上一帧内容，再平滑上移；普通批量输出如 `seq 1 100`/`fastfetch | lolcat` 可滑完最多约 4 屏，极快流式输出有上限且首帧不被空闲时间吞掉缓动）。`scrolling.smooth = false` 可全部关闭。
- **自动淡出滚动条**：滚动时显示，停留约 0.45 秒后渐隐；仅查看实时输出时不显示。
- **查找栏 / 上下文菜单**：淡入 + 轻微下滑的动画。
- **背景渐变与窗口透明度**：`window.background_gradient = ["#2b303b", "#15171c"]` 与 `window.opacity = 0.86`（Linux 透明需要合成器支持，不支持时自动回退不透明；Windows 默认 `opacity = 0.5` 并启用 DWM `backdrop = "mica"`）。
- **固定节奏提交帧**：`[ui] frame_pacing = true`（默认开启）时，动画、平滑滚动、光标移动和连续输出期间按固定阶段节拍提交帧（`frame_rate` 默认 `60`，可设 15–240 的数字或 `"display"` 跟随当前显示器刷新率；未知刷新率时回退 60Hz）：事件只合并状态/dirty，`about_to_wait` 用 `WaitUntil` 在下一次 `next_frame_at` 请求重绘，不阻塞渲染线程；落后时跳过错过的帧槽而不补帧，空闲时停止定时重绘。这样动画期间帧间隔保持稳定，不再一会快一会慢。设为 `frame_pacing = false` 可恢复按事件/vsync 尽快提交（输入回显延迟最低但节奏随事件突发波动）。
- **低空闲负载**：光标常亮、失焦或使用传统 `blink` 时只在闪烁边界触发重绘；`expand` / `smooth` 呼吸动画激活期间需要连续帧保持平滑（光标不可见或窗口失焦时自动停止重绘）。

### 配置（TOML）与热重载

首次运行且未指定 `--config` 时，会在 Unix 的 `$XDG_CONFIG_HOME/rsko/rsko.toml`（默认 `~/.config/rsko/rsko.toml`）或 Windows 的 `%APPDATA%\rsko\rsko.toml` 生成一份带中文注释的默认配置。仓库根目录的 [`rsko.toml`](rsko.toml) 即该模板。

主要配置段：

| 段 | 说明 |
| --- | --- |
| `[font]` | `family`、`fallback`、`size`、`line_height`、`weight`、`ligatures`、`features`、`hinting` |
| `[window]` | `title`、`cols`、`rows`、`padding_x/y`、`opacity`、`background_gradient`、`backdrop`（Windows：`none` / `mica` 默认 / `mica_alt` / `acrylic`）、`decorations`（默认 `true`；设为 `false` 隐藏标题栏/窗口边框） |
| `[colors]` | 可选的 One Half Dark 覆盖项：背景/前景/光标/选区/匹配高亮/UI 颜色，以及 16 色 `palette` |
| `[cursor]` | `style`（默认 `bar`，可选 `block`/`underline`）、`blink`、`blink_style`（`expand` 默认 / `smooth` / `blink`）、`blink_interval_ms`、`smooth`、`duration_ms`（长动画，默认 90）、`short_duration_ms`（短跳，默认 45）、`trail`、`trail_size`（Neovide 式前/后角滞后，默认 0.8）、`trail_length`（额外残影个数，默认 0 关闭）、`glow`、`glow_intensity`、`vfx`（粒子模式列表，默认开启全部三种：`["railgun", "torpedo", "pixiedust"]`）、`vfx_opacity`、`vfx_particle_lifetime`、`vfx_particle_density`、`vfx_particle_speed`、`vfx_particle_phase`、`vfx_particle_curl` |
| `[scrolling]` | `smooth`、`duration_ms`、`wheel_lines` |
| `[ui]` | `overview_style`（概览样式：`stack` 默认 iOS 堆叠卡片 / `cube` 3D 立方体）、`animations`、`fade_ms`、`text_fade`（新文本淡入开关，默认 true）、`text_fade_ms`（新文本淡入时长，默认 70，0 关闭）、`text_fade_exclude_apps`（这些前台程序内禁用文本淡入，按进程名不区分大小写匹配，默认 `["cava"]`，空列表关闭）、`text_blink_fade`（ANSI 闪烁文本淡入淡出，默认 false）、`cube_invert_x` / `cube_invert_y`（反转概览鼠标水平/垂直拖动，默认 false）、`text_shadow`（文本阴影，默认 true）、`scrollbar`、`scrollbar_fade_ms`、`frame_pacing`（固定节奏提交帧，默认 true）、`frame_rate`（目标帧率：15–240 的数字或 `"display"` 跟随当前显示器刷新率，默认 60） |
| `[shell]` | `program`（留空则 Unix 用 `$SHELL`，Windows 优先 pwsh/powershell，回退 cmd.exe）、`args` |
| `[behavior]` | `copy_on_select`、`bold_brightens`、`osc52`、`open_urls`（打开链接/路径总开关，默认 true）、`link_click`（`ctrl` 默认 Ctrl+单击 / `direct` 直接单击打开，Shift+单击仍可选中） |
| `[keybindings]` | `style`（快捷键风格：`linux` 默认 / `windows`）、所有应用级快捷键（`overview`、`copy`、`paste`、`select_all`、`open_link`、`copy_path`、`copy_output`、`find`、`menu`、`prev_tab`、`next_tab`、`page_up`、`page_down`、`scroll_top`、`scroll_bottom`、`prompt_prev`、`prompt_next`、`command_prev`、`command_next`、`new_tab`、`close_tab`）；每个动作可写单个按键字符串或字符串数组，`""`/`[]` 禁用；重复绑定或非法键名会报错 |

保存配置文件后约 0.4 秒内自动热重载，无需重启：颜色主题、字体/字号/行高、内边距、光标样式与闪烁、滚动与各项动画、查找栏/菜单、VFX、透明度（仅窗口本来就是透明模式时）等即时生效；TOML 解析或校验失败时保留旧配置并在日志里报错，不会崩溃。`shell` 配置（启动的命令/shell）不会影响已运行的进程，需重启 rsko 生效；不透明启动的窗口无法在运行中切换为透明。

配置错误会带着文件名、行列和字段名报错。所有字段都有默认值，可以只写想覆盖的部分。

### 扩展（extensions.toml）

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

| 字段 | 说明 |
| --- | --- |
| `name` | 扩展名称（必填，也用作安装目录名） |
| `description` | 扩展描述（可选） |
| `git` | 远程仓库 URL（`get.git = true` 时必填） |
| `get.git` | 布尔值；为 `true` 时 clone 顶层 `git` URL 并编译安装 |
| `get.binary` | 动态库文件内容的 base64（支持换行/空白） |
| `get.command` | 自定义下载命令（字符串经 `sh -c`/`cmd /C` 执行，或字符串数组直接 exec）。命令必须最后输出 `!["/path/a.so", ...]!`（JSON 字符串数组，路径可为相对配置文件目录的相对路径），解析成功并复制文件后才算成功；会自动挑选动态库 |
| `get.path` | 直接从本地路径加载动态库（不下载、不复制、不编译）：可以是动态库文件路径，或包含唯一可识别动态库的目录；相对路径相对 `extensions.toml` 所在目录解析。启用时在启动阶段直接加载，不走后台安装流程，也不会弹出重启提示（修改 `enabled` 后仍需重启 rsko） |
| `sha256` | 可选。仅对 `get.binary` 校验解码后的字节；不匹配则拒绝启用并在日志中警告。`get.git`、`get.command`、`get.path` 时忽略 |
| `author` / `email` | 作者与可选邮箱 |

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
- Rust 扩展使用 SDK [`sdk/rsko-ext`](sdk/rsko-ext/src/lib.rs)（提供安全 trait 与 `export_extension!` 宏），C 扩展使用头文件 [`include/rsko_ext.h`](include/rsko_ext.h)；完整示例见 [`examples/extension-demo`](examples/extension-demo/src/lib.rs)。Rust 扩展仓库可在 `Cargo.toml` 中设置 `crate-type = ["cdylib"]` 并依赖 `rsko-ext`（可写 `rsko-ext = { git = "https://github.com/mifongjvav/rsko", package = "rsko-ext" }` 或本地 path）。构建示例：`cargo build --release -p extension-demo`，产物为 `target/release/librsko_demo_extension.so`（可用于 `get.binary` 的 base64 配置测试，默认快捷键 `Ctrl+Alt+F2` 切换窗口标题，并在右上角绘制 `EXT` 覆盖层）。
- **测试插件（启动时发送 XDG 通知）**：[`examples/extension-notify`](examples/extension-notify/src/lib.rs) 在 `on_startup` 中调用 `notify-send`，通过会话 D-Bus 的 XDG Desktop Notifications 接口（`org.freedesktop.Notifications.Notify`）发送“rsko 扩展测试通知”。构建：`cargo build --release -p extension-notify`，产物为 `target/release/librsko_notify_extension.so`（需要系统安装 `notify-send`/libnotify 以及运行中的通知守护进程）。在 `rsko.toml` 同目录创建 `extensions.toml` 即可测试（把路径换成实际仓库路径）：

  ```toml
  [
    {
      name = "rsko-notify-test",
      description = "rsko 启动时通过 XDG 通知协议发送测试通知",
      author = "rsko",
      get = { path = "/mnt/XFS/rsko/target/release/librsko_notify_extension.so" },
      enabled = true
    }
  ]
  ```

  `get.path` 不需要复制/编译，重启 rsko 后加载插件即直接发送测试通知，不会弹出重启确认框。

- **嵌套 Wayland 合成器 / 窗口管理器插件**：[`examples/extension-wayland-wm`](examples/extension-wayland-wm/src/lib.rs) 把当前终端网格变成最小嵌套 Wayland 合成器/WM，让 Wayland 程序以浮动窗口形式渲染在终端文字上方，并让 `fastfetch` 把 WM 识别为 `rsko`。
  - 原理：插件在 `on_early_init` 中创建符号链接 `$XDG_RUNTIME_DIR/rsko-wm-<pid>`，默认指向进入 rsko 前的宿主 `WAYLAND_DISPLAY` socket，并把 shell 的 `WAYLAND_DISPLAY` 设为这个符号链接。收到启用命令时把符号链接原子切换到插件进程内嵌套 socket，关闭时切回宿主 socket；之后在 shell 中启动的所有进程（包括已有 shell 的子进程）无需重新注入环境变量即可切换目标。嵌套 socket 由 rsko 进程监听，`SO_PEERCRED` 的 peer PID 对应 `rsko`，因此 `fastfetch` 报告 WM 为 `rsko`。
  - 构建：`cargo build --release -p extension-wayland-wm`，产物 `target/release/librsko_wayland_wm.so`。在 `extensions.toml` 中启用（路径替换为实际仓库路径）：

    ```toml
    [[extensions]]
    name = "wayland-wm"
    enabled = true
    get = { path = "/mnt/XFS/rsko/target/release/librsko_wayland_wm.so" }
    ```

    重启 rsko（使用服务端时先 `pkill -f 'rsko --server'`）后，新 shell 会自动带有指向宿主的 `WAYLAND_DISPLAY` 符号链接。
  - 开关：通过 PTY DCS 序列控制（插件会从输出中剥离该序列）：`rsko-cli wm on|off|toggle`（等价于 `printf '\033P+rsko-wm;on\033\\'` 等）。启用后运行 `foot &` 等 Wayland 客户端，其窗口会浮在终端网格内；此时运行 `fastfetch` 会显示 `WM: rsko`。`off` 后新启动的程序回到宿主合成器，已运行窗口保留在嵌套合成器中，再次 `on` 可恢复显示。
  - 交互：支持 xdg-shell toplevel、`wl_shm`（ARGB8888/XRGB8888）、`wl_seat` 指针/键盘（xkbcommon 键位映射）、`wl_output`、server-side 标题栏（标题、聚焦高亮、关闭 `×`）以及 `wl_subcompositor` 占位。点击窗口聚焦并置顶；点击窗口外的终端区域把键盘焦点还给终端；标题栏拖动移动；左右/下边缘外侧约 6px（随 UI 缩放）与顶边拖动缩放；滚轮与键盘事件转发给焦点客户端（按键重复由客户端按 `repeat_info` 自行处理）。窗口与输入裁剪在当前活动标签页的终端网格内。窗口图像位于宿主终端普通文字以及方块/象限/制表等程序化字符之上（`Frame::term_fg` 先于 `overlay_images` 绘制），而搜索栏、右键菜单、滚动条等 rsko UI 仍绘制在窗口之上。
  - 限制：仅支持 `wl_shm` 软件缓冲（无 dmabuf/GPU 加速）；未实现 xdg-popup、text-input/IME、剪贴板/拖放同步（`wl_data_device_manager` 为空实现，仅用于满足 foot 等客户端启动检查）、layer-shell、工作区；不绘制客户端自定义光标（宿主文字光标仍可见）；嵌套客户端按 1x 逻辑像素渲染，标题栏/按钮随宿主 UI 缩放；窗口透明区域会先合成到不透明深色背景（不保留半透明穿透终端文字/模糊效果）；概览打开时隐藏窗口与输入。仅支持 Unix。

### 快捷键

应用级快捷键可在 `rsko.toml` 的 `[keybindings]` 中完全重映射（单个字符串或数组，`""`/`[]` 禁用），并支持两种快捷风格：

- **Linux 风格（`style = "linux"`，默认）**：传统终端习惯，`Ctrl+C` 始终作为终端中断，复制使用 `copy` 绑定（默认 `Ctrl+Shift+C` / `Ctrl+Shift+Insert`）。
- **Windows 风格（`style = "windows"`）**：选中文本时 `Ctrl+C` 复制选区并消费按键；没有选区时 `Ctrl+C` 不拦截，正常发送给终端作为中断（SIGINT）。

`new_tab` / `close_tab` 默认不绑定（配置中为空），可按需设置例如 `"Ctrl+Shift+T"` / `"Ctrl+Shift+W"`；重复绑定、未知修饰键或键名会在配置校验时报错。重构后右键菜单里的快捷键提示也会跟随 `[keybindings]` 更新。

| 默认快捷键 | 功能 |
| --- | --- |
| `Ctrl+Shift+F`（可改） | 打开/关闭查找栏 |
| `Ctrl+滚轮` | 放大 / 缩小字体（6–72pt，实时重建字体与网格） |
| `Enter` / `Shift+Enter`（查找栏内） | 下一个 / 上一个匹配 |
| `Ctrl+Shift+O`（可改） | 打开/关闭概览（默认堆叠卡片，可切换 3D 立方体样式） |
| `Ctrl+Shift+←` / `Ctrl+Shift+→` | 直接旋转当前标签页内容切换到上一个 / 下一个标签页（不打开立方体） |
| `Ctrl+Shift+C` / `Ctrl+Shift+Insert`（Windows 风格额外支持有选区时 `Ctrl+C`） | 复制选区到剪贴板 |
| `Ctrl+Shift+V`（可改） | 从剪贴板粘贴（遵循括号粘贴模式） |
| `Ctrl+Shift+A`（可改） | 全选当前屏幕 |
| 鼠标中键 | 粘贴 primary 选区 |
| 鼠标右键 / `Shift+F10` / `ContextMenu`（可改） | 打开上下文菜单（含“查找…”与“清除回滚历史”） |
| `Ctrl+单击` 链接/路径 | 用 `xdg-open` 打开 |
| `Ctrl+Shift+U`（可改 `open_link`） | 打开鼠标所在/终端光标处的 URL 或本地路径 |
| `Ctrl+Shift+P`（可改 `copy_path`） | 复制鼠标/光标下的路径或链接（无链接时复制光标下的词） |
| `Ctrl+Shift+X`（可改 `copy_output`） | 复制当前/上一条 OSC 133 命令的输出 |
| `Shift+PageUp` / `Shift+PageDown`（可改） | 向上/向下翻一页历史 |
| `Ctrl+Shift+Home` / `Ctrl+Shift+End`（可改） | 跳到历史最顶端 / 回到实时底部 |
| `Ctrl+Shift+↑` / `Ctrl+Shift+↓`（可改） | 跳到上一个 / 下一个 OSC 133 提示符标记 |
| `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown`（可改） | 跳到上一个 / 下一个 OSC 133 命令块（优先命令输出起点 C，无命令块标记时回退到提示符） |

---

## 构建与运行

### 依赖

以 Arch Linux 为例（其它发行版对应安装开发包即可）：

```bash
sudo pacman -S --needed base-devel rustup pkgconf \
  freetype2 fontconfig libxkbcommon wayland mesa vulkan-icd-loader \
  ttf-cascadia-code noto-fonts-cjk noto-fonts-emoji
```

- 编译器：Rust 1.88+（edition 2021）。
- 系统库：FreeType 2、fontconfig、Wayland 客户端库（winit 自行加载）、Vulkan 或 OpenGL ES 驱动。
- 字体：默认配置假设系统装有 `Cascadia Code NF`（Nerd Font 版）、`Noto Sans Mono CJK SC`、`Noto Color Emoji`、`DejaVu Sans Mono`；缺字体时会自动回退到系统等宽字体并记录一条日志。
- 桌面图标：Linux/Wayland 下客户端不能直接设置任务栏图标，rsko 启动时会自动在 `$XDG_DATA_HOME`（默认 `~/.local/share`）写入 `applications/rsko.desktop`（含中英文 `GenericName` / `Comment`）与 `icons/hicolor/{scalable,256x256}/apps/rsko.{svg,png}`（带 `X-Rsko-Managed=true` 标记，不覆盖发行版/用户自定义的 desktop 文件），供面板按 `app_id=rsko` 显示内置 Logo；设置环境变量 `RSKO_NO_DESKTOP_INTEGRATION=1` 可禁用。发行版桌面文件在 `assets/rsko.desktop`，Release 包也附带 `share/` 下的 desktop、图标、Shell 补全和 man page。

### 编译

```bash
cargo build --release
./target/release/rsko
```

同时会构建命令行辅助工具 `target/release/rsko-cli`。也可以直接 `cargo run --release -- ...`。

### rsko-cli 辅助工具

`rsko-cli` 把终端控制序列输出到 stdout，可在 rsko 会话中直接使用（也会随 Release 打包）：

- **输出图片（Sixel）**：`rsko-cli image <FILE>`，支持 PNG / JPEG / GIF（首帧）/ BMP，自动量化到最多 255 色并做 Floyd–Steinberg 抖动（`--no-dither` 关闭）；支持 `--width` / `--height`（按比例缩放，同时指定时作为 fit 框）、`--scale`；支持 stdin（`-`）。PNG 的 alpha < 128 像素按透明跳过，其它半透明像素与窗口深色背景合成。超过 rsko 限制（8192px / 32MP）的图片会自动等比缩小。生成标准 DEC Sixel，由 rsko 的 Sixel 解码器按像素显示。

  ```bash
  ./target/release/rsko-cli image screenshot.png --width 640
  chafa --format png logo.png | ./target/release/rsko-cli image --width 320 -
  ```

- **渲染 GLSL**：`rsko-cli shader [--id N] [--cols C] [--rows R] [--mode auto|full|shadertoy] FILE`，或 `--delete ID` / `--clear`；文件为 `-`/省略时从 stdin 读取。发送与 `tools/rsko-shader.py` 相同的 DCS 协议。

  ```bash
  ./target/release/rsko-cli shader examples/plasma.glsl --id 1 --cols 50 --rows 20
  ./target/release/rsko-cli shader examples/full.glsl --mode full --cols 50 --rows 20
  ./target/release/rsko-cli shader --delete 1
  ./target/release/rsko-cli shader --clear
  ```

- **嵌套 Wayland WM 开关**：`rsko-cli wm on|off|toggle`，直接发送 `rsko-wm` DCS 序列（等价于 `printf '\033P+rsko-wm;on\033\\'`）。
- **ANSI/SGR 可视测试**：`rsko-cli ansi-test`（原 `tools/ansi-test.sh` 已移入 CLI），覆盖 16/256/24 位真彩色、SGR 属性、下划线样式与颜色、慢/快文本闪烁、上下标、同步输出 2026 合帧动画与 150 ms 超时回退；`--no-animation` 可跳过休眠与动画。
### Shell 补全、man page 与桌面文件

仓库提供 `rsko` 与 `rsko-cli` 的 fish/zsh/bash 补全、`rsko(1)` / `rsko-cli(1)` man page 和桌面条目；Linux Release 压缩包会安装到标准 `share/` 目录：

- **fish**：`tools/rsko.fish`、`tools/rsko-cli.fish`（子命令、选项说明、`wm on/off/toggle`、`shader --mode auto/full/shadertoy`、图片/shader 文件路径补全）：

  ```bash
  mkdir -p ~/.config/fish/completions
  ln -sf "$PWD/tools/rsko.fish" ~/.config/fish/completions/rsko.fish
  ln -sf "$PWD/tools/rsko-cli.fish" ~/.config/fish/completions/rsko-cli.fish
  ```

- **bash**：`tools/rsko.bash`、`tools/rsko-cli.bash`（`source` 使用，或复制/链接到 `/usr/share/bash-completion/completions/rsko` 与 `.../rsko-cli`）。
- **zsh**：`tools/_rsko`、`tools/_rsko-cli`（复制到 `$fpath` 中的目录，如 `/usr/share/zsh/site-functions/` 或 `~/.local/share/zsh/site-functions/`）。
- **man page**：

  ```bash
  man ./man/rsko.1
  man ./man/rsko-cli.1
  # 安装：sudo install -Dm644 man/rsko.1 man/rsko-cli.1 /usr/local/share/man/man1/
  ```

- **.desktop**：`assets/rsko.desktop` 供发行版/Release 打包；运行时自动安装的 `~/.local/share/applications/rsko.desktop` 与图标由 `src/desktop.rs` 管理，可用 `desktop-file-validate assets/rsko.desktop` 校验。Release 压缩包对应路径为 `share/applications/rsko.desktop`、`share/icons/hicolor/...`、`share/man/man1/rsko{,-cli}.1`、`share/bash-completion/completions/rsko{,-cli}`、`share/zsh/site-functions/_rsko{,-cli}` 和 `share/fish/vendor_completions.d/rsko{,-cli}.fish`。

### 浏览器（WebGPU / wasm32，实验性）

整机浏览器版把同一套 `App` / `Renderer` / `Terminal` 逻辑编译为 `wasm32-unknown-unknown`，通过 winit web 与 wgpu WebGPU 在浏览器中运行完整终端 UI（标签页、概览、查找、右键菜单、选区、链接等）。

- 浏览器需支持 WebGPU（新版 Chrome / Chromium / Edge；Firefox 需启用 WebGPU），并通过 HTTP(S) 访问（ES module / wasm 不能从 `file://` 加载；剪贴板 API 需要 `localhost` 或 HTTPS）。
- 需要安装 wasm target 与 wasm-bindgen CLI（版本与 `Cargo.lock` 里的 `wasm-bindgen` 一致）：

  ```bash
  rustup target add wasm32-unknown-unknown
  cargo install wasm-bindgen-cli --version 0.2.131 --locked
  ./web/build.sh
  ```

  `web/build.sh` 会生成 `web/rsko.js` 与 `web/rsko_bg.wasm`（构建产物不入库，已加入 `.gitignore`）。

- 运行与后端：

  ```bash
  python3 web/serve.py 8080
  ```

  `web/serve.py` 仅使用 Python 标准库，同时托管静态页面并把 `/ws` 桥接到本机 PTY（每条 WebSocket 连接启动一个 `$SHELL`；终端尺寸变化以文本帧 `{"type":"resize","cols":...,"rows":...}` 同步 `TIOCSWINSZ`；服务进程名通过 `PR_SET_NAME` 设为 `rsko-wasm`，并向 shell 导出 `TERM_PROGRAM=rsko-wasm` / `TERM_PROGRAM_VERSION=0.2.1`，因此 fastfetch 等按父进程链识别终端的工具会显示 `rsko-wasm`）。打开：

  - `http://localhost:8080/?pty=/ws`：连接本机真实 shell（也可用 `?pty=ws://host:port/path`，或在 JS 启动前设置 `globalThis.rskoPtyUrl` 连接任意 raw-bytes WebSocket PTY；二进制帧为原始终端字节）。
  - `http://localhost:8080/`：没有后端时使用内置演示 shell（`help` 查看命令，支持行编辑、历史、`echo`/`cd`/`clear` 等）。

- 配置：`web/serve.py` 会在 `/rsko.toml` 提供本机配置（优先 `$XDG_CONFIG_HOME/rsko/rsko.toml` 或 `~/.config/rsko/rsko.toml`，不存在时回退仓库根 `rsko.toml`）；`web/index.html` 启动时通过 `fetch` 读取并作为 `globalThis.rskoConfigText` 交给 wasm 解析（`?config=URL` 可指定其它 TOML 地址）。因此本机的 `text_blink_fade = true`、配色、字体等配置在浏览器中同样生效；配置在页面启动时读取一次，修改后刷新页面即可，**不支持运行中热重载**。若地址返回 404 或解析失败则回退内置默认配置。
- 字体通过浏览器 Canvas 2D 测量和栅格化：直接使用浏览器可用字体及 CSS 回退链（不嵌入 TTF/FreeType），CJK 与 Emoji 走系统/浏览器字体回退；Nerd Font 图标是否显示取决于访问者系统。剪贴板复制通过 `navigator.clipboard.writeText`，粘贴支持 `Ctrl+Shift+V` / 浏览器习惯的 `Ctrl+V`（`readText`）以及页面 `paste` 事件。
- 终端内自定义 GLSL shader：浏览器没有 `glslangValidator`，使用 `naga` 的 GLSL 前端，并在编译前自动为普通 `uniform`/采样器/输入输出补全 `layout(binding=...)` / `layout(location=...)`，把 `u_time`、`u_resolution` 等独立 uniform 映射到每帧自动填充的资源；随仓库的 `examples/full.glsl`、`examples/plasma.glsl`、`examples/cube_triangle.glsl` 均可直接在 wasm 版渲染（仍受 naga GLSL 前端子集限制，极少数高级特性如阴影采样器可能不可用）。
- 限制：原生动态库扩展、Client/Server 模式、跨窗口标签页传递和配置运行中热重载在浏览器中不可用（配置仅在启动/刷新时读取）；IME 组合输入与浏览器保留快捷键（如 `Ctrl+W`/`Ctrl+T`）受限。

### Windows（实验性）

Windows 构建已接入：winit + wgpu DX12、portable-pty ConPTY、原生 Win32 剪贴板、系统字体扫描与 PowerShell/cmd 默认 shell。

- 环境：Rust 1.88+；推荐 MSVC 工具链（`x86_64-pc-windows-msvc`），也可用 `x86_64-pc-windows-gnu`（MinGW-w64 / llvm-mingw）。FreeType 在 Windows 下通过 `freetype-sys-nopng` 的 `bundled` 特性随源码编译（禁用 PNG 依赖，Windows 默认 `Segoe UI Emoji` 为 COLR 矢量字体不受影响），无需手动安装 FreeType / pkg-config / zlib。
- 在 Linux 上交叉编译 Windows 版（需已安装 `rustup target add x86_64-pc-windows-gnu` 以及 MinGW-w64 或 llvm-mingw 工具链）：

  ```bash
  export PATH=/path/to/mingw/bin:$PATH
  export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-clang   # 或 x86_64-w64-mingw32-gcc
  export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-clang
  cargo build --release --target x86_64-pc-windows-gnu
  # 产物：target/x86_64-pc-windows-gnu/release/rsko.exe 与 rsko-cli.exe
  ```

  若使用 llvm-mingw，Rust 仍会查找 `libgcc.a` / `libgcc_eh.a`，可在其 `x86_64-w64-mingw32/lib/` 下创建指向 `libunwind.a` 的符号链接。
- 构建与运行（PowerShell / cmd）：

  ```powershell
  cargo build --release
  .\target\release\rsko.exe
  ```

- 默认 shell：优先 `pwsh.exe`，其次 `powershell.exe`（自动加 `-NoLogo`），否则 `%COMSPEC%` / `cmd.exe`；也可在 `[shell]` 中显式配置，或用 `rsko -e cmd.exe` / `rsko -e wsl.exe`。
- 配置路径：`%APPDATA%\rsko\rsko.toml`（若没有 APPDATA 则回退 `%USERPROFILE%\.config\rsko\rsko.toml`）。
- 字体：Windows 默认配置为 `family = "Consolas"`，回退列表为 `["Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI Emoji"]`；首次启动生成的 `%APPDATA%\rsko\rsko.toml` 会直接写入这套 Windows 默认值。
- 背景材质：Windows 默认 `opacity = 0.5`、`backdrop = "mica"`（首次生成的配置自动写入）。`[window] backdrop` 支持 `none` / `mica` / `mica_alt`（Mica Alt）/ `acrylic`（亚克力）；Windows 11 22H2+ 由 DWM 系统背景材质渲染 Mica / Mica Alt / Acrylic，标题栏同步使用同一套材质并保持深色模糊；**Windows 10（1809+）自动回退到 Acrylic 亚克力模糊**（通过 `SetWindowCompositionAttribute` 的 `ACCENT_ENABLE_ACRYLICBLURBEHIND`，Mica/Mica Alt/Acrylic 均回退为亚克力客户区模糊）；由于 Windows 10 的 Acrylic 在标准原生窗口边框下会向窗口外阴影区域溢出，此时 `decorations = true` 会自动改用无边框窗口 + 内置客户端标题栏（可拖动、双击最大化、最小化/最大化/关闭按钮），使客户区覆盖整个窗口从而消除溢出；`decorations = false` 则完全隐藏标题栏；更老系统或失败时退化为普通半透明。通过 DX12 DirectComposition 透明交换链显示（默认 DX12 后端；强制 `WGPU_BACKEND=vulkan/gl` 时不支持该系统背景）。已存在的旧 Windows 配置需要手动加 `backdrop = "mica"` 并把 `opacity` 改为 `0.5`（或删除旧配置让它重新生成）。
- GPU 后端：默认按 DX12 → Vulkan → GL 顺序逐个探测，只初始化可用后端；可用环境变量 `WGPU_BACKEND=dx12` / `vulkan` / `gl` 强制指定。
- 自定义 GLSL shader：完整 GLSL 450 编译依赖 `glslangValidator.exe`。安装 Vulkan SDK（或 `glslang`），或把 `glslangValidator.exe` 放在 `rsko.exe` 同目录，或设置环境变量 `RSKO_GLSLANG` 指向它；没有时回退到 naga 自带 GLSL 前端（Shadertoy 与较基础的 GLSL）。
- 已知限制：DWM Mica / Mica Alt / Acrylic 需要 Windows 11 22H2+，Windows 10 1809+ 自动回退为 Acrylic 客户区模糊（标题栏不模糊）；两者都需要默认 DX12 DirectComposition 后端。ConPTY 在部分 Windows 版本会过滤未知 DCS 序列，可能影响 Sixel / 终端内自定义 GLSL shader 注入（普通 VT/OSC/真彩色/Kitty 键盘/鼠标不受影响）；字体/输入法/ConPTY/剪贴板为实验性适配，如遇问题请带 `RUST_LOG=rsko=debug` 日志反馈。

### 命令行

```text
rsko [--config <FILE>] [-C|--working-directory <DIR>] [-e|--command <COMMAND>...]
rsko --server [--config <FILE>] [--socket <PATH>]

--config <FILE>              指定 TOML 配置文件
-C, --working-directory DIR  指定 shell 的工作目录
-e, --command CMD [ARGS...]  以指定命令代替默认 shell（其后的所有参数都会传给该命令）
--server                     以常驻服务端前台运行（Unix，通常由普通 rsko 自动在后台启动）
--socket <PATH>              覆盖服务端/客户端使用的 Unix socket 路径
-h, --help                   帮助
-V, --version                版本
```

环境变量：`RSKO_GPU_POWER=high|low|auto` 可覆盖默认的 GPU 电源偏好（默认尝试高性能独显，然后自动回退）；`WGPU_BACKEND` 可指定 wgpu 后端（如 Windows 下 `dx12`、`vulkan`）；`RSKO_GLSLANG` 可指定 `glslangValidator` 路径。`RUST_LOG=rsko=debug` 可打开详细日志（含 GPU、字体指标、IME 事件等）。

### Client/Server 模式（Linux，加速启动）

借鉴 foot 的 client/server 架构，但服务端无需手动启动：

- 普通 `rsko`（可带 `-C`、`-e`）启动时先尝试连接 Unix socket（默认 `$XDG_RUNTIME_DIR/rsko.sock`，可用 `--socket PATH` 覆盖，权限 0600）。如果服务端还没运行，会在后台**同步启动**一个 `rsko --server`（通过 `setsid` 脱离当前会话，继承本次启动的环境变量，日志写到 socket 同名 `.log`，默认 `$XDG_RUNTIME_DIR/rsko.log`），等待 socket 就绪后再提交请求；首次启动自动拉起服务端，之后每次启动只做 socket 交接并立即退出（通常只需几毫秒）。
- 服务端启动时加载配置，初始化并预扫描 FreeType 字体数据库；每个请求由服务端 `fork` 子进程，继承预加载的配置与字体数据库（通过 `FontEngine::reconfigure()` 复用），省掉每个窗口重复的系统字体扫描和配置解析。
- 配置以服务端为准：客户端未显式传 `--config` 时使用服务端配置；显式指定且与服务端不同时会回退单进程运行以尊重客户端配置，不会干扰服务端。服务端每次收到请求前检查配置文件，有变化则重载并传给新窗口；已打开窗口仍照常独立热重载。
- 服务端使用自己的环境变量（`WAYLAND_DISPLAY` 等；首次自动启动时继承当时客户端的环境）；窗口子进程和 shell 继承服务端环境。`-C` 工作目录和 `-e` 命令由客户端请求传入。
- `rsko --server` 仍可手动前台运行（例如调试或交给 systemd），正常使用无需配置 autostart。Windows 目前保持单进程模式。

### 测试

```bash
cargo test --locked
```

在 rsko 内可直接运行可视化测试：`./target/release/rsko-cli ansi-test`（16/256/24 位真彩色、SGR 属性、下划线样式与颜色、慢/快文本闪烁、上下标、同步输出 2026 合帧动画与 150ms 超时回退；`--no-animation` 跳过休眠与动画）。

当前包含 121 个根包单元测试 + 5 个 `rsko-cli` 单元测试（共 126 项），覆盖单元格/行/宽字符、滚动与滚动区域、备用屏、VT 解析与 SGR（含慢/快闪烁、上标/下标、真彩色与下划线色）、同步输出模式 2026、Kitty 键盘协商与编码、OSC 查询/超链接/剪贴板事件、OSC 133 命令块解析、ED 3/RIS 回归、reflow（含宽字符、多次往返与空白填充行处理）、Kitty 键盘栈隔离、XTWINOPS 回归、查找匹配/编辑/宽字符命中/正则/大小写/整词/命令块范围筛选、URL/路径/行号后缀识别与命令输出提取、字体连字 shaping、形状缓存复用、光标呼吸脉冲曲线、输出平滑滚动偏移、新文本淡入与擦除不淡出、CJK/Emoji 回退与 ZWJ 字形、Nerd Font 自动回退、Neovide 风格四角弹簧/短跳/拖尾/残影光标、光标粒子 VFX 生命周期与隐藏态抑制、制表符（box-drawing）与方块元素像素对齐、行列无缝平铺、字形图集分配边界与 `Frame` 复用清理、Sixel 解码与放置、DCS 处理、GLSL→WGSL 着色器编译/校验（含 naga GLSL 回退示例与 WGSL 校验）、自定义 shader DCS 放置/删除/清屏、客户端/服务端协议编解码、扩展清单解析/安装缓存/命令路径块/sha256 校验与配置键读写、终端快照序列化与 PTY fd 传递等。

---

## 架构概览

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
    input.rs       键盘/IME/鼠标/选区/菜单/滚动交互
    links.rs       URL/本地路径识别、光标处链接操作与 OSC 133 命令输出提取
    clipboard.rs   系统剪贴板（wl-clipboard/xclip/xsel 与 Win32）与 OSC 52
    render.rs      每帧显示列表：单元格、连字 run、装饰线、光标、滚动条、查找栏、菜单
include/
  rsko_ext.h       C ABI 头文件（扩展开发）
sdk/rsko-ext/      Rust 扩展 SDK（安全 trait + export_extension! 宏）
examples/extension-demo/  可编译的示例 cdylib 扩展
examples/extension-notify/ 启动时发送 XDG 测试通知的测试插件
examples/extension-wayland-wm/ 终端网格内嵌套 Wayland 合成器/WM 插件（DCS 开关 + WAYLAND_DISPLAY 符号链接）
shaders/
  ui.wgsl          圆角矩形、描边、渐变、柔光/阴影 SDF
  glyph.wgsl       字形图集采样（灰度文字 + 彩色 Emoji）
  blit.wgsl        线性 HDR 场景 → sRGB 表面最终输出（支持预乘 alpha 透明）
```

### 内存模型

- `Cell` 固定 16 字节：`char` 4 + `fg` 4 + `bg` 4 + `meta`(属性/宽度) 4；颜色使用打包的 RGB / 调色板索引 / 默认色，调色板变化能立即反映到已有内容。
- 组合字符、显式下划线颜色、OSC 8 链接 ID 等罕见数据放在每行的稀疏 `RowExtras` 里，不拖累普通单元格。
- 滚动历史是 `Vec<Row>`，不封顶；清空历史（`CSI 3 J` 或菜单“清除回滚历史”）会 `shrink_to_fit()`。
- 字体文件用 `mmap` 共享给 FreeType 与 rustybuzz，多个字重/变体共享映射，服务端与窗口进程共享文件页缓存，避免整份字体复制到堆。
- 渲染侧内存：Vulkan 使用 `MemoryHints::MemoryUsage`（8 MiB 设备内存子分配块，替代默认 128 MiB 块）；只初始化选中的 wgpu 后端；字形图集默认 1024²、满时增长到 2048²；全窗口 blur/TAA 纹理仅在 3D 立方体概览或标签旋转时创建，标签页预览纹理仅在概览打开时存在；`Frame` 顶点缓冲跨帧复用。
- Linux + NVIDIA Vulkan（默认配置 954×1034 空闲窗口）实测：窗口 PSS 约 47–54 MiB（随系统其他进程共享驱动库略有波动；RSS 约 113–118 MiB），其中 `nvidiactl` 约 15 MiB、NVIDIA 驱动共享库约 15–20 MiB、heap 约 9 MiB（其中约 5–6 MiB 也是驱动宿主分配）、rsko 二进制约 7 MiB；`rsko --server` PSS 约 3.5 MiB。优化前同一场景窗口 PSS 约 219 MiB（128 MiB 来自 Vulkan 默认分配块，另约 34 MiB 来自提前初始化 GL/Mesa）。匿名内存约 15 MiB，2 万行输出约增加 20 MB。

### 渲染与字形缓存

- 每个可见行按「字体选择 + 前景色」划分 run，用 rustybuzz 形状化后把整段缩放到精确的单元格宽度；Cascadia Code 这类把连字拆成「主字形 + 空 LIG 占位字形」的字体也能正确铺满 N 格。
- **形状结果缓存**：按 `(字体, 单元格数, 文本)` 缓存 rustybuzz 结果（每项上限 1024 条，超出自动清空）。像 `fastfetch | lolcat` 这样每个字符颜色都不同的彩虹输出，每字符都会单独成 run；命中缓存后不再重复解析字体/跑 HarfBuzz，帧时间从数百毫秒降回几毫秒。
- 字形经 FreeType 光栅化后写入 `Rgba8UnormSrgb` 图集（初始 1024²，满时自动增长到 2048² 并清空缓存重绘）；每个字形四周保留 1px 透明边距防止线性采样渗色；2048² 也满时重置并在下一帧重建（不丢字）。
- 颜色 Emoji 位图（如 Noto Color Emoji 固定 136×128 点阵）在 CPU 端用预乘面积滤波缩到 2 格宽，再进图集，避免巨大 Emoji 或硬缩锯齿。

---

## 与参考项目的关系

`/mnt/XFS` 下的 `kitty`、`foot`、`neovide` 仅作为行为、配置命名、渲染思路和协议细节的参考；rsko 的代码是从零编写的 Rust 实现，没有复制它们的源代码，因此不存在 GPL 代码传染问题。项目整体以 **MPL-2.0** 发布（见 [`LICENSE`](LICENSE)）。

One Half Dark 调色板来自 Son A. Pham 的 [onehalf](https://github.com/sonph/onehalf)（MIT），具体色值取自 foot 的主题文件。原版把 ANSI 0（black）设成与背景完全相同的 `#282c34`，导致 fastfetch 的 16 色色块左上角“看不见”；rsko 保留 `#282c34` 背景，但把 ANSI 0 调成主题里的深色 `#1e222a`，这样 16 个色块都可见。如果想要原版完全一致的 `palette[0]`，在 `[colors]` 里显式设置 16 色数组即可。

### 透明与背景模糊（niri）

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

niri 会热重载配置，无需重启 rsko；`xray false` 表示模糊窗口后方的实际内容，`noise` / `saturation` 可按喜好调整。其它合成器请使用各自等价的窗口模糊规则。

## 已知限制

- 没有分屏和会话保存；图片仅支持 Sixel（不实现 Kitty graphics / iTerm2 协议）。跨窗口标签页拖拽依赖同一用户/同一机器的 Unix socket 与 `SCM_RIGHTS`，需要目标 rsko 窗口在松手/指针进入时可接收。
- 没有 BiDi / RTL 重排；阿拉伯语、希伯来语等从右到左文本不会按双向算法重排。
- 透明窗口依赖合成器支持；模糊需要合成器提供背景效果（niri 用上面的 `background-effect` 窗口规则即可）；rsko 自身目前不通过 `ext-background-effect-v1` 主动请求模糊，所以没有配置窗口规则的合成器上只会透明不会模糊。
- “清除回滚历史”后无法恢复；`Ctrl+Shift+A` 只选当前可见屏，不会把数万行历史全部复制进剪贴板。
- 光标拖尾在极慢的软件渲染或低帧率环境下会显得更“拖沓”（时间步长有 0.1 秒上限）。
- 光标在备用屏内不播放拖尾/滚动，因为备用屏没有回滚历史；滚轮会转换成方向键交给程序处理。
- `OSC 133` 提示符/命令块跳转、范围筛选和复制命令输出需要 shell 或程序自己发出 A/B/C/D 标记；rsko 不自动注入 shell 钩子。
- 极少数冷门 DEC/ANSI 扩展未实现：方框/圆圈（SGR 51/52）、字体选择（SGR 10–19）、比例间距（SGR 26）、双宽/双高行、DEC 矩形区域操作、选择性擦除、DRCS，以及独立的 modifyOtherKeys 2048 按键编码路径。
- 查找为逐行匹配，不支持跨行正则；默认不区分大小写（可切换 `Aa`），正则使用 Rust `regex` 语法；命令块范围筛选与跳转依赖 OSC 133 标记。
- 依赖 `wl-copy` / `wl-paste` 访问剪贴板；若系统只有 X11 工具则回退 `xclip`/`xsel`。
- 浏览器（wasm32/WebGPU）版为实验性整机移植：无原生扩展、Client/Server、跨窗口标签拖拽与配置热重载；字体使用浏览器 Canvas 2D（不是 FreeType，无连字 shaping 与字形 hinting 定制）；不带后端的演示 shell 只有少量内置命令，真实终端需经 `web/serve.py` 或兼容的 WebSocket PTY 桥；IME 组合输入与部分浏览器保留快捷键受限。

## 许可证

Mozilla Public License 2.0（MPL-2.0）。详见 [`LICENSE`](LICENSE)。
