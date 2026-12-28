# renderer-mode-rt

独立的实时光追渲染模式 crate（`RenderModeId("realtime-rt")`，别名 `realtime-rt` / `realtime` / `rt` / `real`）。

## 底座能力声明

申请全部四项能力：`gpu_scene: true`、`tlas: true`、`instance_motion_history: true`、`sky_importance_distribution: true`。

## 内部结构

- `render_world.rs`：`RtRenderWorld` 跟踪 TLAS 就绪状态。
- `targets/`：`RtWorkingTargets`（仅保留低分辨率 `single_frame_rt`，不再持有 `MainViewTargets`）、`DlssSrInputTargets`、`DlssRrInputTargets` 与持久世界空间 `SharcTargets`（5 张存储 buffer）。
- `gbuffer.rs`：RT 首次命中 GBuffer（A/B/C）。
- `pass/`：`RealtimeRtPass`（使用 `renderer-common::rt_pipeline::GfxRtPipeline` 与 SHARC Update → Snapshot → Resolve → Query 维护阶段）。
- `history.rs` / `settings.rs`：`RealtimeFrameCommit`（SHARC 签名与重置判定）、`RealtimeRenderSettings`、`RtSharcMode`。
- 独占持有 `renderer-dlss::Dlss`（通过 `RefCell` 支持在 `before_main_graph_execute(&self)` 精确登记待释放 feature）、`PathTracingCommonSettings` 与公用 `RayQueryPicker`。
- 向 `SharedPostProcessSubsystem` 导出 DLSS 输出或 `single_frame_image`，使用 `ExposureAdaptation::TemporalSmooth`。
