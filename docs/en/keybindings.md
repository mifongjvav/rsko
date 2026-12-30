# Keybindings

[中文](../keybindings.md) | English

Application shortcuts can be remapped under `[keybindings]` in `rsko.toml`: each action accepts a single key string or an array of strings, and `""`/`[]` disables it. Duplicate bindings, unknown modifiers, or invalid key names fail config validation, and shortcut hints in the context menu follow the configured bindings.

Two styles are supported:

- **Linux style** (`style = "linux"`, default): `Ctrl+C` always sends a terminal interrupt; copying uses the `copy` bindings (default `Ctrl+Shift+C` / `Ctrl+Shift+Insert`).
- **Windows style** (`style = "windows"`): `Ctrl+C` copies the selection and consumes the key when text is selected; with no selection it passes through to the terminal as an interrupt.

`new_tab` / `close_tab` are unbound by default and can be configured, for example as `"Ctrl+Shift+T"` / `"Ctrl+Shift+W"`.

| Default shortcut                                                                             | Action                                                                              |
| -------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- |
| `Ctrl+Shift+F` (configurable)                                                                | Open/close the find bar                                                             |
| `Ctrl+wheel`                                                                                 | Increase/decrease font size (6–72pt)                                                |
| `Enter` / `Shift+Enter` (in find bar)                                                        | Next/previous match                                                                 |
| `Ctrl+Shift+O` (configurable)                                                                | Open/close overview (stacked cards by default; `S` switches to cube)                |
| `Ctrl+Shift+←` / `Ctrl+Shift+→`                                                              | Rotate directly to the previous/next tab                                            |
| `Ctrl+Shift+C` / `Ctrl+Shift+Insert` (Windows style also supports `Ctrl+C` with a selection) | Copy selection                                                                      |
| `Ctrl+Shift+V` (configurable)                                                                | Paste (honors bracketed paste mode)                                                 |
| `Ctrl+Shift+A` (configurable)                                                                | Select the current screen                                                           |
| Middle mouse button                                                                          | Paste primary selection                                                             |
| Right mouse button / `Shift+F10` / `ContextMenu` (configurable)                              | Open context menu                                                                   |
| `Ctrl+Click` on a link/path                                                                  | Open the link or path                                                               |
| `Ctrl+Shift+U` (`open_link`, configurable)                                                   | Open URL or local path under the mouse or terminal cursor                           |
| `Ctrl+Shift+P` (`copy_path`, configurable)                                                   | Copy the path/link under the mouse/cursor (or the word under the cursor if no link) |
| `Ctrl+Shift+X` (`copy_output`, configurable)                                                 | Copy the current/previous OSC 133 command output                                    |
| `Shift+PageUp` / `Shift+PageDown` (configurable)                                             | Page up/down through scrollback                                                     |
| `Ctrl+Shift+Home` / `Ctrl+Shift+End` (configurable)                                          | Jump to scrollback top / return to live bottom                                      |
| `Ctrl+Shift+↑` / `Ctrl+Shift+↓` (configurable)                                               | Jump to the previous/next OSC 133 prompt mark                                       |
| `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown` (configurable)                                   | Jump to the previous/next OSC 133 command block (prefers output start C)            |
