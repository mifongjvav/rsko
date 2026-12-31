# 终端内 GLSL shader

[中文](custom-shaders.md) | [English](en/custom-shaders.md)

通过自定义 DCS `ESC P + s <header>\n<GLSL 源码> ESC \` 可以在终端网格中嵌入并实时渲染 GLSL fragment shader。

首次渲染新 shader 时，原生平台会在后台线程完成 GLSL 编译（`glslangValidator`/naga），不会阻塞终端输入与绘制；浏览器版由于没有后台线程会同步编译。相同源码会命中编译缓存。shader 源码支持 UTF-8 注释与 CRLF 换行（DCS 负载按原始字节收集）。

## 协议

header 使用空白分隔的 `key=value`：

- `cmd=set|delete|clear`
- `id=<u32>`：`0`/省略自动分配；重复 id 会替换旧 shader
- `cols=<单元格列数>`、`rows=<单元格行数>`
- `mode=auto|full|shadertoy`：默认 `auto`，定义 `mainImage` 且无 `main` 时按 Shadertoy 包装，否则按完整 GLSL 处理

## 支持范围

- **完整 GLSL 450 fragment shader**：自有 `#version`/`void main()`、多个函数/结构体/数组/矩阵/循环/`switch`/位运算/导数/`discard`、自定义输出变量（支持 `gl_FragColor` 回退与 `gl_FragDepth` 安全忽略）；`in` varying 会自动合成一个全屏四边形顶点阶段（`vec2` 为矩形内 uv、标量取 u、int/uint 为 0），无需另写 vertex shader；兼容旧式 `varying`、`texture2D()` 等写法。
- **内置与自动绑定**：`iResolution`（vec3）、`iTime`（float，秒）、`iFrame`（int）、`rskoFragCoord` 始终可用；默认 uniform 中名为 `u_time`/`time`、`u_frame`/`frame`、`u_resolution`/`resolution`/`u_viewport`、`u_rect`/`rect` 的成员每帧自动填值；其余默认 uniform、自定义 uniform 块、SSBO/storage buffer、`sampler2D`/`samplerCube`/shadow/integer sampler、`image2D` storage image 会自动分配绑定并惰性创建默认资源（采样纹理为纯白占位、SSBO 清零，写操作不会影响终端）；组合 sampler 自动拆成 texture + sampler。
- **编译链路**：优先调用系统 `glslangValidator`（`-V -R --amb --aml`，例如安装 Arch 的 `glslang`）编译为 SPIR-V，再经 `naga`（`spv-in` + `wgsl-out`）转成 WGSL 并校验。没有 glslang 时回退到 naga 自带 `glsl-in`；wasm 浏览器版始终走该路径，编译前自动为普通 `uniform`/采样器补 `layout(binding=...)`、为 `in`/`out` 补 `layout(location=...)`，并把独立 uniform 映射为自动填充资源。仓库中的 `examples/plasma.glsl`、`examples/full.glsl`、`examples/cube_triangle.glsl`、`examples/rgb_triangle.glsl` 均可在浏览器版运行。
- **输出与动画**：fragment 输出按 sRGB 解释、经离屏目标合成并预乘 alpha 混合（`discard`/半透明可透出终端背景）；时间从 shader 放置时刻起算，存在可见 shader 时持续重绘。
- **布局与生命周期**：区域按绝对行/列锚定，随文本滚动、回滚、输出平滑滚动移动，裁剪在终端网格内；显示后光标自动换到矩形下方行首；`CSI 2J`、备用屏切换、清除回滚会清理；最多 32 个 shader。语法错误只记日志，不影响终端。

## 用法

推荐用 `rsko-cli` 发送：

```bash
./target/release/rsko-cli shader examples/plasma.glsl --id 1 --cols 50 --rows 20
./target/release/rsko-cli shader examples/full.glsl --id 2 --mode full --cols 50 --rows 20
./target/release/rsko-cli shader examples/cube_triangle.glsl --id 3 --mode full --cols 60 --rows 22
./target/release/rsko-cli shader examples/rgb_triangle.glsl --id 4 --cols 50 --rows 20
./target/release/rsko-cli shader --delete 1
./target/release/rsko-cli shader --clear
```

旧的 Python 脚本 `tools/rsko-shader.py` 与兼容 Windows PowerShell 5.1 的 `tools/rsko-shader.ps1` 仍保留可用：

```powershell
.\tools\rsko-shader.ps1 examples\plasma.glsl -Id 1 -Cols 50 -Rows 20
.\tools\rsko-shader.ps1 -Clear
```

若系统执行策略阻止运行脚本，可用 `powershell -ExecutionPolicy Bypass -File .\tools\rsko-shader.ps1 ...`。

Windows 下完整 GLSL 450 编译依赖 `glslangValidator.exe`：可安装 Vulkan SDK（或 `glslang`）、将 `glslangValidator.exe` 放到 `rsko.exe` 同目录，或用 `RSKO_GLSLANG` 指定；缺失时回退 naga 前端。

## 限制

- 没有真实外部纹理、`iChannel*` 或 `iMouse`。
- 不支持任意自定义 vertex shader（仅 fragment，`in` varying 使用合成顶点阶段）、纹理/sampler 数组、把 `sampler2D` 作为函数参数传递（组合 sampler 会被改写为 texture + sampler，构造器须直接用于采样调用）。
- 受 naga 限制，`textureQueryLod`、`interpolateAt*`、`samplerBuffer`、`switch` 贯穿 fall-through、`imulExtended`/`umulExtended` 等少数特性暂不支持；naga GLSL 路径下阴影采样器等高级特性也可能受限。
