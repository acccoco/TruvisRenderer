//! 声明实时光追的 RenderGraph 访问，并在执行时解析当帧的图像和视图。

use ash::vk;

use truvis_gfx::core::device::GfxDevice;
use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;

use super::{RealtimeRtPass, RealtimeRtPassData, RestirReservoirPassImages, RestirSurfaceKeyPassImages};

/// RenderGraph 中的 ReSTIR DI reservoir image handles。
#[derive(Clone, Copy)]
pub struct RestirReservoirRgImages
{
    pub a: RgImageHandle,
    pub b: RgImageHandle,
    pub c: RgImageHandle,
    pub d: RgImageHandle,
}

/// RenderGraph 中的 ReSTIR DI primary surface key image handles。
#[derive(Clone, Copy)]
pub struct RestirSurfaceKeyRgImages
{
    pub a: RgImageHandle,
    pub b: RgImageHandle,
    pub c: RgImageHandle,
    pub d: RgImageHandle,
}

pub struct RealtimeRtRgPass<'a>
{
    pub rt_pass: &'a RealtimeRtPass,

    /// 借用设备仅更新本 FIF 的 surface descriptor，不在录制阶段创建或销毁资源。
    pub device: &'a GfxDevice,

    pub record_ctx: RenderPassRecordCtx<'a>,
    pub render_scene: &'a dyn RenderSceneView,

    /// 单帧 RT 输出图像（只写）
    pub single_frame_image: RgImageHandle,
    pub single_frame_extent: vk::Extent2D,
    pub debug_channel: u32,
    pub sky_sampling_mode: u32,
    pub sky_brightness: f32,
    pub analytic_nee_enabled: bool,
    pub restir_di_mode: u32,
    pub restir_history_valid: bool,
    pub restir_history_jitter_delta: [f32; 2],

    // ========== SHARC world-space radiance cache ==========
    // SHARC buffer 不进入 RenderGraph（它只跟踪 image），也不在这里传句柄：buffer 是持久资源，
    // 已在 pass 创建时写入 SHARC regular descriptor set。这里只传每帧参数与 owner 决定的 reset。
    pub sharc_mode: u32,
    pub sharc_capacity: u32,
    pub sharc_scene_scale: f32,
    pub sharc_reset: bool,

    // ========== ReSTIR DI 数据 ==========
    pub restir_initial: RestirReservoirRgImages,
    pub restir_temporal: RestirReservoirRgImages,
    pub restir_final: RestirReservoirRgImages,
    pub restir_history: RestirReservoirRgImages,
    pub restir_surface: RestirSurfaceKeyRgImages,
    pub restir_history_surface: RestirSurfaceKeyRgImages,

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
        // RT pass 写入单帧输出、GBuffer 和 DLSS SR per-pixel inputs；
        // ReSTIR DI 开启时同一 pass 内的后续 TraceRays phase 会读取 GBuffer/mvec/HDR，
        // 因此这些图像在 RenderGraph 视角声明为 ray tracing storage read/write。
        builder.read_write_image(self.single_frame_image, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        builder.read_write_image(self.gbuffer_a, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        builder.read_write_image(self.gbuffer_b, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        builder.read_write_image(self.gbuffer_c, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        builder.write_image(self.depth, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.read_write_image(self.motion_vectors, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        builder.write_image(self.rr_diffuse_albedo, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.rr_specular_albedo, RgImageState::STORAGE_WRITE_RAY_TRACING);
        builder.write_image(self.rr_specular_hit_distance, RgImageState::STORAGE_WRITE_RAY_TRACING);

        self.restir_initial.setup(builder);
        self.restir_temporal.setup(builder);
        self.restir_final.setup(builder);
        self.restir_history.setup(builder);
        self.restir_surface.setup(builder);
        self.restir_history_surface.setup(builder);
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

        let restir_initial = self.restir_initial.resolve(ctx, "restir_initial");
        let restir_temporal = self.restir_temporal.resolve(ctx, "restir_temporal");
        let restir_final = self.restir_final.resolve(ctx, "restir_final");
        let restir_history = self.restir_history.resolve(ctx, "restir_history");
        let restir_surface = self.restir_surface.resolve(ctx, "restir_surface");
        let restir_history_surface = self.restir_history_surface.resolve(ctx, "restir_history_surface");

        self.rt_pass.ray_trace(
            self.device,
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
                restir_di_mode: self.restir_di_mode,
                restir_history_valid: self.restir_history_valid,
                restir_history_jitter_delta: self.restir_history_jitter_delta,
                sharc_mode: self.sharc_mode,
                sharc_capacity: self.sharc_capacity,
                sharc_scene_scale: self.sharc_scene_scale,
                sharc_reset: self.sharc_reset,
                restir_initial,
                restir_temporal,
                restir_final,
                restir_history,
                restir_surface,
                restir_history_surface,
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

impl RestirReservoirRgImages
{
    fn setup(self, builder: &mut RgPassBuilder)
    {
        for image in [self.a, self.b, self.c, self.d] {
            builder.read_write_image(image, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        }
    }

    fn resolve(self, ctx: &RgPassContext<'_>, label: &str) -> RestirReservoirPassImages
    {
        let resolve = |image, suffix: &str| {
            ctx.get_image_and_view_handle(image)
                .unwrap_or_else(|| panic!("RealtimeRtRgPass: {label}.{suffix} not found"))
        };
        let (a, a_view) = resolve(self.a, "a");
        let (b, b_view) = resolve(self.b, "b");
        let (c, c_view) = resolve(self.c, "c");
        let (d, d_view) = resolve(self.d, "d");
        RestirReservoirPassImages {
            a,
            a_view,
            b,
            b_view,
            c,
            c_view,
            d,
            d_view,
        }
    }
}

impl RestirSurfaceKeyRgImages
{
    fn setup(self, builder: &mut RgPassBuilder)
    {
        for image in [self.a, self.b, self.c, self.d] {
            builder.read_write_image(image, RgImageState::STORAGE_READ_WRITE_RAY_TRACING);
        }
    }

    fn resolve(self, ctx: &RgPassContext<'_>, label: &str) -> RestirSurfaceKeyPassImages
    {
        let resolve = |image, suffix: &str| {
            ctx.get_image_and_view_handle(image)
                .unwrap_or_else(|| panic!("RealtimeRtRgPass: {label}.{suffix} not found"))
        };
        let (a, a_view) = resolve(self.a, "a");
        let (b, b_view) = resolve(self.b, "b");
        let (c, c_view) = resolve(self.c, "c");
        let (d, d_view) = resolve(self.d, "d");
        RestirSurfaceKeyPassImages {
            a,
            a_view,
            b,
            b_view,
            c,
            c_view,
            d,
            d_view,
        }
    }
}
