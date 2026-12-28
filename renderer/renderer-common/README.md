# renderer-common

`renderer-common` 收敛多渲染模式之间的唯一公用契约与共享管线基础设施，避免任何渲染模式之间相互依赖，也不让宿主 `TruvisRenderer` 持有具体算法资源。

## 主要模块

- `mode.rs`：`RenderModeId`、`RenderModeDescriptor`、`ExposureAdaptation`、`PostProcessPolicy`、`ModeHdrOutput`、`ModeDebugSource`、`RenderMode` 与 `RenderModeFactory`。
- `compute_pass.rs` / `rt_pipeline.rs`：复用的 Compute pass 与 `GfxRtPipeline` 显式销毁封装。
- `pt_common.rs`：`PathTracingCommonSettings`、`SkySamplingMode` 与 `PathTracingDebugChannel`（仅被实时光追与离线路径追踪复用）。
- `picking/`：
  - `PickReadbackRing`：按 FIF 轮转的零阻塞异步拾取缓冲环（含 dispatch 前 `HOST_WRITE -> COMPUTE_SHADER + SHADER_READ` 显式 barrier 与 dispatch 后 readback 拷贝屏障）。
  - `RayQueryPicker`：基于 Inline `RayQuery` 的公用异步拾取器（供 `renderer-mode-rt` 与 `renderer-mode-pathtracer` 复用）。
- `post_process/`：
  - `SharedPostProcessSubsystem`：全模式唯一公用后处理与唯一 per-FIF SDR 输出目标（`shared-sdr-target`），内置直方图自动曝光（支持 `TemporalSmooth` / `InstantSnap`）、Color Grading、AgX LUT（`resources/agx-default.rgba16f`）、ACES/PBR Neutral Tone Mapping 与抖动。
  - `ResolvePass`、`ImageClearPass`、`SdrPass`、`AutoExposurePass` 及 `SdrPostProcessSettings`（含自身 UI 绘制）。
- `effects/`：
  - `SelectionOutlineSubsystem`：彻底解耦于 `GpuScene` 的选中描边子系统，直接读取权威 `GameWorld` 世界矩阵与 `AssetSystem::mesh_geometries` 绘制选中 submesh 或整节点，所有渲染模式均可复用。
  - `ViewportOverlayPass`：灯光、Transform Gizmo 与坐标轴辅助图形的无深度 alpha 叠加 pass。

## 依赖方向

`renderer-mode-*` -> `renderer-common` -> `renderer-kit` -> `engine/*`。本 crate 不依赖 `renderer-dlss`、`truvis-renderer` 或任何具体渲染模式。
