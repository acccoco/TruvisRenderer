use ash::vk;

use truvis_asset::{AssetImports, AssetRegistry};
use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::GfxImageRegistry;
use truvis_world::GameWorld;

use crate::assets::GpuAssetSystem;
use crate::base_scene::{BaseSceneServices, BaseSceneView};
use crate::bindings::global_descriptor_sets::GlobalDescriptorSets;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::present::swapchain_presenter::PresentView;
use crate::resources::cmd_allocator::CmdAllocator;
use crate::scene_contract::{BaseCapabilities, RenderView};
use crate::state::frame_state::FrameRenderState;
use crate::state::frame_timing::FrameTiming;

/// Renderer 为 runtime prepare 提供的中性逐帧视图输入。
#[derive(Clone, Copy)]
pub struct RenderFrameInput {
    pub render_view: RenderView,
    pub previous_view: RenderView,
    pub temporal_jitter_px: [f32; 2],
}

/// 统一的 GPU 资源创建、Resize 与销毁上下文。
pub struct GpuResourceCtx<'a> {
    pub gfx: &'a Gfx,
    pub images: &'a mut GfxImageRegistry,
    pub bindings: &'a mut ShaderBindingSystem,
    pub cmd_allocator: &'a mut CmdAllocator,
    pub present: PresentView<'a>,
    pub frame_timing: &'a FrameTiming,
    pub(crate) frame_state: &'a mut FrameRenderState,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl GpuResourceCtx<'_> {
    #[inline]
    pub fn frame_state(&self) -> FrameRenderState {
        *self.frame_state
    }

    #[inline]
    pub fn set_render_extent(&mut self, extent: vk::Extent2D) {
        *self.requested_render_extent = extent;
        self.frame_state.render_extent = extent;
    }
}

/// 初始化阶段上下文（包含 CPU 场景/资产表与 GPU 资源上下文）。
pub struct RenderInitCtx<'a> {
    pub gpu: GpuResourceCtx<'a>,
    pub world: &'a mut GameWorld,
    pub assets: &'a mut AssetRegistry,
    pub imports: &'a mut AssetImports,
    pub scale_factor: f64,
    pub window_size: [u32; 2],
}

/// 帧间 GPU idle 安全点的模式重配上下文（用于渲染模式热切换）。
pub struct RenderReconfigureCtx<'a> {
    pub(crate) gfx: &'a Gfx,
    pub(crate) assets: &'a AssetRegistry,
    pub(crate) gpu_assets: &'a mut GpuAssetSystem,
    pub(crate) base_scene: &'a mut BaseSceneServices,
    pub(crate) images: &'a mut GfxImageRegistry,
    pub(crate) bindings: &'a mut ShaderBindingSystem,
    pub(crate) cmd_allocator: &'a mut CmdAllocator,
    pub(crate) present: PresentView<'a>,
    pub(crate) frame_timing: &'a FrameTiming,
    pub(crate) frame_state: &'a mut FrameRenderState,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderReconfigureCtx<'_> {
    pub fn gpu(&mut self) -> GpuResourceCtx<'_> {
        GpuResourceCtx {
            gfx: self.gfx,
            images: self.images,
            bindings: self.bindings,
            cmd_allocator: self.cmd_allocator,
            present: self.present,
            frame_timing: self.frame_timing,
            frame_state: self.frame_state,
            requested_render_extent: self.requested_render_extent,
        }
    }

    pub fn reconfigure_capabilities(&mut self, capabilities: BaseCapabilities) {
        self.base_scene.reconfigure(capabilities, self.assets, self.gpu_assets, self.gfx);
    }

    pub fn reset_render_extent_to_output(&mut self) {
        let output = self.present.swapchain_image_info().image_extent;
        self.frame_state.output_extent = output;
        self.frame_state.render_extent = output;
        *self.requested_render_extent = output;
    }
}

/// Update 阶段上下文：允许修改权威 `GameWorld` 与纯 CPU `AssetRegistry` / `AssetImports`。
pub struct RenderUpdateCtx<'a> {
    pub gfx: &'a Gfx,
    pub world: &'a mut GameWorld,
    pub assets: &'a mut AssetRegistry,
    pub imports: &'a mut AssetImports,
    pub base_scene: BaseSceneView<'a>,
    pub completed_frame_id: u64,
    pub swapchain_extent: vk::Extent2D,
    pub frame_timing: &'a FrameTiming,
    pub(crate) frame_state: &'a FrameRenderState,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderUpdateCtx<'_> {
    #[inline]
    pub fn frame_state(&self) -> FrameRenderState {
        *self.frame_state
    }

    #[inline]
    pub fn set_render_extent(&mut self, extent: vk::Extent2D) {
        *self.requested_render_extent = extent;
    }

    #[inline]
    pub fn wait_idle(&self) {
        self.gfx.wait_idle();
    }
}

/// 底座 prepare 完成后的只读场景/资产准备上下文。
pub struct RenderPrepareCtx<'a> {
    pub gfx: &'a Gfx,
    pub world: &'a GameWorld,
    pub assets: &'a AssetRegistry,
    pub gpu_assets: &'a GpuAssetSystem,
    pub base_scene: BaseSceneView<'a>,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: FrameRenderState,
    pub history_invalidated: bool,
}

/// Render 阶段只读共享上下文（替代原 `RenderRuntimeRenderCtx` / `RenderPassRecordCtx` / `ShaderBindingView`）。
#[derive(Clone, Copy)]
pub struct RenderFrameCtx<'a> {
    pub gfx: &'a Gfx,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: FrameRenderState,
    pub global_descriptors: &'a GlobalDescriptorSets,
    pub images: &'a GfxImageRegistry,
    pub base_scene: BaseSceneView<'a>,
    pub present: PresentView<'a>,
    pub timeline: &'a GfxSemaphore,
}
