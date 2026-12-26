//! 实时光追 Pass 持有管线和描述符，按每帧传入的资源录制 GPU 命令。

mod descriptors;
mod graph;
mod pipeline;

use ash::vk;
use truvis_gfx::{
    basic::bytes::BytesConvert,
    commands::command_buffer::GfxCommandBuffer,
    descriptors::{
        descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout},
        descriptor_pool::GfxDescriptorPool,
    },
    resources::special_buffers::sbt_buffer::GfxSBTBuffer,
    utilities::descriptor_cursor::GfxDescriptorCursor,
};
use truvis_render_foundation::{
    handles::{GfxImageHandle, GfxImageViewHandle},
    render_scene_view::RenderSceneView,
};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_renderer_shader_binding::gpu;

use self::descriptors::{RealtimeRtDescriptorBinding, SharcDescriptorBinding};
use super::pipeline::GfxRtPipeline;

pub use graph::RealtimeRtRgPass;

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
}
impl RealtimeRtPass
{
    /// 单次调用录制本帧主路径与 SHARC 维护阶段；Runtime 必须已等待本 FIF 槽位完成。
    pub fn ray_trace(
        &self,
        record_ctx: &RenderPassRecordCtx<'_>,
        render_scene: &dyn RenderSceneView,
        cmd: &GfxCommandBuffer,
        pass_data: RealtimeRtPassData,
    )
    {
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
            ],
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
            sharc_mode: pass_data.sharc_mode,
            sharc_phase: SHARC_PHASE_NONE,
            sharc_capacity: pass_data.sharc_capacity,
            sharc_scene_scale: pass_data.sharc_scene_scale,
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
            push_and_trace(&push_constant, trace_extent);
        }

        cmd.end_label();
    }
}
