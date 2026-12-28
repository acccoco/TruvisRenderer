use ash::vk;

use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;

use super::RealtimeRtPass;

pub(crate) struct RealtimeRtRgPass<'a> {
    pub rt_pass: &'a RealtimeRtPass,
    pub frame: RenderFrameCtx<'a>,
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
        let view = |handle: RgImageHandle| ctx.get_image_view(handle).expect("RealtimeRtRgPass: image view not found").handle();
        self.rt_pass.ray_trace(
            &self.frame,
            ctx.cmd,
            view(self.single_frame_image),
            self.single_frame_extent,
            self.debug_channel,
            self.sky_sampling_mode,
            self.sky_brightness,
            self.analytic_nee_enabled,
            self.sharc_mode,
            self.sharc_capacity,
            self.sharc_scene_scale,
            self.sharc_reset,
            view(self.gbuffer_a),
            view(self.gbuffer_b),
            view(self.gbuffer_c),
            view(self.depth),
            view(self.motion_vectors),
            view(self.rr_diffuse_albedo),
            view(self.rr_specular_albedo),
            view(self.rr_specular_hit_distance),
        );
    }
}
