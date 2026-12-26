//! 声明实时光追的 RenderGraph 访问，并在执行时解析当帧的图像和视图。

use ash::vk;

use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;

use super::{RealtimeRtPass, RealtimeRtPassData};

pub struct RealtimeRtRgPass<'a>
{
    pub rt_pass: &'a RealtimeRtPass,

    pub record_ctx: RenderPassRecordCtx<'a>,
    pub render_scene: &'a dyn RenderSceneView,

    /// 单帧 RT 输出图像（只写）
    pub single_frame_image: RgImageHandle,
    pub single_frame_extent: vk::Extent2D,
    pub debug_channel: u32,
    pub sky_sampling_mode: u32,
    pub sky_brightness: f32,
    pub analytic_nee_enabled: bool,

    // ========== SHARC world-space radiance cache ==========
    // SHARC buffer 不进入 RenderGraph（它只跟踪 image），也不在这里传句柄：buffer 是持久资源，
    // 已在 pass 创建时写入 SHARC regular descriptor set。这里只传每帧参数与 owner 决定的 reset。
    pub sharc_mode: u32,
    pub sharc_capacity: u32,
    pub sharc_scene_scale: f32,
    pub sharc_reset: bool,

    // ========== GBuffer 数据 ==========
    pub gbuffer_a: RgImageHandle,
    pub gbuffer_b: RgImageHandle,
    pub gbuffer_c: RgImageHandle,
    pub depth: RgImageHandle,
    pub motion_vectors: RgImageHandle,
    pub rr_diffuse_albedo: RgImageHandle,
    pub rr_specular_albedo: RgImageHandle,
    pub rr_specular_hit_distance: RgImageHandle,
}
impl RgPass for RealtimeRtRgPass<'_>
{
    fn setup(&mut self, builder: &mut RgPassBuilder)
    {
        // RT pass 写入单帧输出、GBuffer 和 DLSS per-pixel inputs，不在 pass 内回读。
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

    fn execute(&self, ctx: &RgPassContext<'_>)
    {
        let (single_frame_image, single_frame_view) = ctx
            .get_image_and_view_handle(self.single_frame_image)
            .expect("RealtimeRtRgPass: single_frame_image not found");

        let (gbuffer_a, gbuffer_a_view) =
            ctx.get_image_and_view_handle(self.gbuffer_a).expect("RealtimeRtRgPass: gbuffer_a not found");
        let (gbuffer_b, gbuffer_b_view) =
            ctx.get_image_and_view_handle(self.gbuffer_b).expect("RealtimeRtRgPass: gbuffer_b not found");
        let (gbuffer_c, gbuffer_c_view) =
            ctx.get_image_and_view_handle(self.gbuffer_c).expect("RealtimeRtRgPass: gbuffer_c not found");
        let (depth, depth_view) = ctx.get_image_and_view_handle(self.depth).expect("RealtimeRtRgPass: depth not found");
        let (motion_vectors, motion_vectors_view) =
            ctx.get_image_and_view_handle(self.motion_vectors).expect("RealtimeRtRgPass: motion_vectors not found");
        let (rr_diffuse_albedo, rr_diffuse_albedo_view) = ctx
            .get_image_and_view_handle(self.rr_diffuse_albedo)
            .expect("RealtimeRtRgPass: rr_diffuse_albedo not found");
        let (rr_specular_albedo, rr_specular_albedo_view) = ctx
            .get_image_and_view_handle(self.rr_specular_albedo)
            .expect("RealtimeRtRgPass: rr_specular_albedo not found");
        let (rr_specular_hit_distance, rr_specular_hit_distance_view) = ctx
            .get_image_and_view_handle(self.rr_specular_hit_distance)
            .expect("RealtimeRtRgPass: rr_specular_hit_distance not found");

        self.rt_pass.ray_trace(
            &self.record_ctx,
            self.render_scene,
            ctx.cmd,
            RealtimeRtPassData {
                single_frame_output: single_frame_image,
                single_frame_output_view: single_frame_view,
                single_frame_extent: self.single_frame_extent,
                debug_channel: self.debug_channel,
                sky_sampling_mode: self.sky_sampling_mode,
                sky_brightness: self.sky_brightness,
                analytic_nee_enabled: self.analytic_nee_enabled,
                sharc_mode: self.sharc_mode,
                sharc_capacity: self.sharc_capacity,
                sharc_scene_scale: self.sharc_scene_scale,
                sharc_reset: self.sharc_reset,
                gbuffer_a,
                gbuffer_a_view,
                gbuffer_b,
                gbuffer_b_view,
                gbuffer_c,
                gbuffer_c_view,
                depth,
                depth_view,
                motion_vectors,
                motion_vectors_view,
                rr_diffuse_albedo,
                rr_diffuse_albedo_view,
                rr_specular_albedo,
                rr_specular_albedo_view,
                rr_specular_hit_distance,
                rr_specular_hit_distance_view,
            },
        );
    }
}
