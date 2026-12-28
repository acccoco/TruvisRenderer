# renderer

`renderer/` 放置构建在通用 Engine 之上的共用工具箱、产品渲染器、sample Renderer 和 shader。
该层可以依赖 `engine/`，但不能依赖 Tauri、WebView 或 `app/`。

## 目录组成

- [`renderer-kit`](renderer-kit/README.md)：跨 Renderer 工具箱（`Camera` / `CameraController`、`InputState`、统一 `PickQuery` / `PickResult`、`DebugImageSelection`、通用 `ComputePass`、`ImGuiRenderer` 及图像 target 工具）。
- [`truvis-renderer`](truvis-renderer/README.md)：产品宿主 Renderer，内聚静态 `ActiveRenderMode` 枚举（`RealtimeRt` / `Raster` / `OfflinePt`）、`Dlss`、`SharedPostProcess`（含唯一 SDR target）、`PickReadbackRing` / `RayQueryPicker`、`SelectionOutline`、`ViewportOverlay` 与 `TruvisRendererSettings`。
- `renderer/samples/*`：Triangle 与 ShaderToy sample Renderer。
- [`shader/`](shader/README.md)：Renderer shader package、ABI 与 `truvis-renderer-shader-binding`。

## 共同约束

- 具体 Renderer 决定 ImGui 的输入消费：UI 捕获按下/滚轮意图时，坐标和按键释放仍须更新 `InputState`；失焦/resize 取消交互。
- Triangle/ShaderToy 与 `TruvisRenderer` 均采用单个顶层 `gpu: Option<...>`，内部 GPU 子对象构造即就绪（`new -> Self` / `destroy(self)`）。
- Truvis Tauri App 与 Cornell standalone App 共用完整的 `TruvisRenderer`，场景与 `--mode` / `--scene` 启动参数来自 App 层共享模块 `truvis-scenes`。
- Native CXX project 与 Rust FFI binding 统一位于 [`../cxx/`](../cxx/README.md)。
