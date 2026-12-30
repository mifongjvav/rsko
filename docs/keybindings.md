# 快捷键

[中文](keybindings.md) | [English](en/keybindings.md)

应用级快捷键可在 `rsko.toml` 的 `[keybindings]` 中重映射：每个动作可写单个按键字符串或字符串数组，`""`/`[]` 禁用；重复绑定、未知修饰键或键名会在配置校验时报错，右键菜单里的快捷键提示也会同步更新。

支持两种风格：

- **Linux 风格**（`style = "linux"`，默认）：`Ctrl+C` 始终作为终端中断，复制使用 `copy` 绑定（默认 `Ctrl+Shift+C` / `Ctrl+Shift+Insert`）。
- **Windows 风格**（`style = "windows"`）：选中文本时 `Ctrl+C` 复制选区并消费按键；没有选区时不拦截，正常发送给终端作为中断。

`new_tab` / `close_tab` 默认不绑定，可按需设置为例如 `"Ctrl+Shift+T"` / `"Ctrl+Shift+W"`。

| 默认快捷键                                                                    | 功能                                                  |
| ----------------------------------------------------------------------------- | ----------------------------------------------------- |
| `Ctrl+Shift+F`（可改）                                                        | 打开/关闭查找栏                                       |
| `Ctrl+滚轮`                                                                   | 放大/缩小字体（6–72pt）                               |
| `Enter` / `Shift+Enter`（查找栏内）                                           | 下一个/上一个匹配                                     |
| `Ctrl+Shift+O`（可改）                                                        | 打开/关闭概览（默认堆叠卡片，可按 `S` 切换立方体）    |
| `Ctrl+Shift+←` / `Ctrl+Shift+→`                                               | 直接旋转切换到上一个/下一个标签页                     |
| `Ctrl+Shift+C` / `Ctrl+Shift+Insert`（Windows 风格额外支持有选区时 `Ctrl+C`） | 复制选区                                              |
| `Ctrl+Shift+V`（可改）                                                        | 粘贴（遵循括号粘贴模式）                              |
| `Ctrl+Shift+A`（可改）                                                        | 全选当前屏幕                                          |
| 鼠标中键                                                                      | 粘贴 primary 选区                                     |
| 鼠标右键 / `Shift+F10` / `ContextMenu`（可改）                                | 打开上下文菜单                                        |
| `Ctrl+单击` 链接/路径                                                         | 打开链接或路径                                        |
| `Ctrl+Shift+U`（可改 `open_link`）                                            | 打开鼠标处/终端光标处的 URL 或本地路径                |
| `Ctrl+Shift+P`（可改 `copy_path`）                                            | 复制鼠标/光标下的路径或链接（无链接时复制光标下的词） |
| `Ctrl+Shift+X`（可改 `copy_output`）                                          | 复制当前/上一条 OSC 133 命令输出                      |
| `Shift+PageUp` / `Shift+PageDown`（可改）                                     | 向上/向下翻页历史                                     |
| `Ctrl+Shift+Home` / `Ctrl+Shift+End`（可改）                                  | 跳到历史最顶端/回到实时底部                           |
| `Ctrl+Shift+↑` / `Ctrl+Shift+↓`（可改）                                       | 跳到上一个/下一个 OSC 133 提示符标记                  |
| `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown`（可改）                           | 跳到上一个/下一个 OSC 133 命令块（优先输出起点 C）    |
