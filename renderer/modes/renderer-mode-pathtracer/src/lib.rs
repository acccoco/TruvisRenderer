//! 离线渐进路径追踪渲染模式 crate。
//!
//! 向底座声明 `gpu_scene`, `tlas`, `sky_importance_distribution`（关闭 `instance_motion_history`），
//! 内部内聚 `OfflinePtRenderWorld`、`OfflineAccumState`、单帧/累积目标与 `RayQueryPicker`。

mod accum_state;
mod passes;
mod render_world;
mod settings;
mod targets;

use std::cell::{Cell, RefCell};

use renderer_common::picking::RayQueryPicker;
use renderer_common::post_process::image_clear::{ImageClearPass, ImageClearRgPass};
use renderer_common::{
    ExposureAdaptation, ModeDebugSource, ModeHdrOutput, PathTracingCommonSettings, PathTracingDebugChannel,
    PostProcessPolicy, RenderMode, RenderModeDescriptor, RenderModeFactory, RenderModeId, SkySamplingMode,
};
use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use renderer_kit::subsystem::SubsystemRenderCtx;
use truvis_gfx::gfx::GfxResourceCtx;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_foundation::render_view::RenderView;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{
    RenderFrameInput, RenderRuntimeInitCtx, RenderRuntimePrepareCtx, RenderRuntimeRenderCtx, RenderRuntimeResizeCtx,
    RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};
use truvis_world::GameWorld;

use self::accum_state::{OfflineAccumSignature, OfflineAccumState, OfflineFrameCommit};
use self::passes::accum::{AccumPass, AccumRgPass};
use self::passes::offline_rt::{OfflineRtPass, OfflineRtRgPass};
use self::render_world::OfflinePtRenderWorld;
pub use self::settings::OfflineRenderSettings;
use self::targets::OfflineTargets;

pub const OFFLINE_PT_MODE_DESCRIPTOR: RenderModeDescriptor = RenderModeDescriptor {
    id: RenderModeId("offline-pt"),
    display_name: "Offline Path Tracing",
    aliases: &["offline-pt", "offline", "pathtracer", "pt", "groundtruth", "gt"],
    capabilities: BaseCapabilities {
        gpu_scene: true,
        tlas: true,
        instance_motion_history: false,
        sky_importance_distribution: true,
    },
};

const OFFLINE_DEBUG_IMAGE_OPTIONS: [DebugImageOption; 2] = [
    DebugImageOption::new("offline-single-frame", "Offline Single Frame"),
    DebugImageOption::new("offline-accum", "Offline Accum"),
];

struct OfflineResources {
    offline_rt_pass: OfflineRtPass,
    image_clear_pass: ImageClearPass,
    accum_pass: AccumPass,
    picker: RayQueryPicker,
    targets: OfflineTargets,
}

impl OfflineResources {
    fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self {
        let global_sets = ctx.shader_binding_system.global_descriptor_sets();
        let mut target_frame_state = *ctx.frame_state;
        target_frame_state.set_native_extent(ctx.present.swapchain_image_info().image_extent);
        Self {
            offline_rt_pass: OfflineRtPass::new(ctx.resource_ctx, ctx.device_ctx, ctx.device_info_ctx, global_sets),
            image_clear_pass: ImageClearPass::new(ctx.device_ctx, global_sets),
            accum_pass: AccumPass::new(ctx.device_ctx, global_sets),
            picker: RayQueryPicker::new(ctx.resource_ctx, ctx.device_ctx, global_sets),
            targets: OfflineTargets::new(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            ),
        }
    }

    fn rebuild(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        let mut target_frame_state = *ctx.frame_state;
        target_frame_state.set_native_extent(ctx.present.swapchain_image_info().image_extent);
        self.targets.rebuild(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );
    }

    fn destroy(mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.picker.destroy(ctx.resource_ctx, ctx.device_ctx);
        self.offline_rt_pass.destroy(ctx.resource_ctx, ctx.device_ctx);
        self.image_clear_pass.destroy(ctx.device_ctx);
        self.accum_pass.destroy(ctx.device_ctx);
        self.targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            truvis_gfx::resources::lifecycle::DestroyReason::Shutdown,
        );
    }
}

pub struct OfflinePtRenderMode {
    settings: OfflineRenderSettings,
    common_settings: PathTracingCommonSettings,
    accum_state: OfflineAccumState,
    render_world: OfflinePtRenderWorld,
    resources: Option<OfflineResources>,
    pending_commit: RefCell<Option<OfflineFrameCommit>>,
    pending_pick_executed: Cell<bool>,
}

impl Default for OfflinePtRenderMode {
    fn default() -> Self {
        Self {
            settings: OfflineRenderSettings::default(),
            common_settings: PathTracingCommonSettings::default(),
            accum_state: OfflineAccumState::default(),
            render_world: OfflinePtRenderWorld::default(),
            resources: None,
            pending_commit: RefCell::new(None),
            pending_pick_executed: Cell::new(false),
        }
    }
}

impl RenderMode for OfflinePtRenderMode {
    fn descriptor(&self) -> RenderModeDescriptor {
        OFFLINE_PT_MODE_DESCRIPTOR
    }

    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>) {
        ctx.set_render_extent(ctx.present.swapchain_image_info().image_extent);
        self.resources = Some(OfflineResources::new(ctx));
        self.accum_state.reset();
    }

    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        ctx.set_render_extent(ctx.present.swapchain_image_info().image_extent);
        if let Some(resources) = self.resources.as_mut() {
            resources.rebuild(ctx);
        }
        self.accum_state.reset();
    }

    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        if let Some(resources) = self.resources.take() {
            resources.destroy(ctx);
        }
    }

    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx<'_>) -> bool {
        ctx.set_render_extent(ctx.swapchain_extent);
        self.settings.normalize();
        false
    }

    fn frame_input(&mut self, main_view: RenderView, _frame_state: &FrameRenderState) -> RenderFrameInput {
        RenderFrameInput {
            render_view: main_view,
            previous_view: main_view,
            temporal_jitter_px: [0.0, 0.0],
        }
    }

    fn prepare_world(&mut self, ctx: &mut RenderRuntimePrepareCtx<'_>) {
        let frame_label = ctx.frame_timing.frame_label();
        self.render_world.prepare(&ctx.base_scene, frame_label);
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.upload_pending(ctx.resource_ctx, frame_label);
        }
    }

    fn queue_pick_queries(&mut self, frame_id: u64, queries: &[PickQuery]) {
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.queue_queries(frame_id, queries);
        }
    }

    fn collect_completed_picks(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick> {
        self.resources
            .as_mut()
            .map_or_else(Vec::new, |r| r.picker.harvest(resource_ctx, completed_frame_id, world, base_scene))
    }

    fn prepare_frame(&mut self, ctx: &RenderRuntimeRenderCtx<'_>, main_view: &RenderView) {
        let frame_label = ctx.record_ctx.frame_timing.frame_label();
        self.accum_state.update_signature(OfflineAccumSignature {
            view: main_view.accum_signature(),
            scene: ctx.render_scene.accum_signature(frame_label),
            settings: self.settings.accum_signature(&self.common_settings),
        });
    }

    fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
    ) -> Option<ModeHdrOutput> {
        let resources = self.resources.as_ref().expect("OfflinePtRenderMode not initialized");
        let record_ctx = ctx.record_ctx;
        let frame_label = record_ctx.frame_timing.frame_label();
        let has_tlas = ctx.render_scene.tlas_handle(frame_label).is_some();

        let single_frame_target = resources.targets.single_frame_image(frame_label);
        let single_frame_image = graph.import_image(
            "offline-single-frame",
            single_frame_target.image,
            Some(single_frame_target.view),
            single_frame_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let accum_target = resources.targets.accum_image();
        let accum_image = graph.import_image(
            "offline-accum",
            accum_target.image,
            Some(accum_target.view),
            accum_target.format,
            if has_tlas {
                RgImageState::STORAGE_READ_WRITE_COMPUTE
            } else {
                RgImageState::UNDEFINED_TOP
            },
            None,
        );
        // 跨帧导出固定为 `STORAGE_READ_WRITE_COMPUTE`，覆盖下一帧读/写累积状态。
        graph.export_image(accum_image, RgImageState::STORAGE_READ_WRITE_COMPUTE, None);

        if !has_tlas {
            self.pending_pick_executed.set(false);
            *self.pending_commit.borrow_mut() = Some(OfflineFrameCommit::reset(self.accum_state.sample_count()));
            graph
                .add_pass(
                    "offline-clear-single-frame",
                    ImageClearRgPass {
                        clear_pass: &resources.image_clear_pass,
                        record_ctx,
                        dst_image: single_frame_image,
                        image_extent: single_frame_target.extent,
                        clear_color: glam::Vec4::ZERO,
                    },
                )
                .add_pass(
                    "offline-clear-accum",
                    ImageClearRgPass {
                        clear_pass: &resources.image_clear_pass,
                        record_ctx,
                        dst_image: accum_image,
                        image_extent: accum_target.extent,
                        clear_color: glam::Vec4::ZERO,
                    },
                );
            return None;
        }

        let pick_executed = resources.picker.contribute_pass(graph, record_ctx, &ctx.render_scene);
        self.pending_pick_executed.set(pick_executed);

        let (sample_states, commit) =
            self.accum_state.prepare_sample_batch(self.settings.effective_ray_dispatch_count());
        *self.pending_commit.borrow_mut() = Some(commit);

        let debug_channel = self.settings.debug_channel.shader_channel();
        let sky_sampling_mode = self.common_settings.sky_sampling_mode.shader_mode();
        let sky_brightness = ctx.render_scene.sky_brightness(frame_label);
        let analytic_nee_enabled = self.common_settings.analytic_nee_enabled;

        for (dispatch_idx, sample_state) in sample_states.into_iter().enumerate() {
            let ordinal = dispatch_idx + 1;
            graph
                .add_pass(
                    format!("offline-ray-tracing-{ordinal}"),
                    OfflineRtRgPass {
                        rt_pass: &resources.offline_rt_pass,
                        record_ctx,
                        render_scene: &ctx.render_scene,
                        single_frame_image,
                        single_frame_extent: single_frame_target.extent,
                        spp_idx: sample_state.spp_idx,
                        sample_jitter_px: sample_state.sample_jitter_px,
                        debug_channel,
                        sky_sampling_mode,
                        sky_brightness,
                        analytic_nee_enabled,
                    },
                )
                .add_pass(
                    format!("offline-accum-{ordinal}"),
                    AccumRgPass {
                        accum_pass: &resources.accum_pass,
                        record_ctx,
                        single_frame_image,
                        accum_image,
                        image_extent: accum_target.extent,
                        accum_frames: sample_state.accum_frames,
                    },
                );
        }

        Some(ModeHdrOutput {
            image: accum_image,
            extent: accum_target.extent,
            policy: PostProcessPolicy {
                apply_display_transform: self.settings.debug_channel.is_radiance(),
                update_auto_exposure: self.settings.debug_channel == PathTracingDebugChannel::Final,
                adaptation: ExposureAdaptation::InstantSnap,
            },
        })
    }

    fn resolve_debug_image(&self, frame_label: FrameLabel, id: &str) -> Option<ModeDebugSource> {
        let resources = self.resources.as_ref()?;
        let _ = self.render_world.tlas_ready();
        let (target, state) = match id {
            "offline-single-frame" => (resources.targets.single_frame_image(frame_label), RgImageState::GENERAL),
            "offline-accum" => (resources.targets.accum_image(), RgImageState::STORAGE_READ_WRITE_COMPUTE),
            _ => return None,
        };
        Some(ModeDebugSource { target, state })
    }

    fn on_frame_submitted(&mut self, _scene_submitted: bool) {
        if let Some(commit) = self.pending_commit.borrow_mut().take() {
            self.accum_state.finish_sample_batch(commit);
        }
        let pick_executed = self.pending_pick_executed.replace(false);
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.finish_submitted(pick_executed);
        }
    }

    fn debug_image_options(&self) -> &'static [DebugImageOption] {
        &OFFLINE_DEBUG_IMAGE_OPTIONS
    }

    fn build_header_status_ui(&self, ui: &imgui::Ui) {
        ui.text(format!("Offline Samples: {}", self.accum_state.sample_count()));
    }

    fn build_render_ui(&mut self, ui: &imgui::Ui) {
        ui.text("Sampling");
        ui.checkbox("Analytic NEE", &mut self.common_settings.analytic_nee_enabled);
        let mut ray_dispatch_count = self.settings.effective_ray_dispatch_count() as i32;
        if ui
            .slider_config(
                "Dispatches / Frame",
                OfflineRenderSettings::MIN_RAY_DISPATCH_COUNT as i32,
                OfflineRenderSettings::MAX_RAY_DISPATCH_COUNT as i32,
            )
            .display_format("%d")
            .build(&mut ray_dispatch_count)
        {
            self.settings.set_ray_dispatch_count(ray_dispatch_count as u32);
        }
    }

    fn build_sky_extra_ui(&mut self, ui: &imgui::Ui) {
        if let Some(_combo) = ui.begin_combo("Sky Sampling", self.common_settings.sky_sampling_mode.label()) {
            for mode in SkySamplingMode::ALL {
                if ui
                    .selectable_config(mode.label())
                    .selected(self.common_settings.sky_sampling_mode == mode)
                    .build()
                {
                    self.common_settings.sky_sampling_mode = mode;
                }
            }
        }
    }

    fn build_debug_ui(&mut self, ui: &imgui::Ui) {
        if let Some(_combo) = ui.begin_combo("PT Channel", self.settings.debug_channel.label()) {
            for channel in PathTracingDebugChannel::ALL {
                if !OfflineRenderSettings::supports_debug_channel(channel) {
                    continue;
                }
                if ui.selectable_config(channel.label()).selected(self.settings.debug_channel == channel).build() {
                    self.settings.debug_channel = channel;
                }
            }
        }
    }
}

pub struct OfflinePtModeFactory;

impl RenderModeFactory for OfflinePtModeFactory {
    fn descriptor(&self) -> RenderModeDescriptor {
        OFFLINE_PT_MODE_DESCRIPTOR
    }

    fn create(&self) -> Box<dyn RenderMode> {
        Box::new(OfflinePtRenderMode::default())
    }
}
