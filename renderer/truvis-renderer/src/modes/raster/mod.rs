//! 延迟 PBR 光栅化渲染模式（构造即就绪）。

mod draw_list;
mod passes;
mod picker;
mod targets;

use renderer_kit::picking::{CompletedPick, PickQuery};
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderPrepareCtx, RenderUpdateCtx, RenderView};
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::LightingPushConstants;
use truvis_world::GameWorld;

use self::draw_list::RasterDrawList;
use self::passes::gbuffer_pass::{GbufferPass, GbufferRgPass};
use self::passes::lighting_pass::{DeferredLightingPass, DeferredLightingRgPass};
use self::passes::shadow_pass::{ShadowPass, ShadowRgPass};
use self::picker::RasterIdPicker;
use self::targets::RasterTargets;
use crate::modes::{
    ExposureAdaptation, ModeDebugSource, ModeFrameCommit, ModeFrameOutput, ModeHdrOutput, PostProcessPolicy,
};
use crate::settings::{RasterDebugChannel, RasterSettings};

pub(crate) struct RasterMode {
    last_applied_settings: RasterSettings,
    draw_list: RasterDrawList,
    frame_view: RenderView,
    shadow_pass: ShadowPass,
    gbuffer_pass: GbufferPass,
    lighting_pass: DeferredLightingPass,
    targets: RasterTargets,
    picker: RasterIdPicker,
}

impl RasterMode {
    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>) -> Self {
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        let global_sets = ctx.bindings.global_descriptor_sets();
        Self {
            last_applied_settings: RasterSettings::default(),
            draw_list: RasterDrawList::default(),
            frame_view: RenderView::new(
                glam::Mat4::IDENTITY,
                glam::Mat4::IDENTITY,
                glam::Vec3::ZERO,
                glam::Vec3::NEG_Z,
            ),
            shadow_pass: ShadowPass::new(ctx.gfx, global_sets),
            gbuffer_pass: GbufferPass::new(ctx.gfx, global_sets),
            lighting_pass: DeferredLightingPass::new(ctx.gfx, global_sets),
            picker: RasterIdPicker::new(ctx.gfx, global_sets),
            targets: RasterTargets::new(ctx),
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let native_extent = ctx.present.swapchain_image_info().image_extent;
        ctx.set_render_extent(native_extent);
        self.targets.rebuild_viewport(ctx);
    }

    pub(crate) fn destroy(self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.picker.destroy(gfx);
        self.shadow_pass.destroy(gfx);
        self.gbuffer_pass.destroy(gfx);
        self.lighting_pass.destroy(gfx);
        self.targets.destroy(gfx, images);
    }

    pub(crate) fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>, settings: RasterSettings) -> bool {
        ctx.set_render_extent(ctx.swapchain_extent);
        let changed = settings != self.last_applied_settings;
        self.last_applied_settings = settings;
        changed
    }

    pub(crate) fn frame_input(&mut self, main_view: RenderView) -> RenderFrameInput {
        self.frame_view = main_view;
        RenderFrameInput {
            render_view: main_view,
            previous_view: main_view,
            temporal_jitter_px: [0.0, 0.0],
        }
    }

    pub(crate) fn prepare_world(&mut self, ctx: &RenderPrepareCtx<'_>, settings: RasterSettings) {
        self.draw_list.prepare(
            ctx.world,
            ctx.assets,
            ctx.gpu_assets,
            &ctx.base_scene,
            &self.frame_view,
            settings.shadows_enabled,
        );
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

    pub(crate) fn prepare_frame(&mut self, main_view: &RenderView) {
        self.frame_view = *main_view;
    }

    pub(crate) fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &'a RenderFrameCtx<'a>,
        settings: &RasterSettings,
    ) -> ModeFrameOutput {
        let frame_label = frame.frame_timing.frame_label();
        let targets = &self.targets;

        let import = |graph: &mut RenderGraphBuilder<'a>, name: &'static str, target: renderer_kit::targets::ImageTarget| {
            graph.import_image(name, target.image, Some(target.view), target.format, RgImageState::UNDEFINED_TOP, None)
        };

        let shadow_target = targets.shadow_map.target(frame_label);
        let shadow_map = import(graph, "raster-shadow-map", shadow_target);
        let albedo_metallic = import(graph, "raster-albedo-metallic", targets.albedo_metallic.target(frame_label));
        let normal_roughness = import(graph, "raster-normal-roughness", targets.normal_roughness.target(frame_label));
        let emissive = import(graph, "raster-emissive", targets.emissive.target(frame_label));
        let pick_id = import(graph, "raster-pick-id", targets.pick_id.target(frame_label));
        let depth = import(graph, "raster-depth", targets.depth.target(frame_label));
        let hdr_target = targets.hdr_color.target(frame_label);
        let hdr_color = import(graph, "raster-hdr", hdr_target);

        graph.add_pass(
            "raster-shadow",
            ShadowRgPass {
                pass: &self.shadow_pass,
                frame: *frame,
                shadow_map,
                extent: shadow_target.extent,
                plan: self.draw_list.shadow_plan,
                opaque_draws: &self.draw_list.shadow_opaque_draws,
                alpha_mask_draws: &self.draw_list.shadow_alpha_mask_draws,
            },
        );
        graph.add_pass(
            "raster-gbuffer",
            GbufferRgPass {
                pass: &self.gbuffer_pass,
                frame: *frame,
                albedo_metallic,
                normal_roughness,
                emissive,
                pick_id,
                depth,
                extent: hdr_target.extent,
                opaque_draws: &self.draw_list.opaque_draws,
                alpha_mask_draws: &self.draw_list.alpha_mask_draws,
            },
        );
        let pick_executed = self
            .picker
            .contribute_pass(graph, frame, pick_id, depth, normal_roughness, hdr_target.extent);

        let shadow_plan = self.draw_list.shadow_plan;
        let lighting_push = LightingPushConstants {
            shadow_view_proj: shadow_plan.light_view_proj.into(),
            image_size: glam::uvec2(hdr_target.extent.width, hdr_target.extent.height).into(),
            shadow_map_size: glam::uvec2(shadow_target.extent.width, shadow_target.extent.height).into(),
            sky_brightness: frame.base_scene.sky_brightness(),
            ambient_ibl_scale: settings.ambient_ibl_scale,
            shadow_bias: settings.shadow_bias,
            shadow_enabled: u32::from(shadow_plan.enabled),
            shadowed_spot_index: shadow_plan.shadowed_spot_index,
            direct_lighting_enabled: u32::from(settings.direct_lighting_enabled),
            debug_channel: settings.debug_channel.shader_channel(),
            _padding_0: 0,
        };
        graph.add_pass(
            "raster-deferred-lighting",
            DeferredLightingRgPass {
                pass: &self.lighting_pass,
                frame: *frame,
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

        let has_content = self.draw_list.has_active_instances() || frame.base_scene.sky_brightness() > 0.0;
        ModeFrameOutput {
            hdr: Some(ModeHdrOutput {
                image: hdr_color,
                extent: hdr_target.extent,
                policy: PostProcessPolicy {
                    apply_display_transform: settings.debug_channel.is_radiance(),
                    update_auto_exposure: has_content && settings.debug_channel == RasterDebugChannel::Final,
                    adaptation: ExposureAdaptation::TemporalSmooth,
                },
            }),
            commit: ModeFrameCommit::Raster { pick_executed },
        }
    }

    pub(crate) fn resolve_debug_image(&self, frame_label: FrameLabel, id: &str) -> Option<ModeDebugSource> {
        let target = self.targets.debug_target(frame_label, id)?;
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

    pub(crate) fn on_frame_submitted(&mut self, pick_executed: bool) {
        self.picker.finish_submitted(pick_executed);
    }

    pub(crate) fn build_header_status_ui(&self, ui: &imgui::Ui) {
        ui.text_disabled(format!(
            "Draws: {} opaque, {} masked (No BLAS/TLAS)",
            self.draw_list.opaque_draws.len(),
            self.draw_list.alpha_mask_draws.len()
        ));
    }
}
