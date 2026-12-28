//! Truvis 产品 Renderer 与 App RenderThread Client 注入边界。

mod dlss;
mod effects;
mod interaction;
mod modes;
mod overlay;
mod picking;
mod post_process;
mod presentation;
mod renderer_client;
mod selection;
mod settings;
mod transform_gizmo;
mod truvis_renderer;
mod view_accum;

pub use overlay::TruvisOverlayOptions;
pub use renderer_client::RendererClient;
pub use selection::{SceneSelection, SelectionChange};
pub use settings::RenderModeId;
pub use truvis_renderer::TruvisRenderer;
