//! 实时光追 Pass 持有管线和描述符，按每帧传入的资源录制 GPU 命令。

mod descriptors;
mod graph;
mod pipeline;

use ash::vk;
use itertools::Itertools;

use truvis_gfx::{
    basic::bytes::BytesConvert,
    commands::{barrier::GfxImageBarrier, command_buffer::GfxCommandBuffer},
    core::device::GfxDevice,
    descriptors::{
        descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout},
        descriptor_pool::GfxDescriptorPool,
    },
    resources::special_buffers::sbt_buffer::GfxSBTBuffer,
    utilities::descriptor_cursor::GfxDescriptorCursor,
};
use truvis_render_foundation::{
    frame_label::FrameLabel,
    handles::{GfxImageHandle, GfxImageViewHandle},
    render_scene_view::RenderSceneView,
};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_renderer_shader_binding::gpu;

use self::descriptors::{RealtimeRtDescriptorBinding, RestirSurfaceDescriptorBinding, SharcDescriptorBinding};
use super::pipeline::GfxRtPipeline;

pub use graph::{RealtimeRtRgPass, RestirReservoirRgImages, RestirSurfaceKeyRgImages};

/// ReSTIR DI reservoir pass image handles。
///
/// 实时渲染子系统负责资源生命周期，Pass 只关心当前 descriptor 绑定需要的
/// Vulkan image/view handle，避免把 Renderer 层 target owner 类型反向暴露到 pass 实现里。
#[derive(Clone, Copy)]
pub struct RestirReservoirPassImages
{
    pub a: GfxImageHandle,
    pub a_view: GfxImageViewHandle,
    pub b: GfxImageHandle,
    pub b_view: GfxImageViewHandle,
    pub c: GfxImageHandle,
    pub c_view: GfxImageViewHandle,
    pub d: GfxImageHandle,
    pub d_view: GfxImageViewHandle,
}

/// ReSTIR DI primary surface key pass image handles。
///
/// 这四张图像在 pass 内按 current/history 分别绑定。它们保存 ReSTIR 自己的 primary
/// surface 签名，不能被 DLSS/RR GBuffer 替代。
#[derive(Clone, Copy)]
pub struct RestirSurfaceKeyPassImages
{
    pub a: GfxImageHandle,
    pub a_view: GfxImageViewHandle,
    pub b: GfxImageHandle,
    pub b_view: GfxImageViewHandle,
    pub c: GfxImageHandle,
    pub c_view: GfxImageViewHandle,
    pub d: GfxImageHandle,
    pub d_view: GfxImageViewHandle,
}

/// 传入 pass 的数据
pub struct RealtimeRtPassData
{
    /// 单帧 RT 输出图像
    pub single_frame_output: GfxImageHandle,
    pub single_frame_output_view: GfxImageViewHandle,
    pub single_frame_extent: vk::Extent2D,
    /// Renderer 层 RT pipeline 设置转换后的 shader 调试通道。
    pub debug_channel: u32,
    /// HDRI / sky 直接光采样模式。
    pub sky_sampling_mode: u32,
    /// sky radiance 倍率；只缩放光照能量，不改变 importance sampling 的 PDF。
    pub sky_brightness: f32,
    /// 是否启用 analytic light NEE。
    pub analytic_nee_enabled: bool,
    /// Primary ReSTIR DI shader 模式。
    pub restir_di_mode: u32,
    /// 当前 previous frame label 的 temporal reservoir / surface key 是否可参与 temporal reuse。
    /// 该标志只表达 CPU 侧 frame/reset/mode 连续性；scene light 版本仍由 shader metadata 拒绝。
    pub restir_history_valid: bool,

    /// 当前减上一提交帧的采样 jitter，单位像素；只修正 ReSTIR 的历史数组索引。
    pub restir_history_jitter_delta: [f32; 2],

    // ========== SHARC world-space radiance cache ==========
    // buffer 句柄不在这里传：它们是持久资源，已在 pass 创建时写入 SHARC regular descriptor set。
    // 这里只传每帧可调的 push constant 参数。
    /// SHARC 模式（0=Off / 1=Update / 2=On）。Off 时不发 Update/Resolve sub-pass。
    pub sharc_mode: u32,
    /// SHARC hash map 容量（voxel 数），同时决定 Resolve dispatch 规模。
    pub sharc_capacity: u32,
    /// SHARC scene scale，控制 voxel 物理尺寸。
    pub sharc_scene_scale: f32,
    /// 本次维护前清理旧语义的 cache；只影响命令录制，不进入 shader ABI。
    pub sharc_reset: bool,

    // ========== ReSTIR DI 数据 ==========
    pub restir_initial: RestirReservoirPassImages,
    pub restir_temporal: RestirReservoirPassImages,
    pub restir_final: RestirReservoirPassImages,
    pub restir_history: RestirReservoirPassImages,
    pub restir_surface: RestirSurfaceKeyPassImages,
    pub restir_history_surface: RestirSurfaceKeyPassImages,

    // ========== GBuffer 数据 ==========
    /// GBufferA：world-space forward/shading normal.xyz + 粗糙度 roughness
    pub gbuffer_a: GfxImageHandle,
    pub gbuffer_a_view: GfxImageViewHandle,
    /// GBufferB：世界位置 world_position.xyz + 线性深度 linear_depth
    pub gbuffer_b: GfxImageHandle,
    pub gbuffer_b_view: GfxImageViewHandle,
    /// GBufferC：反照率 albedo.rgb + 金属度 metallic
    pub gbuffer_c: GfxImageHandle,
    pub gbuffer_c_view: GfxImageViewHandle,

    /// DLSS SR depth 输出。这里写的是 projection 后的 device depth，不是 GBufferB.w 的 hit distance。
    pub depth: GfxImageHandle,
    pub depth_view: GfxImageViewHandle,
    /// DLSS SR motion vectors 输出。写入 pixel-space 2D motion，包含 camera 与 object motion。
    pub motion_vectors: GfxImageHandle,
    pub motion_vectors_view: GfxImageViewHandle,
    /// DLSS RR diffuse albedo 输出。
    pub rr_diffuse_albedo: GfxImageHandle,
    pub rr_diffuse_albedo_view: GfxImageViewHandle,
    /// DLSS RR specular albedo 输出。
    pub rr_specular_albedo: GfxImageHandle,
    pub rr_specular_albedo_view: GfxImageViewHandle,
    /// DLSS RR specular hit distance 输出，R32_SFLOAT 世界距离，只追踪反射。
    pub rr_specular_hit_distance: GfxImageHandle,
    pub rr_specular_hit_distance_view: GfxImageViewHandle,
}

pub struct RealtimeRtPass
{
    pipeline: GfxRtPipeline,
    sbt: GfxSBTBuffer,
    _rt_descriptor_set_layout: GfxDescriptorSetLayout<RealtimeRtDescriptorBinding>,
    /// SHARC buffer 的独立 **regular**（非 push）descriptor set layout（set = REALTIME_RT_SET_NUM + 1）。
    ///
    /// 一个 pipeline layout 只允许一个 push descriptor set（realtime set 已占用），因此 SHARC 走普通
    /// allocated set。SHARC buffer 是持久资源（不随帧/resize 变化），所以这个 set 在 pass 创建时分配并
    /// 一次性写入，之后每帧只 bind，不再更新。
    sharc_descriptor_set_layout: GfxDescriptorSetLayout<SharcDescriptorBinding>,
    sharc_descriptor_pool: GfxDescriptorPool,
    sharc_descriptor_set: GfxDescriptorSet<SharcDescriptorBinding>,
    /// 借用与 descriptor 相同的三个 cache buffer，供 reset fill；owner 仍为 SharcTargets。
    sharc_cache_buffers: [vk::Buffer; 3],

    /// 每 FIF 槽位一份；仅在 Runtime 等待该槽位完成后更新，避免覆盖仍在 GPU 使用的 binding。
    surface_descriptor_set_layout: GfxDescriptorSetLayout<RestirSurfaceDescriptorBinding>,
    surface_descriptor_pool: GfxDescriptorPool,
    surface_descriptor_sets: [GfxDescriptorSet<RestirSurfaceDescriptorBinding>; FrameLabel::COUNT],
}
impl RealtimeRtPass
{
    /// 单次调用录制本帧全部 phase；Runtime 必须已等待本 FIF 槽位完成。
    /// surface set 在录制前更新一次；resize 后以新 view 覆盖全部 binding，再允许提交。
    pub fn ray_trace(
        &self,
        device: &GfxDevice,
        record_ctx: &RenderPassRecordCtx<'_>,
        render_scene: &dyn RenderSceneView,
        cmd: &GfxCommandBuffer,
        pass_data: RealtimeRtPassData,
    )
    {
        const RESTIR_DI_MODE_OFF: u32 = 0;
        const RESTIR_DI_MODE_INITIAL_ONLY: u32 = 1;
        const RESTIR_DI_MODE_TEMPORAL_SPATIAL: u32 = 3;
        const RESTIR_DI_PHASE_PATH: u32 = 0;
        const RESTIR_DI_PHASE_TEMPORAL: u32 = 1;
        const RESTIR_DI_PHASE_SPATIAL: u32 = 2;
        const RESTIR_DI_PHASE_FINAL: u32 = 3;

        // SHARC sub-pass 常量，必须与 `renderer/shader/abi/realtime_rt/mod.slangi`
        // 的 SHARC_PHASE_* 保持一致。
        const SHARC_MODE_OFF: u32 = 0;
        const SHARC_PHASE_NONE: u32 = 0;
        const SHARC_PHASE_UPDATE: u32 = 1;
        const SHARC_PHASE_RESOLVE: u32 = 2;
        const SHARC_PHASE_SNAPSHOT: u32 = 3;
        // Resolve dispatch 的 2D 网格宽度；entry index = y * width + x。height 按 capacity 上取整。
        const SHARC_RESOLVE_DISPATCH_WIDTH: u32 = 2048;

        let frame_label = record_ctx.frame_timing.frame_label();
        let Some(tlas) = render_scene.tlas_handle(frame_label) else {
            log::trace!("RealtimeRtPass: skip ray tracing because TLAS is not ready for {}", frame_label);
            return;
        };

        let image = |handle: GfxImageHandle| {
            record_ctx.gfx_resource_registry.get_image(handle).expect("RealtimeRtPass: image handle not found").handle()
        };
        let image_view = |handle: GfxImageViewHandle| {
            record_ctx
                .gfx_resource_registry
                .get_image_view(handle)
                .expect("RealtimeRtPass: image view handle not found")
                .handle()
        };

        let rt_image_view = image_view(pass_data.single_frame_output_view);

        // 获取 GBuffer 与 DLSS input image views。它们都由 raygen 以 storage image 写入当前 render extent。
        let gbuffer_a_view = image_view(pass_data.gbuffer_a_view);
        let gbuffer_b_view = image_view(pass_data.gbuffer_b_view);
        let gbuffer_c_view = image_view(pass_data.gbuffer_c_view);
        let depth_view = image_view(pass_data.depth_view);
        let motion_vectors_view = image_view(pass_data.motion_vectors_view);
        let rr_diffuse_albedo_view = image_view(pass_data.rr_diffuse_albedo_view);
        let rr_specular_albedo_view = image_view(pass_data.rr_specular_albedo_view);
        let rr_specular_hit_distance_view = image_view(pass_data.rr_specular_hit_distance_view);

        // 显式展开 reservoir push / surface regular 的 A/B/C/D，与 owner shader ABI 逐项对应。
        let restir_initial_a_view = image_view(pass_data.restir_initial.a_view);
        let restir_initial_b_view = image_view(pass_data.restir_initial.b_view);
        let restir_initial_c_view = image_view(pass_data.restir_initial.c_view);
        let restir_initial_d_view = image_view(pass_data.restir_initial.d_view);
        let restir_temporal_a_view = image_view(pass_data.restir_temporal.a_view);
        let restir_temporal_b_view = image_view(pass_data.restir_temporal.b_view);
        let restir_temporal_c_view = image_view(pass_data.restir_temporal.c_view);
        let restir_temporal_d_view = image_view(pass_data.restir_temporal.d_view);
        let restir_final_a_view = image_view(pass_data.restir_final.a_view);
        let restir_final_b_view = image_view(pass_data.restir_final.b_view);
        let restir_final_c_view = image_view(pass_data.restir_final.c_view);
        let restir_final_d_view = image_view(pass_data.restir_final.d_view);
        let restir_history_a_view = image_view(pass_data.restir_history.a_view);
        let restir_history_b_view = image_view(pass_data.restir_history.b_view);
        let restir_history_c_view = image_view(pass_data.restir_history.c_view);
        let restir_history_d_view = image_view(pass_data.restir_history.d_view);
        let restir_surface_a_view = image_view(pass_data.restir_surface.a_view);
        let restir_surface_b_view = image_view(pass_data.restir_surface.b_view);
        let restir_surface_c_view = image_view(pass_data.restir_surface.c_view);
        let restir_surface_d_view = image_view(pass_data.restir_surface.d_view);
        let restir_history_surface_a_view = image_view(pass_data.restir_history_surface.a_view);
        let restir_history_surface_b_view = image_view(pass_data.restir_history_surface.b_view);
        let restir_history_surface_c_view = image_view(pass_data.restir_history_surface.c_view);
        let restir_history_surface_d_view = image_view(pass_data.restir_history_surface.d_view);

        // 同一 command buffer 中连续执行 path/temporal/spatial/final 多个 TraceRays。
        // 这些图像可能在相邻 phase 间先写后读或读写同图，因此统一纳入 ray-tracing
        // shader read/write barrier 集合；history 图像虽然只读，加入 barrier 可保持同步模板简单且安全。
        let phase_images = [
            pass_data.single_frame_output,
            pass_data.gbuffer_a,
            pass_data.gbuffer_b,
            pass_data.gbuffer_c,
            pass_data.motion_vectors,
            pass_data.restir_initial.a,
            pass_data.restir_initial.b,
            pass_data.restir_initial.c,
            pass_data.restir_initial.d,
            pass_data.restir_temporal.a,
            pass_data.restir_temporal.b,
            pass_data.restir_temporal.c,
            pass_data.restir_temporal.d,
            pass_data.restir_final.a,
            pass_data.restir_final.b,
            pass_data.restir_final.c,
            pass_data.restir_final.d,
            pass_data.restir_history.a,
            pass_data.restir_history.b,
            pass_data.restir_history.c,
            pass_data.restir_history.d,
            pass_data.restir_surface.a,
            pass_data.restir_surface.b,
            pass_data.restir_surface.c,
            pass_data.restir_surface.d,
            pass_data.restir_history_surface.a,
            pass_data.restir_history_surface.b,
            pass_data.restir_history_surface.c,
            pass_data.restir_history_surface.d,
        ]
        .into_iter()
        .map(image)
        .collect_vec();

        cmd.begin_label("Ray trace", glam::vec4(0.0, 1.0, 0.0, 1.0));

        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::RAY_TRACING_KHR, self.pipeline.pipeline);

        macro_rules! image_info {
            ($view:expr) => {
                vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view($view)]
            };
        }

        cmd.push_descriptor_set(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            gpu::renderer::render_passes::realtime_rt::SET_NUM,
            &[
                RealtimeRtDescriptorBinding::tlas().write_tals(vk::DescriptorSet::null(), 0, vec![tlas]),
                RealtimeRtDescriptorBinding::rt_single_frame_output().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(rt_image_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(gbuffer_a_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(gbuffer_b_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(gbuffer_c_view),
                ),
                RealtimeRtDescriptorBinding::dlss_depth().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(depth_view),
                ),
                RealtimeRtDescriptorBinding::dlss_motion_vectors().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(motion_vectors_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_diffuse_albedo().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(rr_diffuse_albedo_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_specular_albedo().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(rr_specular_albedo_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_specular_hit_distance().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(rr_specular_hit_distance_view),
                ),
                RealtimeRtDescriptorBinding::restir_initial_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_initial_a_view),
                ),
                RealtimeRtDescriptorBinding::restir_initial_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_initial_b_view),
                ),
                RealtimeRtDescriptorBinding::restir_initial_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_initial_c_view),
                ),
                RealtimeRtDescriptorBinding::restir_initial_d().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_initial_d_view),
                ),
                RealtimeRtDescriptorBinding::restir_temporal_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_temporal_a_view),
                ),
                RealtimeRtDescriptorBinding::restir_temporal_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_temporal_b_view),
                ),
                RealtimeRtDescriptorBinding::restir_temporal_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_temporal_c_view),
                ),
                RealtimeRtDescriptorBinding::restir_temporal_d().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_temporal_d_view),
                ),
                RealtimeRtDescriptorBinding::restir_final_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_final_a_view),
                ),
                RealtimeRtDescriptorBinding::restir_final_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_final_b_view),
                ),
                RealtimeRtDescriptorBinding::restir_final_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_final_c_view),
                ),
                RealtimeRtDescriptorBinding::restir_final_d().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_final_d_view),
                ),
                RealtimeRtDescriptorBinding::restir_history_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_history_a_view),
                ),
                RealtimeRtDescriptorBinding::restir_history_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_history_b_view),
                ),
                RealtimeRtDescriptorBinding::restir_history_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_history_c_view),
                ),
                RealtimeRtDescriptorBinding::restir_history_d().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info!(restir_history_d_view),
                ),
            ],
        );

        let surface_set = self.surface_descriptor_sets[*frame_label].handle();
        device.write_descriptor_sets(&[
            RestirSurfaceDescriptorBinding::restir_surface_a().write_image(
                surface_set,
                0,
                image_info!(restir_surface_a_view),
            ),
            RestirSurfaceDescriptorBinding::restir_surface_b().write_image(
                surface_set,
                0,
                image_info!(restir_surface_b_view),
            ),
            RestirSurfaceDescriptorBinding::restir_surface_c().write_image(
                surface_set,
                0,
                image_info!(restir_surface_c_view),
            ),
            RestirSurfaceDescriptorBinding::restir_surface_d().write_image(
                surface_set,
                0,
                image_info!(restir_surface_d_view),
            ),
            RestirSurfaceDescriptorBinding::restir_history_surface_a().write_image(
                surface_set,
                0,
                image_info!(restir_history_surface_a_view),
            ),
            RestirSurfaceDescriptorBinding::restir_history_surface_b().write_image(
                surface_set,
                0,
                image_info!(restir_history_surface_b_view),
            ),
            RestirSurfaceDescriptorBinding::restir_history_surface_c().write_image(
                surface_set,
                0,
                image_info!(restir_history_surface_c_view),
            ),
            RestirSurfaceDescriptorBinding::restir_history_surface_d().write_image(
                surface_set,
                0,
                image_info!(restir_history_surface_d_view),
            ),
        ]);
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            gpu::renderer::render_passes::realtime_rt::SURFACE_SET_NUM,
            &[surface_set],
            None,
        );

        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            0,
            &record_ctx.shader_bindings.global_sets(frame_label),
            None,
        );

        // SHARC regular descriptor set 在 pass 创建时已一次性写入持久 buffer，这里每帧只 bind 到
        // SHARC_SET_NUM（= REALTIME_RT_SET_NUM + 1）。即使 SHARC Off 也要 bind：raygen 静态引用了这些 buffer。
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            gpu::renderer::render_passes::realtime_rt::SHARC_SET_NUM,
            &[self.sharc_descriptor_set.handle()],
            None,
        );
        // FIXME 这个变量废除了，现在只有 spp 1
        let spp = 1;
        let mut push_constant = gpu::renderer::render_passes::realtime_rt::PushConstants {
            spp_idx: 0,
            channel: pass_data.debug_channel,
            sky_sampling_mode: pass_data.sky_sampling_mode,
            sky_brightness: pass_data.sky_brightness,
            analytic_nee_enabled: u32::from(pass_data.analytic_nee_enabled),
            restir_di_mode: pass_data.restir_di_mode,
            restir_di_phase: RESTIR_DI_PHASE_PATH,
            restir_history_valid: u32::from(pass_data.restir_history_valid),
            sharc_mode: pass_data.sharc_mode,
            sharc_phase: SHARC_PHASE_NONE,
            sharc_capacity: pass_data.sharc_capacity,
            sharc_scene_scale: pass_data.sharc_scene_scale,
            restir_history_jitter_delta: gpu::Float2 {
                x: pass_data.restir_history_jitter_delta[0],
                y: pass_data.restir_history_jitter_delta[1],
            },
        };

        let trace_extent = [
            pass_data.single_frame_extent.width,
            pass_data.single_frame_extent.height,
            1,
        ];
        let shader_stages = vk::ShaderStageFlags::RAYGEN_KHR |
            vk::ShaderStageFlags::MISS_KHR |
            vk::ShaderStageFlags::ANY_HIT_KHR |
            vk::ShaderStageFlags::CLOSEST_HIT_KHR;

        let push_and_trace = |push_constant: &gpu::renderer::render_passes::realtime_rt::PushConstants,
                              extent: [u32; 3]| {
            cmd.cmd_push_constants(
                self.pipeline.pipeline_layout,
                shader_stages,
                0,
                BytesConvert::bytes_of(push_constant),
            );

            cmd.trace_rays(
                self.sbt.raygen_region(),
                self.sbt.miss_region(),
                self.sbt.hit_region(),
                self.sbt.callable_region(),
                extent,
            );
        };

        // 持久 cache 的入口等待初始化 fill 和上一帧 RT 读写；提交顺序及原子访问不能替代此依赖。
        let barrier_sharc_buffers = || {
            cmd.memory_barrier(&[vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR | vk::PipelineStageFlags2::CLEAR)
                .src_access_mask(
                    vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::TRANSFER_WRITE,
                )
                .dst_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR)
                .dst_access_mask(vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE)]);
        };

        let barrier_phase_images = || {
            let image_barriers = phase_images
                .iter()
                .map(|image| {
                    GfxImageBarrier::new()
                        .image(*image)
                        .image_aspect_flag(vk::ImageAspectFlags::COLOR)
                        .src_mask(
                            vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR,
                            vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::SHADER_READ,
                        )
                        .dst_mask(
                            vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR,
                            vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE,
                        )
                })
                .collect_vec();

            cmd.image_memory_barrier(vk::DependencyFlags::empty(), &image_barriers);
        };

        // 统一入口承接持久 cache 的初始化与上一帧访问；Off 的 shader 不消费缓存内容。
        barrier_sharc_buffers();

        // SHARC 维护阶段：先更新并固定历史快照，再合并/淘汰，最后供主路径查询。
        if pass_data.sharc_mode != SHARC_MODE_OFF {
            if pass_data.sharc_reset {
                // 清理要等待上一帧查询/维护及初始化 fill；不能只复用目的阶段为 RT 的入口 barrier。
                cmd.memory_barrier(&[vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR | vk::PipelineStageFlags2::CLEAR)
                    .src_access_mask(
                        vk::AccessFlags2::SHADER_READ |
                            vk::AccessFlags2::SHADER_WRITE |
                            vk::AccessFlags2::TRANSFER_WRITE,
                    )
                    .dst_stage_mask(vk::PipelineStageFlags2::CLEAR)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)]);
                for buffer in self.sharc_cache_buffers {
                    cmd.cmd_fill_buffer(buffer, 0, vk::WHOLE_SIZE, 0);
                }
                // 快照由后续 Snapshot 完整覆盖；这里只清三个 live cache，且在 Update 重采样前可见。
                barrier_sharc_buffers();
            }
            // Resolve 用 2D 网格覆盖 capacity：width 固定、height 上取整；多余线程在 shader 内按 entry index 越界返回。
            let resolve_width = SHARC_RESOLVE_DISPATCH_WIDTH.min(pass_data.sharc_capacity.max(1));
            let resolve_height = pass_data.sharc_capacity.div_ceil(resolve_width);
            let sharc_resolve_extent = [resolve_width, resolve_height, 1];

            // Update：在 render extent 上稀疏选像素跑独立 path，写 hash / accumulation。
            push_constant.sharc_phase = SHARC_PHASE_UPDATE;
            push_and_trace(&push_constant, trace_extent);
            barrier_sharc_buffers();

            // Snapshot 固定所有槽的来源；Resolve 的跨槽读取不能与其它 invocation 的淘汰/合并竞争。
            push_constant.sharc_phase = SHARC_PHASE_SNAPSHOT;
            push_and_trace(&push_constant, sharc_resolve_extent);
            barrier_sharc_buffers();

            // Resolve：按 entry 合并本帧 accumulation 到 resolved，并淘汰 stale entry、清空 accumulation。
            push_constant.sharc_phase = SHARC_PHASE_RESOLVE;
            push_and_trace(&push_constant, sharc_resolve_extent);
            barrier_sharc_buffers();

            push_constant.sharc_phase = SHARC_PHASE_NONE;
        }

        for spp_idx in 0..spp {
            push_constant.spp_idx = spp_idx;
            push_constant.restir_di_phase = RESTIR_DI_PHASE_PATH;

            // 在 spp 之间，需要插入一个 image barrier，确保上一次的写入被下一次读取到。
            if spp_idx != 0 {
                barrier_phase_images();
            }

            push_and_trace(&push_constant, trace_extent);

            if pass_data.restir_di_mode == RESTIR_DI_MODE_OFF {
                continue;
            }

            // ReSTIR DI 的 path phase 只生成 initial reservoir 和 surface key；temporal/spatial/final
            // 都依赖这些 storage image 的结果，因此每个 phase 之间必须显式插入 shader barrier。
            barrier_phase_images();
            if pass_data.restir_di_mode != RESTIR_DI_MODE_INITIAL_ONLY {
                push_constant.restir_di_phase = RESTIR_DI_PHASE_TEMPORAL;
                push_and_trace(&push_constant, trace_extent);
                barrier_phase_images();

                if pass_data.restir_di_mode == RESTIR_DI_MODE_TEMPORAL_SPATIAL {
                    push_constant.restir_di_phase = RESTIR_DI_PHASE_SPATIAL;
                    push_and_trace(&push_constant, trace_extent);
                    barrier_phase_images();
                }
            }

            push_constant.restir_di_phase = RESTIR_DI_PHASE_FINAL;
            push_and_trace(&push_constant, trace_extent);
        }

        cmd.end_label();
    }
}
