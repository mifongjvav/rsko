# TODO

## 2026-12-29 修复嵌套 Wayland WM 窗口被宿主终端块字符覆盖（图层顺序）

**现象**：启用 `extension-wayland-wm` 后，在宿主终端运行 `chafa -f symbols <图片>`（尤其是真彩色 symbols 模式），宿主终端里的方块/制表/象限符号会画在 foot 等浮动窗口内容之上，看起来像窗口内容被宿主图案覆盖；普通字体字符不会出现此问题。

**已确认根因**：这些字符的渲染路径与普通字体 glyph 不同。

- `src/app/render.rs` 的 `emit_block_element`（U+2580–U+259F 方块/象限/阴影元素）和 `emit_box_drawing`（U+2500–U+257F 制表符）把程序化四边形推入 `frame.ui_fg`；终端下划线、光标光晕等也走 `frame.ui_fg`。
- `src/renderer.rs` scene pass 的绘制顺序目前是：
  `ui_bg -> images_under -> glyphs_shadow -> glyphs -> images -> shaders -> cursor -> overlay_images（扩展窗口）-> ui_fg -> glyphs_ui`
- 因此普通终端文字在 `overlay_images` 之前（会被浮动窗口正确遮住），但程序化块/制表字符在 `ui_fg` 中，位于 `overlay_images` 之后，直接盖在窗口图像上。
- `ui_fg` 同时混有搜索栏、右键菜单、滚动条、OSD 等真正的 rsko UI 覆盖层，不能简单把整个 `ui_fg` 移到 `overlay_images` 之前。

**修复计划**：

1. 给 `Frame` 增加终端专属前景区（例如 `term_fg: Vec<UiInstance>`），在 `Renderer` 中增加对应的 `buf_term_fg`（DynamicBuffer、上传与绘制）。
2. scene pass 绘制顺序调整为：
   `... -> cursor -> term_fg -> overlay_images（扩展窗口）-> ui_fg -> glyphs_ui`
   这样终端自身渲染的相对顺序基本不变（无扩展窗口时外观不回退），同时所有宿主终端的程序化字符都被扩展窗口正确遮住。
3. `src/app/render.rs` 将终端阶段产生的 `frame.ui_fg.push(...)`（`emit_block_element` / `emit_box_drawing` 输出、下划线、光标光晕等）改推到 `frame.term_fg`；仅保留搜索栏、菜单、滚动条、OSD、按钮等真正的 UI overlay 在 `frame.ui_fg` / `frame.glyphs_ui`。
4. 复查 `glyphs_shadow` / `cursor` / `ui_bg` / `glyphs_ui` 是否还有宿主终端元素混入扩展窗口之上。
5. 回归验证：
   - `cargo test --locked`（根包 110 + `rsko-cli` 5）与 `cargo test --locked -p extension-wayland-wm`（10 项）。
   - 启用 wayland-wm 后在宿主终端运行 `COLORTERM=truecolor TERM=xterm-256color chafa -f symbols <图片>`，确认 foot 窗口内不再被宿主方块/制表字符覆盖，窗口可正常交互、拖动、缩放。
   - 无扩展窗口时运行 chafa / `rsko-cli ansi-test`，确认终端字符、下划线、光标光晕与 UI 覆盖层显示无回退；搜索栏/右键菜单仍显示在浮动窗口之上。
