//! 实时光追渲染模式（构造即就绪）。

mod history;
mod pass;
mod targets;

use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderPrepareCtx, RenderUpdateCtx, RenderView};
use truvis_renderer_shader_binding::gpu::renderer::render_passes::realtime_rt::{
    DLSS_MOTION_VECTOR_INVALID_VALUE, RR_FAR_HIT_DISTANCE,
};
use truvis_world::GameWorld;

pub(crate) use self::history::RealtimeFrameCommit;
use self::pass::{RealtimeRtPass, RealtimeRtRgPass};
use self::targets::{RtTargets, SharcTargets};
use crate::dlss::{Dlss, DlssFeature, DlssFrame, DlssInputs, DlssRrGuides, SL_INPUT_READ};
use crate::modes::{
    ExposureAdaptation, ModeDebugSource, ModeFrameCommit, ModeFrameOutput, ModeHdrOutput, PostProcessPolicy,
};
use crate::picking::RayQueryPicker;
use crate::post_process::image_clear::{ImageClearPass, ImageClearRgPass};
use crate::settings::{DlssOptions, PathTracingCommonSettings, PathTracingDebugChannel, RealtimeRenderSettings};

pub(crate) const RT_DEBUG_IMAGE_OPTIONS: &[DebugImageOption] = &[
    DebugImageOption::new("single-frame-rt", "Single Frame RT"),
    DebugImageOption::new("dlss-output", "DLSS Output"),
    DebugImageOption::new("dlss-depth", "DLSS Depth"),
    DebugImageOption::new("dlss-motion-vectors", "DLSS Motion Vectors"),
    DebugImageOption::new("dlss-rr-diffuse-albedo", "DLSS RR Diffuse Albedo"),
    DebugImageOption::new("dlss-rr-specular-albedo", "DLSS RR Specular Albedo"),
    DebugImageOption::new("dlss-rr-specular-hit-distance", "DLSS RR Specular Hit Distance"),
    DebugImageOption::new("gbuffer-a", "GBuffer-A"),
    DebugImageOption::new("gbuffer-b", "GBuffer-B"),
    DebugImageOption::new("gbuffer-c", "GBuffer-C"),
];

pub(crate) struct RealtimeRtMode {
    dlss: Dlss,
    current_dlss_frame: Option<DlssFrame>,
    image_clear_pass: ImageClearPass,
    realtime_rt_pass: RealtimeRtPass,
    picker: RayQueryPicker,
    targets: RtTargets,
    sharc_targets: SharcTargets,
    last_frame: Option<RealtimeFrameCommit>,
    tlas_ready: bool,
}

impl RealtimeRtMode {
    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>, dlss_options: DlssOptions) -> Self {
        // 先初始化 DLSS 以确定 optimal render_extent，再创建低分辨率 RT / GBuffer 目标。
        let dlss = Dlss::new(ctx, dlss_options, DLSS_MOTION_VECTOR_INVALID_VALUE)
            .expect("DLSS init configuration failed");
        let global_sets = ctx.bindings.global_descriptor_sets();
        let sharc_targets = SharcTargets::new(ctx.gfx);
        let realtime_rt_pass = RealtimeRtPass::new(
            ctx.gfx,
            global_sets,
            sharc_targets.hash_entries_buffer(),
            sharc_targets.accumulation_buffer(),
            sharc_targets.resolved_buffer(),
            sharc_targets.resolve_hash_entries_buffer(),
            sharc_targets.resolve_history_buffer(),
        );
        let image_clear_pass = ImageClearPass::new(ctx.gfx, global_sets);
        let picker = RayQueryPicker::new(ctx.gfx, global_sets);
        let targets = RtTargets::new(ctx.gfx, ctx.images, ctx.frame_state(), ctx.frame_timing.frame_id());

        Self {
            dlss,
            current_dlss_frame: None,
            image_clear_pass,
            realtime_rt_pass,
            picker,
            targets,
            sharc_targets,
            last_frame: None,
            tlas_ready: false,
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        self.dlss.resize(ctx).expect("DLSS resize configuration failed");
        self.targets.rebuild(ctx.gfx, ctx.images, ctx.frame_state(), ctx.frame_timing.frame_id());
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.current_dlss_frame = None;
        // 先释放可能引用渲染图像的 Streamline feature，再销毁本模式全部 GPU 资源。
        self.dlss.destroy(gfx, images).expect("DLSS shutdown resource release failed");
        self.picker.destroy(gfx);
        self.image_clear_pass.destroy(gfx);
        self.realtime_rt_pass.destroy(gfx);
        self.targets.destroy(gfx, images, DestroyReason::Shutdown);
        self.sharc_targets.destroy(gfx, DestroyReason::Shutdown);
    }

    pub(crate) fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>, dlss_options: DlssOptions) -> bool {
        self.dlss.update(ctx, dlss_options).expect("DLSS update configuration failed")
    }

    pub(crate) fn frame_input(&mut self, main_view: RenderView, frame_state: FrameRenderState) -> RenderFrameInput {
        self.dlss.frame_input(main_view, frame_state).expect("DLSS frame input configuration failed")
    }

    pub(crate) fn prepare_world(&mut self, ctx: &RenderPrepareCtx<'_>) {
        if ctx.history_invalidated {
            self.dlss.reset();
        }
        let frame_label = ctx.frame_timing.frame_label();
        self.tlas_ready = ctx.base_scene.tlas_handle(frame_label).is_some();
        self.picker.upload_pending(ctx.gfx, frame_label);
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

    pub(crate) fn prepare_frame(&mut self, frame: &RenderFrameCtx<'_>) {
        let frame_label = frame.frame_timing.frame_label();
        let dlss_frame = self.dlss.prepare_frame(frame.frame_timing.frame_id(), frame_label);
        if frame.base_scene.tlas_handle(frame_label).is_some() {
            // 在构建 main graph 前登记可能创建的 feature，避免 graph 执行期间对 self 可变借用。
            self.dlss.begin_recording(dlss_frame.feature);
        }
        self.current_dlss_frame = Some(dlss_frame);
    }

    pub(crate) fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &'a RenderFrameCtx<'a>,
        settings: &RealtimeRenderSettings,
        common: &PathTracingCommonSettings,
    ) -> ModeFrameOutput {
        let dlss_frame = self.current_dlss_frame.expect("DLSS frame must be prepared before graph build");
        let frame_label = frame.frame_timing.frame_label();
        let has_tlas = frame.base_scene.tlas_handle(frame_label).is_some();
        let commit = RealtimeFrameCommit::new(settings, common, has_tlas);
        let sharc_reset = commit.sharc_reset(self.last_frame.as_ref());

        let import = |graph: &mut RenderGraphBuilder<'a>, name: &'static str, target: renderer_kit::targets::ImageTarget| {
            graph.import_image(name, target.image, Some(target.view), target.format, RgImageState::UNDEFINED_TOP, None)
        };

        let single_frame_target = self.targets.single_frame_rt(frame_label);
        let single_frame_image = import(graph, "single-frame-image", single_frame_target);
        let gbuffer_a = import(graph, "gbuffer-a", self.targets.gbuffer_a(frame_label));
        let gbuffer_b = import(graph, "gbuffer-b", self.targets.gbuffer_b(frame_label));
        let gbuffer_c = import(graph, "gbuffer-c", self.targets.gbuffer_c(frame_label));
        let depth = import(graph, "dlss-depth", self.targets.depth(frame_label));
        let motion_vectors = import(graph, "dlss-motion-vectors", self.targets.motion_vectors(frame_label));
        let rr_diffuse_albedo = import(graph, "dlss-rr-diffuse-albedo", self.targets.rr_diffuse_albedo(frame_label));
        let rr_specular_albedo = import(graph, "dlss-rr-specular-albedo", self.targets.rr_specular_albedo(frame_label));
        let rr_specular_hit_distance =
            import(graph, "dlss-rr-specular-hit-distance", self.targets.rr_specular_hit_distance(frame_label));

        if !has_tlas {
            for (image, extent, name, clear_color) in [
                (single_frame_image, single_frame_target.extent, "rt-clear-source", glam::Vec4::ZERO),
                (
                    rr_specular_hit_distance,
                    frame.frame_state.render_extent,
                    "rt-clear-hit-distance",
                    glam::Vec4::splat(RR_FAR_HIT_DISTANCE),
                ),
            ] {
                graph.add_pass(
                    name,
                    ImageClearRgPass {
                        clear_pass: &self.image_clear_pass,
                        frame: *frame,
                        dst_image: image,
                        image_extent: extent,
                        clear_color,
                    },
                );
            }
            return ModeFrameOutput {
                hdr: None,
                commit: ModeFrameCommit::RealtimeRt {
                    commit,
                    dlss_feature: None,
                    pick_executed: false,
                },
            };
        }

        let pick_executed = self.picker.contribute_pass(graph, frame);
        graph.add_pass(
            "realtime-ray-tracing",
            RealtimeRtRgPass {
                rt_pass: &self.realtime_rt_pass,
                frame: *frame,
                single_frame_image,
                single_frame_extent: frame.frame_state.render_extent,
                debug_channel: settings.debug_channel.shader_channel(),
                sky_sampling_mode: common.sky_sampling_mode.shader_mode(),
                sky_brightness: frame.base_scene.sky_brightness(),
                analytic_nee_enabled: common.analytic_nee_enabled,
                sharc_mode: settings.sharc_mode.shader_mode(),
                sharc_capacity: self.sharc_targets.capacity(),
                sharc_scene_scale: settings.sharc_scene_scale,
                sharc_reset,
                gbuffer_a,
                gbuffer_b,
                gbuffer_c,
                depth,
                motion_vectors,
                rr_diffuse_albedo,
                rr_specular_albedo,
                rr_specular_hit_distance,
            },
        );

        let (source, source_extent, dlss_feature) = match dlss_frame.add_pass(
            graph,
            frame.gfx,
            DlssInputs {
                color: single_frame_image,
                depth,
                motion_vectors,
                rr: DlssRrGuides {
                    diffuse_albedo: rr_diffuse_albedo,
                    specular_albedo: rr_specular_albedo,
                    normal_roughness: gbuffer_a,
                    specular_hit_distance: rr_specular_hit_distance,
                },
            },
        ) {
            Some((img, ext, feature)) => (img, ext, Some(feature)),
            None => (single_frame_image, frame.frame_state.render_extent, None),
        };

        ModeFrameOutput {
            hdr: Some(ModeHdrOutput {
                image: source,
                extent: source_extent,
                policy: PostProcessPolicy {
                    apply_display_transform: settings.debug_channel.is_radiance(),
                    update_auto_exposure: settings.debug_channel == PathTracingDebugChannel::Final,
                    adaptation: ExposureAdaptation::TemporalSmooth,
                },
            }),
            commit: ModeFrameCommit::RealtimeRt {
                commit,
                dlss_feature,
                pick_executed,
            },
        }
    }

    pub(crate) fn resolve_debug_image(
        &self,
        frame_label: FrameLabel,
        id: &str,
        dlss_feature: Option<DlssFeature>,
    ) -> Option<ModeDebugSource> {
        if !self.tlas_ready && !matches!(id, "single-frame-rt" | "dlss-rr-specular-hit-distance") {
            return None;
        }
        let sl_input_state = if dlss_feature.is_some() { SL_INPUT_READ } else { RgImageState::GENERAL };
        let rr_input_state = if dlss_feature == Some(DlssFeature::RayReconstruction) {
            SL_INPUT_READ
        } else {
            RgImageState::GENERAL
        };

        let (target, state) = match id {
            "single-frame-rt" => (self.targets.single_frame_rt(frame_label), sl_input_state),
            "dlss-output" => {
                if dlss_feature.is_none() {
                    return None;
                }
                (self.dlss.output_target(frame_label), RgImageState::GENERAL)
            }
            "dlss-depth" => (self.targets.depth(frame_label), sl_input_state),
            "dlss-motion-vectors" => (self.targets.motion_vectors(frame_label), sl_input_state),
            "dlss-rr-diffuse-albedo" => (self.targets.rr_diffuse_albedo(frame_label), rr_input_state),
            "dlss-rr-specular-albedo" => (self.targets.rr_specular_albedo(frame_label), rr_input_state),
            "dlss-rr-specular-hit-distance" => (self.targets.rr_specular_hit_distance(frame_label), rr_input_state),
            "gbuffer-a" => (self.targets.gbuffer_a(frame_label), rr_input_state),
            "gbuffer-b" => (self.targets.gbuffer_b(frame_label), RgImageState::GENERAL),
            "gbuffer-c" => (self.targets.gbuffer_c(frame_label), RgImageState::GENERAL),
            _ => return None,
        };
        Some(ModeDebugSource { target, state })
    }

    pub(crate) fn on_frame_submitted(
        &mut self,
        scene_submitted: bool,
        commit: RealtimeFrameCommit,
        dlss_evaluated: bool,
        pick_executed: bool,
    ) {
        self.last_frame = Some(commit);
        self.picker.finish_submitted(pick_executed);
        self.current_dlss_frame = None;
        self.dlss.finish_rendered_frame(scene_submitted, dlss_evaluated);
    }
}
