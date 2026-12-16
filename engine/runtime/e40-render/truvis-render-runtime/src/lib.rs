//! RenderLoop 驱动的运行时集成层。RenderRuntime 持有共享资产、World 和设备资源。
//! 具体 Renderer 通过当前阶段的上下文访问能力，渲染流程和 Pass 顺序由上层决定。

/// 共享资产登记、异步导入与按绑定发布的 GPU 表示。
pub mod assets;
/// Shader 可见的 descriptor、bindless、sampler 与每帧绑定。
pub mod bindings;
mod context;
pub mod present;
pub mod ray_cast;
mod render_world;
pub mod resources;
mod runtime;
mod runtime_defaults;
pub mod selection;
pub mod state;

pub use context::{
    RenderFrameInput, RenderPassRecordCtx, RenderRuntimeInitCtx, RenderRuntimeRayCastCtx, RenderRuntimeRenderCtx,
    RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};
pub use runtime::RenderRuntime;
