//! RenderLoop 驱动的运行时集成层。RenderRuntime 持有共享资产、GameWorld 和设备资源，
//! 并按激活渲染模式的 `BaseCapabilities` 声明按需启停底座场景服务。

pub mod assets;
pub mod base_scene;
pub mod bindings;
mod context;
pub mod present;
pub mod resources;
mod runtime;
mod runtime_defaults;
pub mod state;

pub use context::{
    RenderFrameInput, RenderPassRecordCtx, RenderRuntimeInitCtx, RenderRuntimePrepareCtx, RenderRuntimeReconfigureCtx,
    RenderRuntimeRenderCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};
pub use runtime::RenderRuntime;
pub use truvis_render_foundation::capabilities::BaseCapabilities;
