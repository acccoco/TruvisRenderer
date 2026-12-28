use ash::vk;

use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;

use super::{RealtimeRtPass, RealtimeRtPassData};

pub struct RealtimeRtRgPass<'a> {
    pub rt_pass: &'a RealtimeRtPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
    pub render_scene: &'a dyn RenderSceneView,
    pub single_frame_image: RgImageHandle,
    pub single_frame_extent: vk::Extent2D,
    pub debug_channel: u32,
    pub sky_sampling_mode: u32,
    pub sky_brightness: f32,
    pub analytic_nee_enabled: bool,
    pub sharc_mode: u32,
    pub sharc_capacity: u32,
    pub sharc_scene_scale: f32,
    pub sharc_reset: bool,
    pub gbuffer_a: RgImageHandle,
    pub gbuffer_b: RgImageHandle,
    pub gbuffer_c: RgImageHandle,
    pub depth: RgImageHandle,
    pub motion_vectors: RgImageHandle,
    pub rr_diffuse_albedo: RgImageHandle,
    pub rr_specular_albedo: RgImageHandle,
    pub rr_specular_hit_distance: RgImageHandle,
}

impl RgPass for RealtimeRtRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.single_frame_image, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.gbuffer_a, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.gbuffer_b, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.gbuffer_c, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.depth, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.motion_vectors, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.rr_diffuse_albedo, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.rr_specular_albedo, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.rr_specular_hit_distance, RgImageState::STORAGE_WRITE_RAY_TRACING);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let view = |handle: RgImageHandle| {
            ctx.get_image_view_handle(handle).expect("RealtimeRtRgPass: image view not found")
        };

        self.rt_pass.ray_trace(
            &self.record_ctx,
            self.render_scene,
            ctx.cmd,
            RealtimeRtPassData {
                single_frame_output_view: view(self.single_frame_image),
                single_frame_extent: self.single_frame_extent,
                debug_channel: self.debug_channel,
                sky_sampling_mode: self.sky_sampling_mode,
                sky_brightness: self.sky_brightness,
                analytic_nee_enabled: self.analytic_nee_enabled,
                sharc_mode: self.sharc_mode,
                sharc_capacity: self.sharc_capacity,
                sharc_scene_scale: self.sharc_scene_scale,
                sharc_reset: self.sharc_reset,
                gbuffer_a_view: view(self.gbuffer_a),
                gbuffer_b_view: view(self.gbuffer_b),
                gbuffer_c_view: view(self.gbuffer_c),
                depth_view: view(self.depth),
                motion_vectors_view: view(self.motion_vectors),
                rr_diffuse_albedo_view: view(self.rr_diffuse_albedo),
                rr_specular_albedo_view: view(self.rr_specular_albedo),
                rr_specular_hit_distance_view: view(self.rr_specular_hit_distance),
            },
        );
    }
}
