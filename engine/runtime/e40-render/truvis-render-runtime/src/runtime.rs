use std::{ffi::CStr, num::NonZeroU32, time::Duration};

use ash::vk;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use truvis_asset::{AssetImports, AssetRegistry};
use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::commands::submit_info::GfxSubmitInfo;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_path::TruvisPath;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_shader_binding::gpu;
use truvis_world::GameWorld;

use crate::assets::GpuAssetSystem;
use crate::base_scene::BaseSceneServices;
use crate::bindings::global_descriptor_sets::PerFrameDescriptorBinding;
use crate::bindings::per_frame_gpu_data::PerFrameGpuData;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::context::{
    GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderInitCtx, RenderPrepareCtx, RenderReconfigureCtx,
    RenderUpdateCtx,
};
use crate::present::swapchain_presenter::SwapchainPresenter;
use crate::resources::cmd_allocator::CmdAllocator;
use crate::resources::transfer_upload_queue::TransferUploadQueue;
use crate::runtime_defaults::DefaultRenderRuntimeSettings;
use crate::scene_contract::BaseCapabilities;
use crate::state::frame_state::FrameRenderState;
use crate::state::frame_timing::FrameTiming;

struct RuntimeFrameSync {
    frame_timing: FrameTiming,
    fif_timeline: GfxSemaphore,
    cmd_allocator: CmdAllocator,
    prepare_cmds: Vec<GfxCommandBuffer>,
}

struct RuntimeViewport {
    frame_state: FrameRenderState,
    requested_render_extent: vk::Extent2D,
    swapchain_presenter: Option<SwapchainPresenter>,
    history_invalidated: bool,
}

/// 引擎底座运行时核心。
pub struct RenderRuntime {
    gfx: Gfx,
    world: GameWorld,
    assets: AssetRegistry,
    imports: AssetImports,
    gpu_assets: GpuAssetSystem,
    transfer_queue: TransferUploadQueue,
    images: GfxImageRegistry,
    bindings: ShaderBindingSystem,
    per_frame_gpu_data: PerFrameGpuData,
    frame_sync: RuntimeFrameSync,
    base_scene: BaseSceneServices,
    viewport: RuntimeViewport,
}

impl RenderRuntime {
    pub fn new(extra_instance_ext: Vec<&'static CStr>, enable_streamline: bool) -> Self {
        let _span = tracy_client::span!("RenderRuntime::new");
        let gfx = {
            let _span = tracy_client::span!("RenderRuntime::new/Gfx");
            Gfx::new("Truvis".to_string(), extra_instance_ext, enable_streamline)
        };
        let frame_state = FrameRenderState {
            hdr_color_format: vk::Format::R32G32B32A32_SFLOAT,
            depth_format: Self::get_depth_format(&gfx),
            render_extent: vk::Extent2D {
                width: 400,
                height: 400,
            },
            output_extent: vk::Extent2D {
                width: 400,
                height: 400,
            },
        };
        let fif_timeline = GfxSemaphore::new_timeline(&gfx, 0, "render-timeline");
        let mut images = GfxImageRegistry::new();
        let mut cmd_allocator = CmdAllocator::new(&gfx);
        let frame_rate_limit_fps = NonZeroU32::new(DefaultRenderRuntimeSettings::DEFAULT_FRAME_RATE_LIMIT_FPS)
            .expect("default frame rate limit must be non-zero");
        let min_frame_interval = Duration::from_secs_f64(1.0 / f64::from(frame_rate_limit_fps.get()));
        let frame_timing = FrameTiming::new(1, Some(min_frame_interval));
        let mut bindings = ShaderBindingSystem::new(&gfx);
        let mut world = GameWorld::new();
        let mut assets = AssetRegistry::new();
        let mut imports = AssetImports::default();
        let gpu_assets = GpuAssetSystem::new(&gfx);
        let transfer_queue = TransferUploadQueue::new(&gfx);

        let default_sky = imports
            .load_texture(
                &mut assets,
                TruvisPath::resources("sky.jpg"),
                truvis_asset::texture::TextureColorSpace::Linear,
            )
            .expect("failed to register default sky texture");
        world.update_sky_texture(Some(default_sky));

        let base_scene = BaseSceneServices::new(&gfx, &mut images, &mut bindings, frame_timing.frame_id());
        let per_frame_gpu_data = PerFrameGpuData::new(&gfx);
        let prepare_cmds = FrameLabel::ALL
            .into_iter()
            .map(|label| cmd_allocator.alloc_command_buffer(&gfx, label, "base-scene-prepare"))
            .collect();

        Self {
            gfx,
            world,
            assets,
            imports,
            gpu_assets,
            transfer_queue,
            images,
            bindings,
            per_frame_gpu_data,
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

    fn get_depth_format(gfx: &Gfx) -> vk::Format {
        gfx.find_supported_format(
            DefaultRenderRuntimeSettings::DEPTH_FORMAT_CANDIDATES,
            vk::ImageTiling::OPTIMAL,
            vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT,
        )
        .first()
        .copied()
        .unwrap_or(vk::Format::UNDEFINED)
    }

    pub fn wait_idle(&self) {
        self.gfx.wait_idle();
    }

    pub fn completed_frame_id(&self) -> u64 {
        unsafe { self.gfx.gfx_device().get_semaphore_counter_value(self.frame_sync.fif_timeline.handle()) }
            .expect("failed to query render timeline semaphore value")
    }

    pub fn reconfigure_capabilities(&mut self, capabilities: BaseCapabilities) {
        self.base_scene.reconfigure(capabilities, &self.assets, &mut self.gpu_assets, &self.gfx);
    }

    pub fn destroy(mut self) {
        let frame_id = self.frame_sync.frame_timing.frame_id();
        self.gfx.wait_idle();
        if let Some(presenter) = self.viewport.swapchain_presenter.take() {
            presenter.destroy(&self.gfx, &mut self.images);
        }
        drop(self.imports);
        drop(self.world);
        self.base_scene.stop_workers();
        self.transfer_queue.shutdown(&self.gfx);
        self.base_scene.destroy(&self.gfx, &mut self.bindings, &mut self.images, frame_id);
        self.gpu_assets.destroy(&self.gfx, &mut self.images, &mut self.bindings, frame_id);
        self.per_frame_gpu_data.destroy(&self.gfx);
        self.frame_sync.prepare_cmds.clear();
        self.frame_sync.cmd_allocator.destroy(&self.gfx);
        self.images.destroy(&self.gfx);
        self.frame_sync.fif_timeline.destroy(&self.gfx);
        self.bindings.destroy(&self.gfx);
        self.gfx.destroy();
    }
}

impl RenderRuntime {
    pub fn begin_frame(&mut self) {
        let _span = tracy_client::span!("RenderRuntime::begin_frame");
        self.viewport.history_invalidated = false;
        self.frame_sync.frame_timing.begin_frame();

        let current_frame_id = self.frame_sync.frame_timing.frame_id();
        let wait_frame_id = current_frame_id.saturating_sub(FrameLabel::COUNT as u64);
        const WAIT_SEMAPHORE_TIMEOUT_NS: u64 = 30 * 1000 * 1000 * 1000;
        self.frame_sync
            .fif_timeline
            .wait_timeline(&self.gfx, wait_frame_id, WAIT_SEMAPHORE_TIMEOUT_NS);

        self.frame_sync
            .cmd_allocator
            .reset_frame_commands(&self.gfx, self.frame_sync.frame_timing.frame_label());
        self.images.cleanup(&self.gfx, current_frame_id);

        self.bindings.reclaim_retired_slots(current_frame_id);
        self.gpu_assets.reclaim_retired_slots(current_frame_id);
        self.base_scene.reclaim_retired(&self.gfx, current_frame_id);
    }

    pub fn update_phase(&mut self) -> RenderUpdateCtx<'_> {
        let _span = tracy_client::span!("RenderRuntime::update_phase");

        self.sync_frame_extent_after_present_resize();
        self.acquire_image();
        self.imports.poll(&mut self.assets);
        let completed_frame_id = self.completed_frame_id();

        RenderUpdateCtx {
            gfx: &self.gfx,
            world: &mut self.world,
            assets: &mut self.assets,
            imports: &mut self.imports,
            base_scene: self.base_scene.view(),
            completed_frame_id,
            swapchain_extent: self.viewport.frame_state.output_extent,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &self.viewport.frame_state,
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    pub fn prepare_base(&mut self, input: &RenderFrameInput) {
        let _span = tracy_client::span!("RenderRuntime::prepare_base");
        self.prepare_base_scene(input);
        self.update_perframe_descriptor_set();
    }

    pub fn prepare_ctx(&self) -> RenderPrepareCtx<'_> {
        RenderPrepareCtx {
            gfx: &self.gfx,
            world: &self.world,
            assets: &self.assets,
            gpu_assets: &self.gpu_assets,
            base_scene: self.base_scene.view(),
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: self.viewport.frame_state,
            history_invalidated: self.viewport.history_invalidated,
        }
    }

    pub fn finish_rendered_frame(&mut self, scene_submitted: bool) {
        self.base_scene.finish_rendered_frame(scene_submitted);
    }

    pub fn render_ctx(&self) -> RenderFrameCtx<'_> {
        assert!(
            self.current_frame_has_present_target(),
            "Render phase requested without a successfully acquired present target"
        );
        RenderFrameCtx {
            gfx: &self.gfx,
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: self.viewport.frame_state,
            global_descriptors: self.bindings.global_descriptor_sets(),
            images: &self.images,
            base_scene: self.base_scene.view(),
            present: self.viewport.swapchain_presenter.as_ref().unwrap().view(),
            timeline: &self.frame_sync.fif_timeline,
        }
    }

    pub fn present(&mut self) {
        self.viewport.swapchain_presenter.as_mut().unwrap().present_image(&self.gfx);
    }

    #[inline]
    pub fn current_frame_has_present_target(&self) -> bool {
        self.viewport.swapchain_presenter.as_ref().unwrap().current_image_acquired()
    }

    pub fn frame_state(&self) -> FrameRenderState {
        self.viewport.frame_state
    }

    pub fn sync_render_extent(&mut self) -> Option<GpuResourceCtx<'_>> {
        let output_extent = self.viewport.swapchain_presenter.as_ref().unwrap().extent();
        let new_render_extent = self.viewport.requested_render_extent;
        let changed = self.viewport.frame_state.output_extent != output_extent
            || self.viewport.frame_state.render_extent != new_render_extent;
        if !changed {
            return None;
        }

        self.gfx.wait_idle();
        self.viewport.frame_state.output_extent = output_extent;
        self.viewport.frame_state.render_extent = new_render_extent;
        self.viewport.history_invalidated = true;

        Some(self.gpu_resource_ctx())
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
        self.gfx.gfx_queue().submit(vec![submit_info], None);
    }

    pub fn end_frame(&mut self) {
        let _span = tracy_client::span!("RenderRuntime::end_frame");
        self.frame_sync.frame_timing.next_frame();
    }

    pub fn remaining_until_render(&self) -> Option<Duration> {
        self.frame_sync.frame_timing.remaining_until_render()
    }

    pub fn handle_resize(&mut self, new_size: [u32; 2]) -> Option<GpuResourceCtx<'_>> {
        let swapchain_presenter = self.viewport.swapchain_presenter.as_mut().unwrap();
        swapchain_presenter.update_window_size(new_size);
        if !swapchain_presenter.need_resize(&self.gfx) {
            return None;
        }
        swapchain_presenter.rebuild_after_resized(&self.gfx, &mut self.images);
        self.sync_frame_extent_after_present_resize();
        Some(self.gpu_resource_ctx())
    }

    pub fn resource_rebuild_ctx(&mut self) -> GpuResourceCtx<'_> {
        self.gfx.wait_idle();
        self.gpu_resource_ctx()
    }

    pub fn reconfigure_phase(&mut self) -> RenderReconfigureCtx<'_> {
        self.gfx.wait_idle();
        let presenter = self.viewport.swapchain_presenter.as_ref().unwrap();
        RenderReconfigureCtx {
            gfx: &self.gfx,
            assets: &self.assets,
            gpu_assets: &mut self.gpu_assets,
            base_scene: &mut self.base_scene,
            images: &mut self.images,
            bindings: &mut self.bindings,
            cmd_allocator: &mut self.frame_sync.cmd_allocator,
            present: presenter.view(),
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &mut self.viewport.frame_state,
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    pub fn gpu_resource_ctx(&mut self) -> GpuResourceCtx<'_> {
        GpuResourceCtx {
            gfx: &self.gfx,
            images: &mut self.images,
            bindings: &mut self.bindings,
            cmd_allocator: &mut self.frame_sync.cmd_allocator,
            present: self.viewport.swapchain_presenter.as_ref().unwrap().view(),
            frame_timing: &self.frame_sync.frame_timing,
            frame_state: &mut self.viewport.frame_state,
            requested_render_extent: &mut self.viewport.requested_render_extent,
        }
    }

    pub fn init_after_window(
        &mut self,
        raw_display_handle: RawDisplayHandle,
        raw_window_handle: RawWindowHandle,
        window_physical_size: [u32; 2],
        scale_factor: f64,
    ) -> RenderInitCtx<'_> {
        assert!(self.viewport.swapchain_presenter.is_none(), "window presenter is already initialized");
        self.viewport.swapchain_presenter = Some(SwapchainPresenter::new(
            &self.gfx,
            &mut self.images,
            raw_display_handle,
            raw_window_handle,
            vk::Extent2D {
                width: window_physical_size[0],
                height: window_physical_size[1],
            },
        ));
        self.sync_frame_extent_after_present_resize();

        let presenter = self.viewport.swapchain_presenter.as_ref().unwrap();
        RenderInitCtx {
            gpu: GpuResourceCtx {
                gfx: &self.gfx,
                images: &mut self.images,
                bindings: &mut self.bindings,
                cmd_allocator: &mut self.frame_sync.cmd_allocator,
                present: presenter.view(),
                frame_timing: &self.frame_sync.frame_timing,
                frame_state: &mut self.viewport.frame_state,
                requested_render_extent: &mut self.viewport.requested_render_extent,
            },
            world: &mut self.world,
            assets: &mut self.assets,
            imports: &mut self.imports,
            scale_factor,
            window_size: window_physical_size,
        }
    }
}

impl RenderRuntime {
    fn prepare_base_scene(&mut self, input: &RenderFrameInput) {
        let _span = tracy_client::span!("RenderRuntime::prepare_base_scene");
        let changed_nodes = self.world.take_instance_changes();
        let frame_extent = self.viewport.frame_state.render_extent;
        let frame_id = self.frame_sync.frame_timing.frame_id();
        let frame_label = self.frame_sync.frame_timing.frame_label();
        let cmd = self.frame_sync.prepare_cmds[*frame_label].clone();
        let build_blas = self.base_scene.capabilities().tlas;

        self.base_scene
            .prepare_sky(&self.world, &self.assets, &self.gfx, &mut self.transfer_queue, frame_id);
        self.gpu_assets.submit_uploads(
            &self.assets,
            &self.world,
            build_blas,
            &self.gfx,
            &mut self.images,
            &mut self.bindings,
            &mut self.transfer_queue,
            frame_id,
        );
        let mut completed = self.transfer_queue.poll(&self.gfx);
        self.gpu_assets.publish_textures(
            &mut completed.textures,
            &self.assets,
            &self.gfx,
            &mut self.images,
            &mut self.bindings,
            frame_id,
        );
        if let Some(gpu_sky) = self.base_scene.gpu_sky_mut() {
            gpu_sky.publish_completed_uploads(&mut completed.sky_distributions, &self.gfx, frame_id);
        }
        let asset_upload_wait = self.transfer_queue.graphics_wait();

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

        self.bindings.prepare_render_data(&self.gfx, &self.images);
        self.gpu_assets.upload_materials(&self.gfx, &cmd, transfer_barrier_mask, frame_label);
        let history_invalidated = self.base_scene.prepare_render_data(
            &self.gfx,
            &cmd,
            transfer_barrier_mask,
            frame_id,
            frame_label,
            &self.world,
            &self.assets,
            &self.gpu_assets,
            &changed_nodes,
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
            frame_id,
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
        self.per_frame_gpu_data.write(frame_label, &cmd, per_frame_data);
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::default()
                .buffer(self.per_frame_gpu_data.buffer(frame_label).vk_buffer(), 0, vk::WHOLE_SIZE)
                .mask(transfer_barrier_mask)],
        );
        cmd.end();

        let mut submit_info = GfxSubmitInfo::new(std::slice::from_ref(&cmd));
        if let Some((semaphore, value)) = asset_upload_wait {
            submit_info = submit_info.wait_raw(semaphore, vk::PipelineStageFlags2::ALL_COMMANDS, Some(value));
        }
        self.gfx.gfx_queue().submit(vec![submit_info], None);
        self.gpu_assets.commit_uploaded_frame(frame_label);
        self.base_scene.commit_uploaded_frame(frame_label);
    }

    fn acquire_image(&mut self) -> bool {
        self.viewport
            .swapchain_presenter
            .as_mut()
            .unwrap()
            .acquire_image(&self.gfx, self.frame_sync.frame_timing.frame_label())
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
        let per_frame_data_buffer = self.per_frame_gpu_data.buffer(frame_label);
        let gpu_scene_buffer = self.base_scene.scene_buffer(frame_label);
        let perframe_set = self.bindings.global_descriptor_sets().current_perframe_set(frame_label).handle();

        let perframe_data_buffer_info = vec![
            vk::DescriptorBufferInfo::default()
                .buffer(per_frame_data_buffer.vk_buffer())
                .offset(0)
                .range(vk::WHOLE_SIZE),
        ];
        let gpu_scene_buffer_info = vec![
            vk::DescriptorBufferInfo::default().buffer(gpu_scene_buffer.vk_buffer()).offset(0).range(vk::WHOLE_SIZE),
        ];

        self.gfx.gfx_device().write_descriptor_sets(&[
            PerFrameDescriptorBinding::per_frame_data().write_buffer(perframe_set, 0, perframe_data_buffer_info),
            PerFrameDescriptorBinding::gpu_scene().write_buffer(perframe_set, 0, gpu_scene_buffer_info),
        ]);
    }
}
