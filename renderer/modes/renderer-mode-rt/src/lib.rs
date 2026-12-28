//! 实时光追渲染模式 crate。
//!
//! 向底座声明全部四项能力（`gpu_scene`, `tlas`, `instance_motion_history`, `sky_importance_distribution`），
//! 内部内聚 `RtRenderWorld`、SHARC 世界空间缓存、`Dlss` SR/RR、GBuffer 与 `RayQueryPicker`。

mod gbuffer;
mod history;
mod pass;
mod render_world;
mod settings;
mod targets;

use std::cell::{Cell, RefCell};
use std::env;

use renderer_common::picking::RayQueryPicker;
use renderer_common::post_process::image_clear::{ImageClearPass, ImageClearRgPass};
use renderer_common::{
    ExposureAdaptation, ModeDebugSource, ModeHdrOutput, PathTracingCommonSettings, PathTracingDebugChannel,
    PostProcessPolicy, RenderMode, RenderModeDescriptor, RenderModeFactory, RenderModeId, SkySamplingMode,
};
use renderer_dlss::{Dlss, DlssFrame, DlssInputs, DlssOptions, DlssRrGuides, DlssSrMode};
use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use renderer_kit::subsystem::SubsystemRenderCtx;
use renderer_kit::targets::ImageTarget;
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
use truvis_renderer_shader_binding::gpu::renderer::render_passes::realtime_rt::{
    DLSS_MOTION_VECTOR_INVALID_VALUE, RR_FAR_HIT_DISTANCE,
};
use truvis_utils::ConfigUtils;
use truvis_world::GameWorld;

use self::gbuffer::GBuffer;
use self::history::RealtimeFrameCommit;
use self::pass::{RealtimeRtPass, RealtimeRtRgPass};
use self::render_world::RtRenderWorld;
pub use self::settings::{RealtimeRenderSettings, RtSharcMode};
use self::targets::{DlssRrInputTargets, DlssSrInputTargets, RtWorkingTargets, SharcTargets};

pub const REALTIME_RT_MODE_DESCRIPTOR: RenderModeDescriptor = RenderModeDescriptor {
    id: RenderModeId("realtime-rt"),
    display_name: "Realtime Ray Tracing",
    aliases: &["realtime-rt", "realtime", "rt", "real"],
    capabilities: BaseCapabilities {
        gpu_scene: true,
        tlas: true,
        instance_motion_history: true,
        sky_importance_distribution: true,
    },
};

const RT_DEBUG_IMAGE_OPTIONS: [DebugImageOption; 10] = [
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

struct RealtimeResources {
    image_clear_pass: ImageClearPass,
    realtime_rt_pass: RealtimeRtPass,
    picker: RayQueryPicker,
    gbuffer: GBuffer,
    rt_targets: RtWorkingTargets,
    sharc_targets: SharcTargets,
    dlss_sr_inputs: DlssSrInputTargets,
    dlss_rr_inputs: DlssRrInputTargets,
}

impl RealtimeResources {
    fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self {
        let global_sets = ctx.shader_binding_system.global_descriptor_sets();
        let sharc_targets = SharcTargets::new(ctx.resource_ctx, ctx.immediate_ctx);
        let realtime_rt_pass = RealtimeRtPass::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.device_info_ctx,
            global_sets,
            sharc_targets.hash_entries_buffer(),
            sharc_targets.accumulation_buffer(),
            sharc_targets.resolved_buffer(),
            sharc_targets.resolve_hash_entries_buffer(),
            sharc_targets.resolve_history_buffer(),
        );
        let image_clear_pass = ImageClearPass::new(ctx.device_ctx, global_sets);
        let picker = RayQueryPicker::new(ctx.resource_ctx, ctx.device_ctx, global_sets);

        let target_frame_state = *ctx.frame_state;
        let frame_id = ctx.frame_timing.frame_id();
        let rt_targets = RtWorkingTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        let dlss_sr_inputs = DlssSrInputTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        let dlss_rr_inputs = DlssRrInputTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        let gbuffer = GBuffer::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            target_frame_state.render_extent,
            frame_id,
        );

        Self {
            image_clear_pass,
            realtime_rt_pass,
            picker,
            gbuffer,
            rt_targets,
            sharc_targets,
            dlss_sr_inputs,
            dlss_rr_inputs,
        }
    }

    fn rebuild(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        let target_frame_state = *ctx.frame_state;
        let frame_id = ctx.frame_timing.frame_id();
        self.rt_targets.rebuild(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        self.dlss_sr_inputs.rebuild(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        self.dlss_rr_inputs.rebuild(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            frame_id,
        );
        self.gbuffer.rebuild(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            target_frame_state.render_extent,
            frame_id,
        );
    }

    fn destroy(mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.picker.destroy(ctx.resource_ctx, ctx.device_ctx);
        self.image_clear_pass.destroy(ctx.device_ctx);
        self.realtime_rt_pass.destroy(ctx.resource_ctx, ctx.device_ctx);
        self.gbuffer.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            truvis_gfx::resources::lifecycle::DestroyReason::Shutdown,
        );
        self.rt_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            truvis_gfx::resources::lifecycle::DestroyReason::Shutdown,
        );
        self.sharc_targets.destroy(ctx.resource_ctx, truvis_gfx::resources::lifecycle::DestroyReason::Shutdown);
        self.dlss_sr_inputs.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            truvis_gfx::resources::lifecycle::DestroyReason::Shutdown,
        );
        self.dlss_rr_inputs.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            truvis_gfx::resources::lifecycle::DestroyReason::Shutdown,
        );
    }
}

pub struct RealtimeRtRenderMode {
    settings: RealtimeRenderSettings,
    common_settings: PathTracingCommonSettings,
    render_world: RtRenderWorld,
    dlss: RefCell<Dlss>,
    current_dlss_frame: Option<DlssFrame>,
    resources: Option<RealtimeResources>,
    last_frame: Option<RealtimeFrameCommit>,
    pending_commit: RefCell<Option<RealtimeFrameCommit>>,
    pending_pick_executed: Cell<bool>,
}

impl Default for RealtimeRtRenderMode {
    fn default() -> Self {
        Self {
            settings: RealtimeRenderSettings::default(),
            common_settings: PathTracingCommonSettings::default(),
            render_world: RtRenderWorld::default(),
            dlss: RefCell::new(Dlss::new(DLSS_MOTION_VECTOR_INVALID_VALUE)),
            current_dlss_frame: None,
            resources: None,
            last_frame: None,
            pending_commit: RefCell::new(None),
            pending_pick_executed: Cell::new(false),
        }
    }
}

impl RealtimeRtRenderMode {
    fn initial_dlss_options() -> DlssOptions {
        let mut options = DlssOptions::default();
        if let Some(mode) = env::var("TRUVIS_DLSS_SR_MODE").ok().as_deref().and_then(DlssSrMode::from_config_value) {
            options.dlss_sr_mode = mode;
        }
        if let Some(enabled) = env::var("TRUVIS_DLSS_RR").ok().as_deref().and_then(ConfigUtils::parse_bool_env) {
            options.dlss_rr_enabled = enabled;
        }
        options
    }
}

impl RenderMode for RealtimeRtRenderMode {
    fn descriptor(&self) -> RenderModeDescriptor {
        REALTIME_RT_MODE_DESCRIPTOR
    }

    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>) {
        // 先初始化 DLSS 以得出 optimal render_extent，再创建低分辨率 RT / GBuffer 目标。
        self.dlss
            .borrow_mut()
            .init(ctx, Self::initial_dlss_options(), true)
            .expect("DLSS init configuration failed");
        self.resources = Some(RealtimeResources::new(ctx));
        self.last_frame = None;
        self.current_dlss_frame = None;
    }

    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        self.dlss.borrow_mut().resize(ctx).expect("DLSS resize configuration failed");
        if let Some(resources) = self.resources.as_mut() {
            resources.rebuild(ctx);
        }
    }

    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.current_dlss_frame = None;
        // 先释放可能引用渲染图像的 Streamline feature，再销毁本模式全部 GPU 资源。
        self.dlss.borrow_mut().shutdown(ctx).expect("DLSS shutdown resource release failed");
        if let Some(resources) = self.resources.take() {
            resources.destroy(ctx);
        }
    }

    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx<'_>) -> bool {
        self.settings.normalize();
        self.dlss.borrow_mut().update(ctx, true).expect("DLSS update configuration failed")
    }

    fn frame_input(&mut self, main_view: RenderView, frame_state: &FrameRenderState) -> RenderFrameInput {
        self.dlss
            .borrow_mut()
            .frame_input(main_view, frame_state)
            .expect("DLSS frame input configuration failed")
    }

    fn prepare_world(&mut self, ctx: &mut RenderRuntimePrepareCtx<'_>) {
        if ctx.history_invalidated {
            self.dlss.borrow_mut().reset();
        }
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

    fn prepare_frame(&mut self, ctx: &RenderRuntimeRenderCtx<'_>, _main_view: &RenderView) {
        self.current_dlss_frame = Some(self.dlss.borrow().frame(ctx.record_ctx.frame_timing));
    }

    fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
    ) -> Option<ModeHdrOutput> {
        let resources = self.resources.as_ref().expect("RealtimeRtRenderMode not initialized");
        let dlss_frame = self.current_dlss_frame.as_ref().expect("DLSS frame must be prepared before graph build");
        let record_ctx = ctx.record_ctx;
        let frame_label = record_ctx.frame_timing.frame_label();

        let has_tlas = ctx.render_scene.tlas_handle(frame_label).is_some();
        let commit = RealtimeFrameCommit::new(&self.settings, &self.common_settings, has_tlas);
        let sharc_reset = commit.sharc_reset(self.last_frame.as_ref());
        *self.pending_commit.borrow_mut() = Some(commit);

        let single_frame_target = resources.rt_targets.single_frame_rt(frame_label);
        let single_frame_image = graph.import_image(
            "single-frame-image",
            single_frame_target.image,
            Some(single_frame_target.view),
            single_frame_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let gbuffer = &resources.gbuffer;
        let (ga_img, ga_view) = gbuffer.a_handle(frame_label);
        let gbuffer_a = graph.import_image("gbuffer-a", ga_img, Some(ga_view), GBuffer::A_FORMAT, RgImageState::UNDEFINED_TOP, None);
        let (gb_img, gb_view) = gbuffer.b_handle(frame_label);
        let gbuffer_b = graph.import_image("gbuffer-b", gb_img, Some(gb_view), GBuffer::B_FORMAT, RgImageState::UNDEFINED_TOP, None);
        let (gc_img, gc_view) = gbuffer.c_handle(frame_label);
        let gbuffer_c = graph.import_image("gbuffer-c", gc_img, Some(gc_view), GBuffer::C_FORMAT, RgImageState::UNDEFINED_TOP, None);

        let depth_t = resources.dlss_sr_inputs.depth(frame_label);
        let depth = graph.import_image("dlss-depth", depth_t.image, Some(depth_t.view), depth_t.format, RgImageState::UNDEFINED_TOP, None);
        let mvec_t = resources.dlss_sr_inputs.motion_vectors(frame_label);
        let motion_vectors =
            graph.import_image("dlss-motion-vectors", mvec_t.image, Some(mvec_t.view), mvec_t.format, RgImageState::UNDEFINED_TOP, None);

        let diff_t = resources.dlss_rr_inputs.diffuse_albedo(frame_label);
        let rr_diffuse_albedo =
            graph.import_image("dlss-rr-diffuse-albedo", diff_t.image, Some(diff_t.view), diff_t.format, RgImageState::UNDEFINED_TOP, None);
        let spec_t = resources.dlss_rr_inputs.specular_albedo(frame_label);
        let rr_specular_albedo =
            graph.import_image("dlss-rr-specular-albedo", spec_t.image, Some(spec_t.view), spec_t.format, RgImageState::UNDEFINED_TOP, None);
        let hit_t = resources.dlss_rr_inputs.specular_hit_distance(frame_label);
        let rr_specular_hit_distance = graph.import_image(
            "dlss-rr-specular-hit-distance",
            hit_t.image,
            Some(hit_t.view),
            hit_t.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        if !has_tlas {
            self.pending_pick_executed.set(false);
            for (image, extent, name, clear_color) in [
                (single_frame_image, single_frame_target.extent, "rt-clear-source", glam::Vec4::ZERO),
                (
                    rr_specular_hit_distance,
                    record_ctx.frame_state.render_extent,
                    "rt-clear-hit-distance",
                    glam::Vec4::splat(RR_FAR_HIT_DISTANCE),
                ),
            ] {
                graph.add_pass(
                    name,
                    ImageClearRgPass {
                        clear_pass: &resources.image_clear_pass,
                        record_ctx,
                        dst_image: image,
                        image_extent: extent,
                        clear_color,
                    },
                );
            }
            return None;
        }

        let pick_executed = resources.picker.contribute_pass(graph, record_ctx, &ctx.render_scene);
        self.pending_pick_executed.set(pick_executed);

        graph.add_pass(
            "realtime-ray-tracing",
            RealtimeRtRgPass {
                rt_pass: &resources.realtime_rt_pass,
                record_ctx,
                render_scene: &ctx.render_scene,
                single_frame_image,
                single_frame_extent: record_ctx.frame_state.render_extent,
                debug_channel: self.settings.debug_channel.shader_channel(),
                sky_sampling_mode: self.common_settings.sky_sampling_mode.shader_mode(),
                sky_brightness: ctx.render_scene.sky_brightness(frame_label),
                analytic_nee_enabled: self.common_settings.analytic_nee_enabled,
                sharc_mode: self.settings.sharc_mode.shader_mode(),
                sharc_capacity: resources.sharc_targets.capacity(),
                sharc_scene_scale: self.settings.sharc_scene_scale,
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

        let (source, source_extent) = dlss_frame
            .add_pass(
                graph,
                ctx.resource_ctx,
                DlssInputs {
                    color: single_frame_image,
                    depth,
                    motion_vectors,
                    rr: Some(DlssRrGuides {
                        diffuse_albedo: rr_diffuse_albedo,
                        specular_albedo: rr_specular_albedo,
                        normal_roughness: gbuffer_a,
                        specular_hit_distance: rr_specular_hit_distance,
                    }),
                },
            )
            .unwrap_or((single_frame_image, record_ctx.frame_state.render_extent));

        Some(ModeHdrOutput {
            image: source,
            extent: source_extent,
            policy: PostProcessPolicy {
                apply_display_transform: self.settings.debug_channel.is_radiance(),
                update_auto_exposure: self.settings.debug_channel == PathTracingDebugChannel::Final,
                adaptation: ExposureAdaptation::TemporalSmooth,
            },
        })
    }

    fn before_main_graph_execute(&self) {
        if let Some(dlss_frame) = self.current_dlss_frame.as_ref() {
            self.dlss.borrow_mut().begin_recording(dlss_frame);
        }
    }

    fn resolve_debug_image(&self, frame_label: FrameLabel, id: &str) -> Option<ModeDebugSource> {
        let resources = self.resources.as_ref()?;
        let dlss = self.current_dlss_frame.as_ref()?;
        let has_tlas = self.render_world.tlas_ready();
        if !has_tlas && !matches!(id, "single-frame-rt" | "dlss-rr-specular-hit-distance") {
            return None;
        }
        let sl_input_state = dlss.input_state(RgImageState::GENERAL);
        let rr_input_state = dlss.rr_guide_state(RgImageState::GENERAL);
        let gbuffer = &resources.gbuffer;

        let (target, state) = match id {
            "single-frame-rt" => (resources.rt_targets.single_frame_rt(frame_label), sl_input_state),
            "dlss-output" => dlss.preview_output()?,
            "dlss-depth" => (resources.dlss_sr_inputs.depth(frame_label), sl_input_state),
            "dlss-motion-vectors" => (resources.dlss_sr_inputs.motion_vectors(frame_label), sl_input_state),
            "dlss-rr-diffuse-albedo" => (resources.dlss_rr_inputs.diffuse_albedo(frame_label), rr_input_state),
            "dlss-rr-specular-albedo" => (resources.dlss_rr_inputs.specular_albedo(frame_label), rr_input_state),
            "dlss-rr-specular-hit-distance" => {
                (resources.dlss_rr_inputs.specular_hit_distance(frame_label), rr_input_state)
            }
            "gbuffer-a" => {
                let (image, view) = gbuffer.a_handle(frame_label);
                (
                    ImageTarget {
                        image,
                        view,
                        format: GBuffer::A_FORMAT,
                        extent: gbuffer.extent(),
                    },
                    rr_input_state,
                )
            }
            "gbuffer-b" => {
                let (image, view) = gbuffer.b_handle(frame_label);
                (
                    ImageTarget {
                        image,
                        view,
                        format: GBuffer::B_FORMAT,
                        extent: gbuffer.extent(),
                    },
                    RgImageState::GENERAL,
                )
            }
            "gbuffer-c" => {
                let (image, view) = gbuffer.c_handle(frame_label);
                (
                    ImageTarget {
                        image,
                        view,
                        format: GBuffer::C_FORMAT,
                        extent: gbuffer.extent(),
                    },
                    RgImageState::GENERAL,
                )
            }
            _ => return None,
        };
        Some(ModeDebugSource { target, state })
    }

    fn on_frame_submitted(&mut self, scene_submitted: bool) {
        if let Some(commit) = self.pending_commit.borrow_mut().take() {
            self.last_frame = Some(commit);
        }
        let pick_executed = self.pending_pick_executed.replace(false);
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.finish_submitted(pick_executed);
        }
        if let Some(dlss_frame) = self.current_dlss_frame.take() {
            self.dlss.borrow_mut().finish_rendered_frame(scene_submitted, dlss_frame);
        }
    }

    fn debug_image_options(&self) -> &'static [DebugImageOption] {
        &RT_DEBUG_IMAGE_OPTIONS
    }

    fn build_render_ui(&mut self, ui: &imgui::Ui) {
        ui.text("Sampling");
        ui.checkbox("Analytic NEE", &mut self.common_settings.analytic_nee_enabled);
        ui.separator();
        ui.text("SHARC World Cache");
        if let Some(_combo) = ui.begin_combo("SHARC", self.settings.sharc_mode.label()) {
            for mode in RtSharcMode::ALL {
                if ui.selectable_config(mode.label()).selected(self.settings.sharc_mode == mode).build() {
                    self.settings.sharc_mode = mode;
                }
            }
        }
        ui.slider_config("SHARC scene scale", 1.0_f32, 500.0_f32)
            .display_format("%.1f")
            .build(&mut self.settings.sharc_scene_scale);
        ui.separator();
        ui.text("DLSS Reconstruction");
        let mut dlss = self.dlss.borrow_mut();
        let dlss_options = dlss.options_mut();
        if let Some(_combo) = ui.begin_combo("DLSS SR", dlss_options.dlss_sr_mode.label()) {
            for mode in DlssSrMode::ALL {
                if ui.selectable_config(mode.label()).selected(dlss_options.dlss_sr_mode == mode).build() {
                    dlss_options.dlss_sr_mode = mode;
                }
            }
        }
        ui.checkbox("DLSS RR", &mut dlss_options.dlss_rr_enabled);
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
        if let Some(_combo) = ui.begin_combo("RT Channel", self.settings.debug_channel.label()) {
            for channel in PathTracingDebugChannel::ALL {
                if ui.selectable_config(channel.label()).selected(self.settings.debug_channel == channel).build() {
                    self.settings.debug_channel = channel;
                }
            }
        }
    }
}

pub struct RealtimeRtModeFactory;

impl RenderModeFactory for RealtimeRtModeFactory {
    fn descriptor(&self) -> RenderModeDescriptor {
        REALTIME_RT_MODE_DESCRIPTOR
    }

    fn create(&self) -> Box<dyn RenderMode> {
        Box::new(RealtimeRtRenderMode::default())
    }
}
