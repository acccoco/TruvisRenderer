use std::{ffi::CStr, num::NonZeroU32, time::Duration};

use ash::vk;
use indexmap::IndexSet;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::commands::submit_info::GfxSubmitInfo;
use truvis_gfx::gfx::{Gfx, GfxDeviceInfoCtx};
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_path::TruvisPath;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_shader_binding::gpu;
use truvis_world::{GameWorld, NodeHandle};

use crate::assets::{AssetImports, AssetSystem};
use crate::base_scene::BaseSceneServices;
use crate::bindings::global_descriptor_sets::PerFrameDescriptorBinding;
use crate::bindings::per_frame_gpu_data::PerFrameGpuData;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::context::{
    RenderFrameInput, RenderPassRecordCtx, RenderRuntimeInitCtx, RenderRuntimePrepareCtx, RenderRuntimeReconfigureCtx,
    RenderRuntimeRenderCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};
use crate::present::swapchain_presenter::SwapchainPresenter;
use crate::resources::cmd_allocator::CmdAllocator;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;
use crate::resources::transfer_upload_queue::TransferUploadQueue;
use crate::runtime_defaults::DefaultRenderRuntimeSettings;
use crate::state::frame_state::FrameRenderState;
use crate::state::frame_timing::FrameTiming;

/// 共享资产与后台导入/传输队列聚合。
struct RuntimeAssetHub {
    assets: AssetSystem,
    imports: AssetImports,
    transfer_queue: TransferUploadQueue,
}

/// 设备级资源注册表、全局绑定与每帧 UBO 聚合。
struct RuntimeGpuHub {
    resource_registry: GfxResourceRegistry,
    shader_bindings: ShaderBindingSystem,
    per_frame_gpu_data: PerFrameGpuData,
}

/// FIF 同步时间轴、帧命令分配器与 prepare 命令缓冲聚合。
struct RuntimeFrameSync {
    frame_timing: FrameTiming,
    fif_timeline: GfxSemaphore,
    cmd_allocator: CmdAllocator,
    prepare_cmds: Vec<GfxCommandBuffer>,
}

/// 窗口输出、内部渲染尺寸请求与 swapchain presenter 聚合。
struct RuntimeViewport {
    frame_state: FrameRenderState,
    requested_render_extent: vk::Extent2D,
    swapchain_presenter: Option<SwapchainPresenter>,
    history_invalidated: bool,
}

/// 引擎底座运行时核心。
///
/// 按职责拆分为资产、GPU 绑定、帧同步、视口与按需底座场景服务五个内聚子结构，
/// 避免平铺大量无关字段。上层只能通过阶段化窄 Ctx 访问对应能力。
pub struct RenderRuntime {
    gfx: Gfx,
    game_world: GameWorld,
    asset_hub: RuntimeAssetHub,
    gpu_hub: RuntimeGpuHub,
    frame_sync: RuntimeFrameSync,
    base_scene: BaseSceneServices,
    viewport: RuntimeViewport,
}

impl RenderRuntime {
    pub fn new(extra_instance_ext: Vec<&'static CStr>) -> Self {
        let _span = tracy_client::span!("RenderRuntime::new");
        let gfx = {
            let _span = tracy_client::span!("RenderRuntime::new/Gfx");
            Gfx::new("Truvis".to_string(), extra_instance_ext)
        };
        let frame_state = FrameRenderState {
            hdr_color_format: vk::Format::R32G32B32A32_SFLOAT,
            depth_format: Self::get_depth_format(gfx.device_info_ctx()),
            render_extent: vk::Extent2D {
                width: 400,
                height: 400,
            },
            output_extent: vk::Extent2D {
                width: 400,
                height: 400,
            },
        };
        let fif_timeline = GfxSemaphore::new_timeline(gfx.device_ctx(), 0, "render-timeline");
        let mut resource_registry = GfxResourceRegistry::new();
        let mut cmd_allocator = CmdAllocator::new(gfx.device_ctx(), gfx.device_info_ctx());
        let frame_rate_limit_fps = NonZeroU32::new(DefaultRenderRuntimeSettings::DEFAULT_FRAME_RATE_LIMIT_FPS)
            .expect("default frame rate limit must be non-zero");
        let min_frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate_limit_fps.get()));
        let frame_timing = FrameTiming::new(1, Some(min_frame_interval));
        let mut shader_bindings = ShaderBindingSystem::new(gfx.device_ctx(), frame_timing.frame_id());
        let mut game_world = GameWorld::new();
        let mut assets = AssetSystem::new(
            gfx.resource_ctx(),
            gfx.device_ctx(),
            gfx.queue_ctx(),
            frame_timing.frame_id(),
        );
        let transfer_queue = TransferUploadQueue::new(gfx.device_ctx(), gfx.queue_ctx());
        let mut imports = AssetImports::default();
        {
            let texture = imports
                .load_texture(
                    &mut assets,
                    TruvisPath::resources("sky.jpg"),
                    truvis_asset::texture::TextureColorSpace::Linear,
                )
                .expect("failed to register default sky texture");
            game_world.update_sky_texture(Some(texture));
        }
        let base_scene = BaseSceneServices::new(
            gfx.resource_ctx(),
            gfx.device_ctx(),
            gfx.immediate_ctx(),
            &mut resource_registry,
            &mut shader_bindings,
        );
        let per_frame_gpu_data = PerFrameGpuData::new(gfx.resource_ctx());
        let prepare_cmds = FrameLabel::ALL
            .into_iter()
            .map(|label| cmd_allocator.alloc_command_buffer(gfx.device_ctx(), label, "base-scene-prepare"))
            .collect();

        Self {
            gfx,
            game_world,
            asset_hub: RuntimeAssetHub {
                assets,
                imports,
                transfer_queue,
            },
            gpu_hub: RuntimeGpuHub {
                resource_registry,
                shader_bindings,
                per_frame_gpu_data,
            },
            frame_sync: RuntimeFrameSync {
                frame_timing,
                fif_timeline,
                cmd_allocator,
                prepare_cmds,
            },
            base_scene,
            viewport: RuntimeViewport {
                frame_state,
                requested_render_extent: vk::Extent2D {
                    width: 400,
                    height: 400,
                },
                swapchain_presenter: None,
                history_invalidated: false,
            },
        }
    }

    fn get_depth_format(ctx: GfxDeviceInfoCtx<'_>) -> vk::Format {
        ctx.find_supported_format(
            DefaultRenderRuntimeSettings::DEPTH_FORMAT_CANDIDATES,
            vk::ImageTiling::OPTIMAL,
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT,
        )
        .first()
        .copied()
        .unwrap_or(vk::Format::UNDEFINED)
    }

    pub fn wait_idle(&self) {
        self.gfx.wait_idel();
    }

    /// 非阻塞查询 GPU timeline 已完成的最新 frame id（供异步拾取回读轮询）。
    pub fn completed_frame_id(&self) -> u64 {
        unsafe { self.gfx.device_ctx().device().get_semaphore_counter_value(self.frame_sync.fif_timeline.handle()) }
            .expect("failed to query render timeline semaphore value")
    }

    /// 在初始化或帧间 GPU idle 安全点按激活模式声明重配底座服务。
    pub fn reconfigure_capabilities(&mut self, capabilities: BaseCapabilities) {
        self.base_scene.reconfigure(
            capabilities,
            &mut self.asset_hub.assets,
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.immediate_ctx(),
            &mut self.gpu_hub.resource_registry,
            self.frame_sync.frame_timing.frame_id(),
        );
    }

    pub fn destroy(mut self) {
        self.gfx.wait_idel();
        if let Some(presenter) = self.viewport.swapchain_presenter.take() {
            presenter.destroy(
                self.gfx.resource_ctx(),
                self.gfx.device_ctx(),
                self.gfx.surface_ctx(),
                &mut self.gpu_hub.resource_registry,
            );
        }
        drop(self.asset_hub.imports);
        drop(self.game_world);
        self.base_scene.stop_workers();
        self.asset_hub.transfer_queue.shutdown(self.gfx.resource_ctx(), self.gfx.device_ctx());
        self.base_scene.destroy(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            &mut self.gpu_hub.shader_bindings,
            &mut self.gpu_hub.resource_registry,
        );
        self.asset_hub.assets.destroy(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            &mut self.gpu_hub.resource_registry,
            &mut self.gpu_hub.shader_bindings,
        );
        self.gpu_hub.per_frame_gpu_data.destroy(self.gfx.resource_ctx());
        self.frame_sync.prepare_cmds.clear();
        self.frame_sync.cmd_allocator.destroy(self.gfx.device_ctx());
        self.gpu_hub.resource_registry.destroy(self.gfx.resource_ctx(), self.gfx.device_ctx());
        self.frame_sync.fif_timeline.destroy(self.gfx.device_ctx());
        self.gpu_hub.shader_bindings.destroy(self.gfx.device_ctx());
        self.gfx.destroy();
    }
}

// 生命周期方法
impl RenderRuntime {
    pub fn begin_frame(&mut self) {
        let _span = tracy_client::span!("RenderRuntime::begin_frame");
        self.viewport.history_invalidated = false;
        self.frame_sync.frame_timing.begin_frame();

        {
            let current_frame_id = self.frame_sync.frame_timing.frame_id();
            let wait_frame_id = current_frame_id.saturating_sub(FrameLabel::COUNT as u64);
            const WAIT_SEMAPHORE_TIMEOUT_NS: u64 = 30 * 1000 * 1000 * 1000;
            self.frame_sync
                .fif_timeline
                .wait_timeline(self.gfx.device_ctx(), wait_frame_id, WAIT_SEMAPHORE_TIMEOUT_NS);
        }

        self.frame_sync
            .cmd_allocator
            .reset_frame_commands(self.gfx.device_ctx(), self.frame_sync.frame_timing.frame_label());
        self.gpu_hub.resource_registry.cleanup(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.frame_sync.frame_timing.frame_id(),
        );

        let current_frame_id = self.frame_sync.frame_timing.frame_id();
        self.gpu_hub.shader_bindings.begin_frame(current_frame_id);
        self.asset_hub.assets.begin_frame(current_frame_id);
        self.base_scene.begin_frame(current_frame_id);
    }

    pub fn update_phase(&mut self) -> RenderRuntimeUpdateCtx<'_> {
        let _span = tracy_client::span!("RenderRuntime::update_phase");

        self.sync_frame_extent_after_present_resize();
        self.acquire_image();
        self.asset_hub.imports.poll(&mut self.asset_hub.assets);
        let completed_frame_id = self.completed_frame_id();

        RenderRuntimeUpdateCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            world: &mut self.game_world,
            assets: &mut self.asset_hub.assets,
            imports: &mut self.asset_hub.imports,
            base_scene: self.base_scene.view(),
            completed_frame_id,
            frame_state: &self.viewport.frame_state,
            swapchain_extent: self.viewport.frame_state.output_extent,
            frame_timing: &self.frame_sync.frame_timing,
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    /// 执行底座 prepare：推进共享资产上传、按声明更新 GpuScene/TLAS/Sky，
    /// 并返回本帧从 `GameWorld` 单次提取的变更节点集合供模式 `RenderWorld` 只读消费。
    pub fn prepare_base(&mut self, input: &RenderFrameInput) -> IndexSet<NodeHandle> {
        let _span = tracy_client::span!("RenderRuntime::prepare_base");
        let changed_nodes = self.game_world.take_instance_changes();
        self.prepare_base_scene(input, &changed_nodes);
        self.update_perframe_descriptor_set();
        changed_nodes
    }

    pub fn prepare_world_phase<'a>(&'a mut self, changed_nodes: &'a IndexSet<NodeHandle>) -> RenderRuntimePrepareCtx<'a> {
        RenderRuntimePrepareCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            immediate_ctx: self.gfx.immediate_ctx(),
            gfx_resource_registry: &mut self.gpu_hub.resource_registry,
            world: &self.game_world,
            assets: &self.asset_hub.assets,
            changed_nodes,
            base_scene: self.base_scene.view(),
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &self.viewport.frame_state,
            history_invalidated: self.viewport.history_invalidated,
        }
    }

    pub fn finish_rendered_frame(&mut self, scene_submitted: bool) {
        self.base_scene.finish_rendered_frame(scene_submitted);
    }

    pub fn render_phase(&self) -> RenderRuntimeRenderCtx<'_> {
        assert!(
            self.current_frame_has_present_target(),
            "Render phase requested without a successfully acquired present target"
        );
        RenderRuntimeRenderCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            queue_ctx: self.gfx.queue_ctx(),
            device_info_ctx: self.gfx.device_info_ctx(),
            record_ctx: RenderPassRecordCtx {
                frame_timing: &self.frame_sync.frame_timing,
                frame_state: &self.viewport.frame_state,
                shader_bindings: self.gpu_hub.shader_bindings.view(),
                gfx_resource_registry: &self.gpu_hub.resource_registry,
                per_frame_gpu_data: &self.gpu_hub.per_frame_gpu_data,
            },
            render_scene: self.base_scene.view(),
            present: self.viewport.swapchain_presenter.as_ref().unwrap().view(),
            timeline: &self.frame_sync.fif_timeline,
        }
    }

    pub fn present(&mut self) {
        self.viewport
            .swapchain_presenter
            .as_mut()
            .unwrap()
            .present_image(self.gfx.surface_ctx(), self.gfx.queue_ctx());
    }

    #[inline]
    pub fn current_frame_has_present_target(&self) -> bool {
        self.viewport.swapchain_presenter.as_ref().unwrap().current_image_acquired()
    }

    pub fn frame_state(&self) -> &FrameRenderState {
        &self.viewport.frame_state
    }

    pub fn sync_render_extent(&mut self) -> Option<RenderRuntimeResizeCtx<'_>> {
        let output_extent = self.viewport.swapchain_presenter.as_ref().unwrap().extent();
        let new_render_extent = self.viewport.requested_render_extent;
        let changed = self.viewport.frame_state.output_extent != output_extent
            || self.viewport.frame_state.render_extent != new_render_extent;
        if !changed {
            return None;
        }

        self.gfx.wait_idel();
        self.viewport.frame_state.output_extent = output_extent;
        self.viewport.frame_state.render_extent = new_render_extent;
        self.viewport.history_invalidated = true;

        Some(self.resize_ctx())
    }

    #[inline]
    pub fn has_pending_swapchain_recreate(&self) -> bool {
        self.viewport.swapchain_presenter.as_ref().unwrap().has_pending_resize()
    }

    pub fn signal_current_frame_complete(&self) {
        let frame_id = self.frame_sync.frame_timing.frame_id();
        let submit_info = GfxSubmitInfo::new(&[]).signal(
            &self.frame_sync.fif_timeline,
            vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
            Some(frame_id),
        );
        self.gfx.queue_ctx().gfx_queue().submit(vec![submit_info], None);
    }

    pub fn end_frame(&mut self) {
        let _span = tracy_client::span!("RenderRuntime::end_frame");
        self.frame_sync.frame_timing.next_frame();
    }

    pub fn remaining_until_render(&self) -> Option<Duration> {
        self.frame_sync.frame_timing.remaining_until_render()
    }

    pub fn handle_resize(&mut self, new_size: [u32; 2]) -> Option<RenderRuntimeResizeCtx<'_>> {
        let swapchain_presenter = self.viewport.swapchain_presenter.as_mut().unwrap();
        swapchain_presenter.update_window_size(new_size);

        if !swapchain_presenter.need_resize(self.gfx.surface_ctx()) {
            return None;
        }

        swapchain_presenter.rebuild_after_resized(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.surface_ctx(),
            &mut self.gpu_hub.resource_registry,
        );
        self.sync_frame_extent_after_present_resize();

        Some(self.resize_ctx())
    }

    pub fn resource_rebuild_phase(&mut self) -> RenderRuntimeResizeCtx<'_> {
        self.gfx.wait_idel();
        self.resize_ctx()
    }

    /// 帧间等待 GPU idle 后交付模式重配上下文。
    pub fn reconfigure_phase(&mut self) -> RenderRuntimeReconfigureCtx<'_> {
        self.gfx.wait_idel();
        let presenter = self.viewport.swapchain_presenter.as_ref().unwrap();
        RenderRuntimeReconfigureCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            queue_ctx: self.gfx.queue_ctx(),
            device_info_ctx: self.gfx.device_info_ctx(),
            immediate_ctx: self.gfx.immediate_ctx(),
            surface_ctx: self.gfx.surface_ctx(),
            world: &mut self.game_world,
            assets: &mut self.asset_hub.assets,
            imports: &mut self.asset_hub.imports,
            base_scene: &mut self.base_scene,
            gfx_resource_registry: &mut self.gpu_hub.resource_registry,
            shader_binding_system: &mut self.gpu_hub.shader_bindings,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &mut self.viewport.frame_state,
            cmd_allocator: &mut self.frame_sync.cmd_allocator,
            present: presenter.view(),
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    fn resize_ctx(&mut self) -> RenderRuntimeResizeCtx<'_> {
        RenderRuntimeResizeCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            immediate_ctx: self.gfx.immediate_ctx(),
            surface_ctx: self.gfx.surface_ctx(),
            gfx_resource_registry: &mut self.gpu_hub.resource_registry,
            shader_binding_system: &mut self.gpu_hub.shader_bindings,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &mut self.viewport.frame_state,
            present: self.viewport.swapchain_presenter.as_ref().unwrap().view(),
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    pub fn shutdown_phase(&mut self) -> RenderRuntimeShutdownCtx<'_> {
        RenderRuntimeShutdownCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            queue_ctx: self.gfx.queue_ctx(),
            immediate_ctx: self.gfx.immediate_ctx(),
            surface_ctx: self.gfx.surface_ctx(),
            gfx_resource_registry: &mut self.gpu_hub.resource_registry,
            shader_binding_system: &mut self.gpu_hub.shader_bindings,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &self.viewport.frame_state,
            cmd_allocator: &mut self.frame_sync.cmd_allocator,
        }
    }

    pub fn init_after_window(
        &mut self,
        raw_display_handle: RawDisplayHandle,
        raw_window_handle: RawWindowHandle,
        window_physical_size: [u32; 2],
    ) -> RenderRuntimeInitCtx<'_> {
        assert!(self.viewport.swapchain_presenter.is_none(), "window presenter is already initialized");
        self.viewport.swapchain_presenter = Some(SwapchainPresenter::new(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.surface_ctx(),
            &mut self.gpu_hub.resource_registry,
            raw_display_handle,
            raw_window_handle,
            vk::Extent2D {
                width: window_physical_size[0],
                height: window_physical_size[1],
            },
        ));
        self.sync_frame_extent_after_present_resize();

        let presenter = self.viewport.swapchain_presenter.as_ref().unwrap();
        RenderRuntimeInitCtx {
            device_ctx: self.gfx.device_ctx(),
            resource_ctx: self.gfx.resource_ctx(),
            queue_ctx: self.gfx.queue_ctx(),
            device_info_ctx: self.gfx.device_info_ctx(),
            immediate_ctx: self.gfx.immediate_ctx(),
            surface_ctx: self.gfx.surface_ctx(),
            world: &mut self.game_world,
            assets: &mut self.asset_hub.assets,
            imports: &mut self.asset_hub.imports,
            gfx_resource_registry: &mut self.gpu_hub.resource_registry,
            shader_binding_system: &mut self.gpu_hub.shader_bindings,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &mut self.viewport.frame_state,
            cmd_allocator: &mut self.frame_sync.cmd_allocator,
            swapchain_image_info: presenter.swapchain_image_info(),
            present: presenter.view(),
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }
}

// Prepare 与内部辅助
impl RenderRuntime {
    fn prepare_base_scene(&mut self, input: &RenderFrameInput, changed_nodes: &IndexSet<NodeHandle>) {
        let _span = tracy_client::span!("RenderRuntime::prepare_base_scene");
        let frame_extent = self.viewport.frame_state.render_extent;
        let frame_label = self.frame_sync.frame_timing.frame_label();
        let cmd = self.frame_sync.prepare_cmds[*frame_label].clone();
        let build_blas = self.base_scene.capabilities().tlas;

        self.base_scene.prepare_sky(
            &self.game_world,
            &self.asset_hub.assets,
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.queue_ctx(),
            &mut self.gpu_hub.resource_registry,
            &mut self.asset_hub.transfer_queue,
        );
        self.asset_hub.assets.submit_uploads(
            &self.game_world,
            build_blas,
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.queue_ctx(),
            &mut self.gpu_hub.resource_registry,
            &mut self.gpu_hub.shader_bindings,
            &mut self.asset_hub.transfer_queue,
        );
        let mut completed = self.asset_hub.transfer_queue.poll(self.gfx.resource_ctx(), self.gfx.device_ctx());
        self.asset_hub.assets.publish_textures(
            &mut completed.textures,
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            &mut self.gpu_hub.resource_registry,
            &mut self.gpu_hub.shader_bindings,
        );
        if let Some(gpu_sky) = self.base_scene.gpu_sky_mut() {
            gpu_sky.publish_completed_uploads(
                &mut completed.sky_distributions,
                self.gfx.resource_ctx(),
                &mut self.gpu_hub.resource_registry,
            );
        }
        let asset_upload_wait = self.asset_hub.transfer_queue.graphics_wait();

        cmd.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "[base-prepare]stage-to-gpu");

        let transfer_barrier_mask = GfxBarrierMask {
            src_stage: vk::PipelineStageFlags2::TRANSFER,
            src_access: vk::AccessFlags2::TRANSFER_WRITE,
            dst_stage: vk::PipelineStageFlags2::VERTEX_SHADER
                | vk::PipelineStageFlags2::FRAGMENT_SHADER
                | vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR
                | vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access: vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::UNIFORM_READ,
        };

        self.gpu_hub
            .shader_bindings
            .prepare_render_data(self.gfx.device_ctx(), &self.gpu_hub.resource_registry);
        self.asset_hub
            .assets
            .upload_materials(self.gfx.resource_ctx(), &cmd, transfer_barrier_mask, frame_label);
        let history_invalidated = self.base_scene.prepare_render_data(
            self.gfx.resource_ctx(),
            self.gfx.device_ctx(),
            self.gfx.immediate_ctx(),
            &cmd,
            transfer_barrier_mask,
            self.frame_sync.frame_timing.frame_id(),
            frame_label,
            &self.game_world,
            &self.asset_hub.assets,
            changed_nodes,
        );
        if history_invalidated {
            self.viewport.history_invalidated = true;
        }

        let per_frame_data = gpu::engine::frame::PerFrameData {
            projection: input.render_view.projection.into(),
            view: input.render_view.view.into(),
            inv_view: input.render_view.inv_view.into(),
            inv_projection: input.render_view.inv_projection.into(),
            prev_view: input.previous_view.view.into(),
            prev_projection: input.previous_view.projection.into(),
            camera_pos: input.render_view.position_ws.into(),
            camera_forward: input.render_view.forward_ws.into(),
            time_ms: self.frame_sync.frame_timing.total_time_ms(),
            delta_time_ms: self.frame_sync.frame_timing.delta_time_ms(),
            frame_id: self.frame_sync.frame_timing.frame_id(),
            resolution: gpu::Float2 {
                x: frame_extent.width as f32,
                y: frame_extent.height as f32,
            },
            temporal_jitter_px: gpu::Float2 {
                x: input.temporal_jitter_px[0],
                y: input.temporal_jitter_px[1],
            },
            accum_frames: 0,
            _padding_0: Default::default(),
            _padding_1: Default::default(),
            _padding_2: Default::default(),
        };
        self.gpu_hub.per_frame_gpu_data.write(frame_label, &cmd, per_frame_data);
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::default()
                .buffer(self.gpu_hub.per_frame_gpu_data.buffer(frame_label).vk_buffer(), 0, vk::WHOLE_SIZE)
                .mask(transfer_barrier_mask)],
        );
        cmd.end();
        let mut submit_info = GfxSubmitInfo::new(std::slice::from_ref(&cmd));
        if let Some((semaphore, value)) = asset_upload_wait {
            submit_info = submit_info.wait_raw(semaphore, vk::PipelineStageFlags2::ALL_COMMANDS, Some(value));
        }
        self.gfx.queue_ctx().gfx_queue().submit(vec![submit_info], None);
        self.asset_hub.assets.commit_uploaded_frame(frame_label);
        self.base_scene.commit_uploaded_frame(frame_label);
    }

    fn acquire_image(&mut self) -> bool {
        self.viewport
            .swapchain_presenter
            .as_mut()
            .unwrap()
            .acquire_image(self.gfx.surface_ctx(), self.frame_sync.frame_timing.frame_label())
    }

    fn sync_frame_extent_after_present_resize(&mut self) {
        let swapchain_extent = self.viewport.swapchain_presenter.as_ref().unwrap().extent();
        if self.viewport.frame_state.output_extent == swapchain_extent {
            return;
        }
        self.viewport.frame_state.output_extent = swapchain_extent;
        self.viewport.requested_render_extent = swapchain_extent;
        self.viewport.frame_state.render_extent = swapchain_extent;
        self.viewport.history_invalidated = true;
    }

    fn update_perframe_descriptor_set(&mut self) {
        let frame_label = self.frame_sync.frame_timing.frame_label();
        let per_frame_data_buffer = self.gpu_hub.per_frame_gpu_data.buffer(frame_label);
        let gpu_scene_buffer = self.base_scene.scene_buffer(frame_label);
        let perframe_set = self
            .gpu_hub
            .shader_bindings
            .global_descriptor_sets()
            .current_perframe_set(frame_label)
            .handle();

        let perframe_data_buffer_info = vec![
            vk::DescriptorBufferInfo::default()
                .buffer(per_frame_data_buffer.vk_buffer())
                .offset(0)
                .range(vk::WHOLE_SIZE),
        ];
        let gpu_scene_buffer_info = vec![
            vk::DescriptorBufferInfo::default().buffer(gpu_scene_buffer.vk_buffer()).offset(0).range(vk::WHOLE_SIZE),
        ];

        self.gfx.device_ctx().device().write_descriptor_sets(&[
            PerFrameDescriptorBinding::per_frame_data().write_buffer(perframe_set, 0, perframe_data_buffer_info),
            PerFrameDescriptorBinding::gpu_scene().write_buffer(perframe_set, 0, gpu_scene_buffer_info),
        ]);
    }
}
