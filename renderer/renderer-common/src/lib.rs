//! 多渲染模式公用契约与共享管线基础设施。
//!
//! 收敛 `RenderMode` 插件 trait、统一异步拾取回读环 / `RayQueryPicker`、
//! 唯一公用后处理（含公用 SDR target）、`ResolvePass`、解耦后的 `SelectionOutlineSubsystem`
//! 以及 `ViewportOverlayPass`，供各独立渲染模式 crate 与宿主 `TruvisRenderer` 复用。

pub mod compute_pass;
pub mod effects;
pub mod mode;
pub mod picking;
pub mod post_process;
pub mod pt_common;
pub mod rt_pipeline;

pub use mode::{
    ExposureAdaptation, ModeDebugSource, ModeHdrOutput, PostProcessPolicy, RenderMode, RenderModeDescriptor,
    RenderModeFactory, RenderModeId,
};
pub use post_process::{
    ColorGradingSettings, ExposureMode, ExposureSettings, MeteringMode, SdrFrameCommit, SdrPostProcessSettings,
    SharedPostProcessSubsystem, ToneMappingMode,
};
pub use pt_common::{PathTracingCommonSettings, PathTracingDebugChannel, SkySamplingMode};
