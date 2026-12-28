//! 离线渐进路径追踪渲染模式（构造即就绪）。

mod accum_state;
mod passes;
mod targets;

use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx, RenderPrepareCtx, RenderUpdateCtx, RenderView};
use truvis_world::GameWorld;

pub(crate) use self::accum_state::OfflineFrameCommit;
use self::accum_state::{OfflineAccumSignature, OfflineAccumState};
use self::passes::accum::{AccumPass, AccumRgPass};
use self::passes::offline_rt::{OfflineRtPass, OfflineRtRgPass};
use self::targets::OfflineTargets;
use crate::modes::{
    ExposureAdaptation, ModeDebugSource, ModeFrameCommit, ModeFrameOutput, ModeHdrOutput, PostProcessPolicy,
};
use crate::picking::RayQueryPicker;
use crate::post_process::image_clear::{ImageClearPass, ImageClearRgPass};
use crate::settings::{OfflineRenderSettings, PathTracingCommonSettings, PathTracingDebugChannel};

pub(crate) const OFFLINE_DEBUG_IMAGE_OPTIONS: &[DebugImageOption] = &[
    DebugImageOption::new("offline-single-frame", "Offline Single Frame"),
    DebugImageOption::new("offline-accum", "Offline Accum"),
];

pub(crate) struct OfflinePtMode {
    accum_state: OfflineAccumState,
    offline_rt_pass: OfflineRtPass,
    image_clear_pass: ImageClearPass,
    accum_pass: AccumPass,
    picker: RayQueryPicker,
    targets: OfflineTargets,
}

impl OfflinePtMode {
    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>) -> Self {
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        let global_sets = ctx.bindings.global_descriptor_sets();
        Self {
            accum_state: OfflineAccumState::default(),
            offline_rt_pass: OfflineRtPass::new(ctx.gfx, global_sets),
            image_clear_pass: ImageClearPass::new(ctx.gfx, global_sets),
            accum_pass: AccumPass::new(ctx.gfx, global_sets),
            picker: RayQueryPicker::new(ctx.gfx, global_sets),
            targets: OfflineTargets::new(ctx.gfx, ctx.images, ctx.frame_state(), ctx.frame_timing.frame_id()),
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        self.targets.rebuild(ctx.gfx, ctx.images, ctx.frame_state(), ctx.frame_timing.frame_id());
        self.accum_state.reset();
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.picker.destroy(gfx);
        self.offline_rt_pass.destroy(gfx);
        self.image_clear_pass.destroy(gfx);
        self.accum_pass.destroy(gfx);
        self.targets.destroy(gfx, images, DestroyReason::Shutdown);
    }

    pub(crate) fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>) -> bool {
        ctx.set_render_extent(ctx.swapchain_extent);
        false
    }

    pub(crate) fn prepare_world(&mut self, ctx: &RenderPrepareCtx<'_>) {
        self.picker.upload_pending(ctx.gfx, ctx.frame_timing.frame_label());
    }

    pub(crate) fn queue_pick_queries(&mut self, frame_id: u64, queries: &[PickQuery]) {
        self.picker.queue_queries(frame_id, queries);
    }

    pub(crate) fn collect_completed_picks(
        &mut self,
        gfx: &Gfx,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick> {
        self.picker.harvest(gfx, completed_frame_id, world, base_scene)
    }

    pub(crate) fn prepare_frame(
        &mut self,
        frame: &RenderFrameCtx<'_>,
        main_view: &RenderView,
        settings: &OfflineRenderSettings,
        common: &PathTracingCommonSettings,
    ) {
        let frame_label = frame.frame_timing.frame_label();
        self.accum_state.update_signature(OfflineAccumSignature {
            view: main_view.accum_signature(),
            scene: frame.base_scene.accum_signature(frame_label),
            settings: settings.accum_signature(common),
        });
    }

    pub(crate) fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &'a RenderFrameCtx<'a>,
        settings: &OfflineRenderSettings,
        common: &PathTracingCommonSettings,
    ) -> ModeFrameOutput {
        let frame_label = frame.frame_timing.frame_label();
        let has_tlas = frame.base_scene.tlas_handle(frame_label).is_some();

        let single_frame_target = self.targets.single_frame_image(frame_label);
        let single_frame_image = graph.import_image(
            "offline-single-frame",
            single_frame_target.image,
            Some(single_frame_target.view),
            single_frame_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let accum_target = self.targets.accum_image();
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
        graph.export_image(accum_image, RgImageState::STORAGE_READ_WRITE_COMPUTE, None);

        if !has_tlas {
            let commit = OfflineFrameCommit::reset(self.accum_state.sample_count());
            graph
                .add_pass(
                    "offline-clear-single-frame",
                    ImageClearRgPass {
                        clear_pass: &self.image_clear_pass,
                        frame: *frame,
                        dst_image: single_frame_image,
                        image_extent: single_frame_target.extent,
                        clear_color: glam::Vec4::ZERO,
                    },
                )
                .add_pass(
                    "offline-clear-accum",
                    ImageClearRgPass {
                        clear_pass: &self.image_clear_pass,
                        frame: *frame,
                        dst_image: accum_image,
                        image_extent: accum_target.extent,
                        clear_color: glam::Vec4::ZERO,
                    },
                );
            return ModeFrameOutput {
                hdr: None,
                commit: ModeFrameCommit::OfflinePt {
                    commit,
                    pick_executed: false,
                },
            };
        }

        let pick_executed = self.picker.contribute_pass(graph, frame);
        let (sample_states, commit) = self.accum_state.prepare_sample_batch(settings.effective_ray_dispatch_count());

        let debug_channel = settings.debug_channel.shader_channel();
        let sky_sampling_mode = common.sky_sampling_mode.shader_mode();
        let sky_brightness = frame.base_scene.sky_brightness();
        let analytic_nee_enabled = common.analytic_nee_enabled;

        for (dispatch_idx, sample_state) in sample_states.into_iter().enumerate() {
            let ordinal = dispatch_idx + 1;
            graph
                .add_pass(
                    format!("offline-ray-tracing-{ordinal}"),
                    OfflineRtRgPass {
                        rt_pass: &self.offline_rt_pass,
                        frame: *frame,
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
                        accum_pass: &self.accum_pass,
                        frame: *frame,
                        single_frame_image,
                        accum_image,
                        image_extent: accum_target.extent,
                        accum_frames: sample_state.accum_frames,
                    },
                );
        }

        ModeFrameOutput {
            hdr: Some(ModeHdrOutput {
                image: accum_image,
                extent: accum_target.extent,
                policy: PostProcessPolicy {
                    apply_display_transform: settings.debug_channel.is_radiance(),
                    update_auto_exposure: settings.debug_channel == PathTracingDebugChannel::Final,
                    adaptation: ExposureAdaptation::InstantSnap,
                },
            }),
            commit: ModeFrameCommit::OfflinePt { commit, pick_executed },
        }
    }

    pub(crate) fn resolve_debug_image(&self, frame_label: FrameLabel, id: &str) -> Option<ModeDebugSource> {
        let (target, state) = match id {
            "offline-single-frame" => (self.targets.single_frame_image(frame_label), RgImageState::GENERAL),
            "offline-accum" => (self.targets.accum_image(), RgImageState::STORAGE_READ_WRITE_COMPUTE),
            _ => return None,
        };
        Some(ModeDebugSource { target, state })
    }

    pub(crate) fn on_frame_submitted(&mut self, commit: OfflineFrameCommit, pick_executed: bool) {
        self.accum_state.finish_sample_batch(commit);
        self.picker.finish_submitted(pick_executed);
    }

    pub(crate) fn build_header_status_ui(&self, ui: &imgui::Ui) {
        ui.text(format!("Offline Samples: {}", self.accum_state.sample_count()));
    }
}
