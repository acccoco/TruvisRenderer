//! 延迟 PBR 光栅化渲染模式 crate。
//!
//! 仅向引擎底座声明 `gpu_scene: true`（零 BLAS/TLAS、零运动历史、零天空重要性分布开销），
//! 内部独立维护 `RasterRenderWorld`、GBuffer MRT、2048x2048 PCF 主阴影贴图与 ID Buffer 异步拾取。

mod passes;
mod picker;
mod render_world;
mod settings;
mod targets;

use std::cell::Cell;

use renderer_common::{
    ExposureAdaptation, ModeDebugSource, ModeHdrOutput, PostProcessPolicy, RenderMode, RenderModeDescriptor,
    RenderModeFactory, RenderModeId,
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
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::LightingPushConstants;
use truvis_world::GameWorld;

use self::passes::gbuffer_pass::{GbufferPass, GbufferRgPass};
use self::passes::lighting_pass::{DeferredLightingPass, DeferredLightingRgPass};
use self::passes::shadow_pass::{ShadowPass, ShadowRgPass};
use self::picker::RasterIdPicker;
use self::render_world::RasterRenderWorld;
pub use self::settings::{RASTER_DEBUG_IMAGE_OPTIONS, RasterDebugChannel, RasterSettings};
use self::targets::RasterTargets;

pub const RASTER_MODE_DESCRIPTOR: RenderModeDescriptor = RenderModeDescriptor {
    id: RenderModeId("raster"),
    display_name: "Rasterization (Deferred PBR)",
    aliases: &["raster", "rasterization", "deferred"],
    capabilities: BaseCapabilities {
        gpu_scene: true,
        tlas: false,
        instance_motion_history: false,
        sky_importance_distribution: false,
    },
};

struct RasterResources {
    shadow_pass: ShadowPass,
    gbuffer_pass: GbufferPass,
    lighting_pass: DeferredLightingPass,
    targets: RasterTargets,
    picker: RasterIdPicker,
}

impl RasterResources {
    fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self {
        let global_sets = ctx.shader_binding_system.global_descriptor_sets();
        let shadow_pass = ShadowPass::new(ctx.device_ctx, global_sets);
        let gbuffer_pass = GbufferPass::new(ctx.device_ctx, global_sets);
        let lighting_pass = DeferredLightingPass::new(ctx.device_ctx, global_sets);
        let picker = RasterIdPicker::new(ctx.resource_ctx, ctx.device_ctx, global_sets);
        let targets = RasterTargets::new(ctx);
        Self {
            shadow_pass,
            gbuffer_pass,
            lighting_pass,
            targets,
            picker,
        }
    }

    fn destroy(self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.picker.destroy(ctx.resource_ctx, ctx.device_ctx);
        self.shadow_pass.destroy(ctx.device_ctx);
        self.gbuffer_pass.destroy(ctx.device_ctx);
        self.lighting_pass.destroy(ctx.device_ctx);
        self.targets.destroy(ctx);
    }
}

pub struct RasterRenderMode {
    settings: RasterSettings,
    last_applied_settings: RasterSettings,
    render_world: RasterRenderWorld,
    frame_view: RenderView,
    resources: Option<RasterResources>,
    pending_pick_executed: Cell<bool>,
}

impl Default for RasterRenderMode {
    fn default() -> Self {
        let settings = RasterSettings::default();
        Self {
            settings,
            last_applied_settings: settings,
            render_world: RasterRenderWorld::default(),
            frame_view: RenderView::new(
                glam::Mat4::IDENTITY,
                glam::Mat4::IDENTITY,
                glam::Vec3::ZERO,
                glam::Vec3::NEG_Z,
            ),
            resources: None,
            pending_pick_executed: Cell::new(false),
        }
    }
}

impl RenderMode for RasterRenderMode {
    fn descriptor(&self) -> RenderModeDescriptor {
        RASTER_MODE_DESCRIPTOR
    }

    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>) {
        // 光栅化始终以原生输出尺寸渲染，覆盖切离 DLSS 超分模式前可能遗留的低分辨率 render_extent。
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        self.resources = Some(RasterResources::new(ctx));
    }

    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        if let Some(resources) = self.resources.as_mut() {
            resources.targets.rebuild_viewport(ctx);
        }
    }

    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        if let Some(resources) = self.resources.take() {
            resources.destroy(ctx);
        }
    }

    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx<'_>) -> bool {
        ctx.set_render_extent(ctx.swapchain_extent);
        self.settings.normalize();
        let changed = self.settings != self.last_applied_settings;
        self.last_applied_settings = self.settings;
        changed
    }

    fn frame_input(&mut self, main_view: RenderView, _frame_state: &FrameRenderState) -> RenderFrameInput {
        self.frame_view = main_view;
        RenderFrameInput {
            render_view: main_view,
            previous_view: main_view,
            temporal_jitter_px: [0.0, 0.0],
        }
    }

    fn prepare_world(&mut self, ctx: &mut RenderRuntimePrepareCtx<'_>) {
        self.render_world.prepare(
            ctx.world,
            ctx.assets,
            &ctx.base_scene,
            &self.frame_view,
            self.settings.shadows_enabled,
        );
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.upload_pending(ctx.resource_ctx, ctx.frame_timing.frame_label());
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

    fn prepare_frame(&mut self, _ctx: &RenderRuntimeRenderCtx<'_>, main_view: &RenderView) {
        self.frame_view = *main_view;
    }

    fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
    ) -> Option<ModeHdrOutput> {
        let resources = self.resources.as_ref().expect("RasterRenderMode not initialized");
        let record_ctx = ctx.record_ctx;
        let frame_label = record_ctx.frame_timing.frame_label();
        let targets = &resources.targets;

        let shadow_target = targets.shadow_map.target(frame_label);
        let shadow_map = graph.import_image(
            "raster-shadow-map",
            shadow_target.image,
            Some(shadow_target.view),
            shadow_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let albedo_target = targets.albedo_metallic.target(frame_label);
        let albedo_metallic = graph.import_image(
            "raster-albedo-metallic",
            albedo_target.image,
            Some(albedo_target.view),
            albedo_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        let normal_target = targets.normal_roughness.target(frame_label);
        let normal_roughness = graph.import_image(
            "raster-normal-roughness",
            normal_target.image,
            Some(normal_target.view),
            normal_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        let emissive_target = targets.emissive.target(frame_label);
        let emissive = graph.import_image(
            "raster-emissive",
            emissive_target.image,
            Some(emissive_target.view),
            emissive_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        let pick_id_target = targets.pick_id.target(frame_label);
        let pick_id = graph.import_image(
            "raster-pick-id",
            pick_id_target.image,
            Some(pick_id_target.view),
            pick_id_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        let depth_target = targets.depth.target(frame_label);
        let depth = graph.import_image(
            "raster-depth",
            depth_target.image,
            Some(depth_target.view),
            depth_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        let hdr_target = targets.hdr_color.target(frame_label);
        let hdr_color = graph.import_image(
            "raster-hdr",
            hdr_target.image,
            Some(hdr_target.view),
            hdr_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        graph.add_pass(
            "raster-shadow",
            ShadowRgPass {
                pass: &resources.shadow_pass,
                record_ctx,
                shadow_map,
                extent: shadow_target.extent,
                plan: self.render_world.shadow_plan,
                opaque_draws: &self.render_world.shadow_opaque_draws,
                alpha_mask_draws: &self.render_world.shadow_alpha_mask_draws,
            },
        );

        graph.add_pass(
            "raster-gbuffer",
            GbufferRgPass {
                pass: &resources.gbuffer_pass,
                record_ctx,
                albedo_metallic,
                normal_roughness,
                emissive,
                pick_id,
                depth,
                extent: hdr_target.extent,
                opaque_draws: &self.render_world.opaque_draws,
                alpha_mask_draws: &self.render_world.alpha_mask_draws,
            },
        );

        let pick_executed = resources.picker.contribute_pass(
            graph,
            record_ctx,
            pick_id,
            depth,
            normal_roughness,
            hdr_target.extent,
        );
        self.pending_pick_executed.set(pick_executed);

        let shadow_plan = self.render_world.shadow_plan;
        let lighting_push = LightingPushConstants {
            shadow_view_proj: shadow_plan.light_view_proj.into(),
            image_size: glam::uvec2(hdr_target.extent.width, hdr_target.extent.height).into(),
            shadow_map_size: glam::uvec2(shadow_target.extent.width, shadow_target.extent.height).into(),
            sky_brightness: ctx.render_scene.sky_brightness(frame_label),
            ambient_ibl_scale: self.settings.ambient_ibl_scale,
            shadow_bias: self.settings.shadow_bias,
            shadow_enabled: u32::from(shadow_plan.enabled),
            shadowed_spot_index: shadow_plan.shadowed_spot_index,
            direct_lighting_enabled: u32::from(self.settings.direct_lighting_enabled),
            debug_channel: self.settings.debug_channel.shader_channel(),
            _padding_0: 0,
        };

        graph.add_pass(
            "raster-deferred-lighting",
            DeferredLightingRgPass {
                pass: &resources.lighting_pass,
                record_ctx,
                albedo_metallic,
                normal_roughness,
                emissive,
                pick_id,
                depth,
                shadow_map,
                out_hdr_color: hdr_color,
                push_constants: lighting_push,
            },
        );

        // 始终将 deferred lighting 输出交由公用后处理消费，保证 `hdr_color` 进入确定 `STORAGE_READ_COMPUTE` 状态。
        let has_content = self.render_world.has_active_instances() || ctx.render_scene.sky_brightness(frame_label) > 0.0;
        Some(ModeHdrOutput {
            image: hdr_color,
            extent: hdr_target.extent,
            policy: PostProcessPolicy {
                apply_display_transform: self.settings.debug_channel.is_radiance(),
                update_auto_exposure: has_content && self.settings.debug_channel == RasterDebugChannel::Final,
                adaptation: ExposureAdaptation::TemporalSmooth,
            },
        })
    }

    fn resolve_debug_image(&self, frame_label: FrameLabel, id: &str) -> Option<ModeDebugSource> {
        let resources = self.resources.as_ref()?;
        let target = resources.targets.debug_target(frame_label, id)?;
        let state = match id {
            "raster-hdr" => RgImageState::STORAGE_READ_COMPUTE,
            "raster-albedo-metallic"
            | "raster-normal-roughness"
            | "raster-emissive"
            | "raster-depth"
            | "raster-shadow-map" => RgImageState::SHADER_READ_COMPUTE,
            _ => return None,
        };
        Some(ModeDebugSource { target, state })
    }

    fn on_frame_submitted(&mut self, _scene_submitted: bool) {
        let pick_executed = self.pending_pick_executed.replace(false);
        if let Some(resources) = self.resources.as_mut() {
            resources.picker.finish_submitted(pick_executed);
        }
    }

    fn debug_image_options(&self) -> &'static [DebugImageOption] {
        &RASTER_DEBUG_IMAGE_OPTIONS
    }

    fn build_header_status_ui(&self, ui: &imgui::Ui) {
        ui.text_disabled(format!(
            "Draws: {} opaque, {} masked (No BLAS/TLAS)",
            self.render_world.opaque_draws.len(),
            self.render_world.alpha_mask_draws.len()
        ));
    }

    fn build_render_ui(&mut self, ui: &imgui::Ui) {
        self.settings.build_render_ui(ui);
    }

    fn build_debug_ui(&mut self, ui: &imgui::Ui) {
        self.settings.build_debug_ui(ui);
    }
}

pub struct RasterModeFactory;

impl RenderModeFactory for RasterModeFactory {
    fn descriptor(&self) -> RenderModeDescriptor {
        RASTER_MODE_DESCRIPTOR
    }

    fn create(&self) -> Box<dyn RenderMode> {
        Box::new(RasterRenderMode::default())
    }
}
