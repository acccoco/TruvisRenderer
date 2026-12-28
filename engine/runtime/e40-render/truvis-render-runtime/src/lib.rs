//! RenderLoop 驱动的运行时集成层。RenderRuntime 持有纯 CPU `AssetRegistry`/`AssetImports`、
//! `GameWorld`、GPU 资产镜像 `GpuAssetSystem` 与设备资源，并按激活渲染模式的 `BaseCapabilities`
//! 声明按需启停底座场景服务。

pub mod assets;
pub mod base_scene;
pub mod bindings;
mod context;
pub mod present;
pub mod resources;
mod runtime;
mod runtime_defaults;
mod scene_contract;
pub mod state;

pub use context::{
    GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderInitCtx, RenderPrepareCtx, RenderReconfigureCtx,
    RenderUpdateCtx,
};
pub use runtime::RenderRuntime;
pub use scene_contract::{BaseCapabilities, RenderSceneAccumSignature, RenderView, RenderViewAccumSignature};
pub use truvis_render_graph::{FrameLabel, GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};
