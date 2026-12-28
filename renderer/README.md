# renderer

`renderer/` 放置构建在通用 Engine 之上的多渲染模式实现、公共管线基础设施、宿主 Renderer、sample Renderer 和 shader。
该层可以依赖 `engine/`，但不能依赖 Tauri、WebView 或 `app/`。

## 目录组成

- [`renderer-kit`](renderer-kit/README.md)：跨模式基础契约（`SubsystemLifecycle`、`Camera` / `CameraController`、`InputManager`、统一 `PickQuery` / `PickResult`、`DebugImageSelection` 与支持深度 aspect 的图像分配工具）。
- [`renderer-common`](renderer-common/README.md)：`RenderMode` / `RenderModeFactory` 插件契约、公用异步拾取回读环（`PickReadbackRing`）与 `RayQueryPicker`、唯一公用后处理与唯一 SDR target（`SharedPostProcessSubsystem`）、`ResolvePass`、解耦于 `GpuScene` 的 `SelectionOutlineSubsystem` 及 `ViewportOverlayPass`。
- `modes/`：三个彼此独立的渲染模式 crate（运行时同一时刻仅激活一个实例，各自内聚自有 `RenderWorld`、内部 buffer 与拾取实现）：
  - [`renderer-mode-raster`](modes/renderer-mode-raster/README.md)：延迟 PBR 光栅化（GBuffer MRT + 2048x2048 PCF 阴影 + ID Buffer 异步拾取；仅申请 `gpu_scene`）。
  - [`renderer-mode-rt`](modes/renderer-mode-rt/README.md)：实时光追（SHARC 世界空间缓存 + DLSS SR/RR + `RayQueryPicker`；申请全部四项底座能力）。
  - [`renderer-mode-pathtracer`](modes/renderer-mode-pathtracer/README.md)：离线渐进路径追踪（单帧/累积目标 + `RayQueryPicker`；关闭 `instance_motion_history`）。
- [`renderer-imgui`](renderer-imgui/README.md)：ImGui 集成与通用诊断/选择器控件。
- [`renderer-dlss`](renderer-dlss/README.md)：DLSS SR/RR 配置、资源与 Evaluate 封装（仅被 `renderer-mode-rt` 拥有）。
- [`truvis-renderer`](truvis-renderer/README.md)：产品宿主 Renderer，仅组合 `ModeSlot`、`ViewportInteraction`、`SharedPresentation`、`TruvisOverlayUi` 与 `RendererClient`。
- `renderer/samples/*`：Triangle 与 ShaderToy sample Renderer。
- [`shader/`](shader/README.md)：Renderer shader package、ABI 与 `truvis-renderer-shader-binding`。

## 共同约束

- 具体 Renderer 决定 ImGui 的输入消费：UI 捕获按下/滚轮意图时，坐标和按键释放仍须更新 `InputManager`；失焦/resize 取消交互。
- Triangle/ShaderToy 的 graphics pass 与共用 ImGui pipeline 在 resize 安全点核对 present format，仅格式变化才重建。
- Truvis Tauri App 与 Cornell standalone App 共用完整的 `TruvisRenderer`，场景与 `--mode` / `--scene` 启动参数来自 App 层共享模块 `truvis-scenes`。
- Native CXX project 与 Rust FFI binding 统一位于 [`../cxx/`](../cxx/README.md)。
