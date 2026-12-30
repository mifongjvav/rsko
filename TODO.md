# TODO

- [ ] **调稀疏波浪下划线（接近 Kitty）**：当前悬停链接/路径与 ANSI 波浪下划线偏密。
  - 位置：`src/app/render.rs::push_underline` 的 `UNDERLINE_CURLY` 分支调用 `UiInstance::wavy_underline`，当前周期为 `(t * 5.2).max(4.8)`、振幅 `(t * 0.9).max(0.9)`（`t = thickness`）。
  - 做法：增大波长（如调到约 10–12px @ 1x，或按 `t` 比例放大并适当降低振幅），在 `shaders/ui.wgsl` 模式 9 的正弦 SDF 中保持连续相位与抗锯齿即可，无需改渲染管线。
  - 验证：悬停 URL/路径、ANSI 波浪下划线（`\x1b[4:3m`）在 100% 缩放和 HiDPI 下都应稀疏自然、不断线。
- [ ] **第 3 项**：fish/zsh/bash 补全、man page、.desktop（尚未开始）。
