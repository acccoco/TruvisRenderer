# renderer-mode-pathtracer

独立的离线渐进路径追踪渲染模式 crate（`RenderModeId("offline-pt")`，别名 `offline-pt` / `offline` / `pathtracer` / `pt` / `groundtruth` / `gt`）。

## 底座能力声明

申请 `BaseCapabilities { gpu_scene: true, tlas: true, instance_motion_history: false, sky_importance_distribution: true }`（无需逐帧实例运动历史）。

## 内部结构

- `render_world.rs`：`OfflinePtRenderWorld` 跟踪 TLAS 就绪状态。
- `targets.rs`：`OfflineTargets` 仅持有 `single_frame_image`（per-FIF）与持久 `accum_image`（单实例，不持有 SDR `render_target`）；每帧结束显式将 `accum_image` 导出为 `STORAGE_READ_WRITE_COMPUTE`。
- `passes/`：`OfflineRtPass`（使用 `GfxRtPipeline`）与 `AccumPass`（running average 累积）。
- `accum_state.rs` / `settings.rs`：`OfflineAccumState`（Halton 亚像素抖动、签名失效与提交确认）与 `OfflineRenderSettings`。
- 复用公用 `RayQueryPicker`，向 `SharedPostProcessSubsystem` 导出 `accum_image` 并使用 `ExposureAdaptation::InstantSnap`。
