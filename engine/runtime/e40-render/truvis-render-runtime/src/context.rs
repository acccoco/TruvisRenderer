use ash::vk;
use indexmap::IndexSet;

use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxDeviceInfoCtx, GfxImmediateCtx, GfxQueueCtx, GfxResourceCtx, GfxSurfaceCtx};
use truvis_gfx::swapchain::swapchain::GfxSwapchainImageInfo;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_foundation::render_view::RenderView;
use truvis_world::{GameWorld, NodeHandle};

use crate::assets::{AssetImports, AssetSystem};
use crate::base_scene::{BaseSceneServices, BaseSceneView};
use crate::bindings::per_frame_gpu_data::PerFrameGpuData;
use crate::bindings::shader_binding_system::{ShaderBindingSystem, ShaderBindingView};
use crate::present::swapchain_presenter::PresentView;
use crate::resources::cmd_allocator::CmdAllocator;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;
use crate::state::frame_state::FrameRenderState;
use crate::state::frame_timing::FrameTiming;

/// Renderer 为 runtime prepare 提供的中性逐帧视图输入。
#[derive(Clone, Copy)]
pub struct RenderFrameInput {
    pub render_view: RenderView,
    pub previous_view: RenderView,
    pub temporal_jitter_px: [f32; 2],
}

/// pass 录制阶段的只读共享渲染上下文。
#[derive(Clone, Copy)]
pub struct RenderPassRecordCtx<'a> {
    pub frame_timing: &'a FrameTiming,
    pub frame_state: &'a FrameRenderState,
    pub shader_bindings: ShaderBindingView<'a>,
    pub gfx_resource_registry: &'a GfxResourceRegistry,
    pub per_frame_gpu_data: &'a PerFrameGpuData,
}

/// Update 阶段上下文：允许修改权威 `GameWorld`，并提供已完成帧号供异步拾取零阻塞轮询。
pub struct RenderRuntimeUpdateCtx<'a> {
    pub(crate) device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub world: &'a mut GameWorld,
    pub assets: &'a mut AssetSystem,
    pub imports: &'a mut AssetImports,
    pub base_scene: BaseSceneView<'a>,
    pub completed_frame_id: u64,
    pub frame_state: &'a FrameRenderState,
    pub swapchain_extent: vk::Extent2D,
    pub frame_timing: &'a FrameTiming,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderRuntimeUpdateCtx<'_> {
    pub fn set_render_extent(&mut self, extent: vk::Extent2D) {
        *self.requested_render_extent = extent;
    }

    pub fn wait_idle(&self) {
        self.device_ctx.device().wait_idle();
    }
}

/// 底座 `prepare_base` 完成后的模式 `RenderWorld` 同步上下文。
///
/// `changed_nodes` 由底座单次提取后以只读切片广播给当前激活渲染模式，避免多消费者漏收变更。
pub struct RenderRuntimePrepareCtx<'a> {
    pub device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub immediate_ctx: GfxImmediateCtx<'a>,
    pub gfx_resource_registry: &'a mut GfxResourceRegistry,
    pub world: &'a GameWorld,
    pub assets: &'a AssetSystem,
    pub changed_nodes: &'a IndexSet<NodeHandle>,
    pub base_scene: BaseSceneView<'a>,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: &'a FrameRenderState,
    pub history_invalidated: bool,
}

/// Render 阶段只读共享借用上下文。
pub struct RenderRuntimeRenderCtx<'a> {
    pub device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub queue_ctx: GfxQueueCtx<'a>,
    pub device_info_ctx: GfxDeviceInfoCtx<'a>,
    pub record_ctx: RenderPassRecordCtx<'a>,
    pub render_scene: BaseSceneView<'a>,
    pub present: PresentView<'a>,
    pub timeline: &'a GfxSemaphore,
}

/// Init 阶段上下文。
pub struct RenderRuntimeInitCtx<'a> {
    pub device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub queue_ctx: GfxQueueCtx<'a>,
    pub device_info_ctx: GfxDeviceInfoCtx<'a>,
    pub immediate_ctx: GfxImmediateCtx<'a>,
    pub surface_ctx: GfxSurfaceCtx<'a>,
    pub world: &'a mut GameWorld,
    pub assets: &'a mut AssetSystem,
    pub imports: &'a mut AssetImports,
    pub gfx_resource_registry: &'a mut GfxResourceRegistry,
    pub shader_binding_system: &'a mut ShaderBindingSystem,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: &'a mut FrameRenderState,
    pub cmd_allocator: &'a mut CmdAllocator,
    pub swapchain_image_info: GfxSwapchainImageInfo,
    pub present: PresentView<'a>,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderRuntimeInitCtx<'_> {
    pub fn set_render_extent(&mut self, extent: vk::Extent2D) {
        *self.requested_render_extent = extent;
        self.frame_state.render_extent = extent;
    }
}

/// 窗口输出、内部渲染尺寸或 DPI 变化时的资源重建上下文（GPU 已 idle）。
pub struct RenderRuntimeResizeCtx<'a> {
    pub device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub immediate_ctx: GfxImmediateCtx<'a>,
    pub surface_ctx: GfxSurfaceCtx<'a>,
    pub gfx_resource_registry: &'a mut GfxResourceRegistry,
    pub shader_binding_system: &'a mut ShaderBindingSystem,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: &'a mut FrameRenderState,
    pub present: PresentView<'a>,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderRuntimeResizeCtx<'_> {
    pub fn set_render_extent(&mut self, extent: vk::Extent2D) {
        *self.requested_render_extent = extent;
        self.frame_state.render_extent = extent;
    }
}

/// Shutdown 阶段上下文。
pub struct RenderRuntimeShutdownCtx<'a> {
    pub device_ctx: GfxDeviceCtx<'a>,
    pub resource_ctx: GfxResourceCtx<'a>,
    pub queue_ctx: GfxQueueCtx<'a>,
    pub immediate_ctx: GfxImmediateCtx<'a>,
    pub surface_ctx: GfxSurfaceCtx<'a>,
    pub gfx_resource_registry: &'a mut GfxResourceRegistry,
    pub shader_binding_system: &'a mut ShaderBindingSystem,
    pub frame_timing: &'a FrameTiming,
    pub frame_state: &'a FrameRenderState,
    pub cmd_allocator: &'a mut CmdAllocator,
}

/// 帧间 GPU idle 安全点的模式重配上下文（用于单一激活模式热切换）。
///
/// 通过显式阶段方法保证：旧模式 shutdown -> 底座服务按新能力重配 -> 新模式 init。
pub struct RenderRuntimeReconfigureCtx<'a> {
    pub(crate) device_ctx: GfxDeviceCtx<'a>,
    pub(crate) resource_ctx: GfxResourceCtx<'a>,
    pub(crate) queue_ctx: GfxQueueCtx<'a>,
    pub(crate) device_info_ctx: GfxDeviceInfoCtx<'a>,
    pub(crate) immediate_ctx: GfxImmediateCtx<'a>,
    pub(crate) surface_ctx: GfxSurfaceCtx<'a>,
    pub(crate) world: &'a mut GameWorld,
    pub(crate) assets: &'a mut AssetSystem,
    pub(crate) imports: &'a mut AssetImports,
    pub(crate) base_scene: &'a mut BaseSceneServices,
    pub(crate) gfx_resource_registry: &'a mut GfxResourceRegistry,
    pub(crate) shader_binding_system: &'a mut ShaderBindingSystem,
    pub(crate) frame_timing: &'a FrameTiming,
    pub(crate) frame_state: &'a mut FrameRenderState,
    pub(crate) cmd_allocator: &'a mut CmdAllocator,
    pub(crate) present: PresentView<'a>,
    pub(crate) requested_render_extent: &'a mut vk::Extent2D,
}

impl RenderRuntimeReconfigureCtx<'_> {
    pub fn shutdown_ctx(&mut self) -> RenderRuntimeShutdownCtx<'_> {
        RenderRuntimeShutdownCtx {
            device_ctx: self.device_ctx,
            resource_ctx: self.resource_ctx,
            queue_ctx: self.queue_ctx,
            immediate_ctx: self.immediate_ctx,
            surface_ctx: self.surface_ctx,
            gfx_resource_registry: self.gfx_resource_registry,
            shader_binding_system: self.shader_binding_system,
            frame_timing: self.frame_timing,
            frame_state: self.frame_state,
            cmd_allocator: self.cmd_allocator,
        }
    }

    pub fn reconfigure_capabilities(&mut self, capabilities: BaseCapabilities) {
        self.base_scene.reconfigure(
            capabilities,
            self.assets,
            self.resource_ctx,
            self.device_ctx,
            self.immediate_ctx,
            self.gfx_resource_registry,
            self.frame_timing.frame_id(),
        );
    }

    pub fn reset_render_extent_to_output(&mut self) {
        let output = self.present.swapchain_image_info().image_extent;
        self.frame_state.output_extent = output;
        self.frame_state.render_extent = output;
        *self.requested_render_extent = output;
    }

    pub fn init_ctx(&mut self) -> RenderRuntimeInitCtx<'_> {
        RenderRuntimeInitCtx {
            device_ctx: self.device_ctx,
            resource_ctx: self.resource_ctx,
            queue_ctx: self.queue_ctx,
            device_info_ctx: self.device_info_ctx,
            immediate_ctx: self.immediate_ctx,
            surface_ctx: self.surface_ctx,
            world: self.world,
            assets: self.assets,
            imports: self.imports,
            gfx_resource_registry: self.gfx_resource_registry,
            shader_binding_system: self.shader_binding_system,
            frame_timing: self.frame_timing,
            frame_state: self.frame_state,
            cmd_allocator: self.cmd_allocator,
            swapchain_image_info: self.present.swapchain_image_info(),
            present: self.present,
            requested_render_extent: self.requested_render_extent,
        }
    }
}
