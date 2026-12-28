# renderer-kit

`renderer-kit` 是 Renderer 域的共用工具箱，提供相机与输入状态、调试选择、通用 `ComputePass`、`ImGuiRenderer` 以及 GPU image target 分配/释放工具。

## 主要职责

- `Camera` / `CameraController` / `InputState`：Renderer-owned 相机与合并后的输入状态，生成 runtime prepare 所需的 `RenderView` 快照（手势状态收敛为 `CameraGesture` 枚举）。
- `picking`：`WorldSubmeshSelection`、`PickRay`、`PickQueryId`、`PickQuery`、`PickHit`、`PickResult` 与 `CompletedPick`（跨渲染模式统一异步拾取契约）。
- `targets`：共用的图像分配、按 FIF 访问以及显式释放（按格式自动推导 `COLOR` / `DEPTH` / `STENCIL` aspect）。
- `compute_pass`：带单个 pass-local push descriptor set 的通用 `ComputePass<P, B>`。
- `imgui`：`ImGuiRenderer`（构造即就绪，无内部 `Option`，复用 `tex_slots: Vec<...>`）以及通用诊断/调试图选择控件。
- `DebugImageOption` / `DebugImageSelection`：稳定候选 ID、标签、显示开关与当前选择。

## 依赖边界

- 不依赖 `truvis-renderer-shader-binding`、`truvis-renderer` 或任何具体渲染模式实现。
- 不拥有具体 Renderer state、render controls 或业务 GPU pass。
- 跨 crate 所有权和帧阶段见 [`docs/design/runtime-phase-contract.md`](../../docs/design/runtime-phase-contract.md)。
