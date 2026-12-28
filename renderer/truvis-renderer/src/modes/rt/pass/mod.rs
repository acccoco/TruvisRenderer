//! 实时光追 Pass 持有管线和描述符，按每帧传入的资源录制 GPU 命令。

mod descriptors;
mod graph;
mod pipeline;

use ash::vk;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::descriptors::descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout};
use truvis_gfx::descriptors::descriptor_pool::GfxDescriptorPool;
use truvis_gfx::pipelines::rt_pipeline::GfxRtPipeline;
use truvis_gfx::resources::special_buffers::sbt_buffer::GfxSBTBuffer;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_runtime::RenderFrameCtx;
use truvis_renderer_shader_binding::gpu;

use self::descriptors::{RealtimeRtDescriptorBinding, SharcDescriptorBinding};
pub(crate) use self::graph::RealtimeRtRgPass;

pub(crate) struct RealtimeRtPass {
    pipeline: GfxRtPipeline,
    sbt: GfxSBTBuffer,
    _rt_descriptor_set_layout: GfxDescriptorSetLayout<RealtimeRtDescriptorBinding>,
    sharc_descriptor_set_layout: GfxDescriptorSetLayout<SharcDescriptorBinding>,
    sharc_descriptor_pool: GfxDescriptorPool,
    sharc_descriptor_set: GfxDescriptorSet<SharcDescriptorBinding>,
    sharc_cache_buffers: [vk::Buffer; 3],
}

impl RealtimeRtPass {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ray_trace(
        &self,
        frame: &RenderFrameCtx<'_>,
        cmd: &GfxCommandBuffer,
        single_frame_output_view: vk::ImageView,
        single_frame_extent: vk::Extent2D,
        debug_channel: u32,
        sky_sampling_mode: u32,
        sky_brightness: f32,
        analytic_nee_enabled: bool,
        sharc_mode: u32,
        sharc_capacity: u32,
        sharc_scene_scale: f32,
        sharc_reset: bool,
        gbuffer_a_view: vk::ImageView,
        gbuffer_b_view: vk::ImageView,
        gbuffer_c_view: vk::ImageView,
        depth_view: vk::ImageView,
        motion_vectors_view: vk::ImageView,
        rr_diffuse_albedo_view: vk::ImageView,
        rr_specular_albedo_view: vk::ImageView,
        rr_specular_hit_distance_view: vk::ImageView,
    ) {
        const SHARC_MODE_OFF: u32 = 0;
        const SHARC_PHASE_NONE: u32 = 0;
        const SHARC_PHASE_UPDATE: u32 = 1;
        const SHARC_PHASE_RESOLVE: u32 = 2;
        const SHARC_PHASE_SNAPSHOT: u32 = 3;
        const SHARC_RESOLVE_DISPATCH_WIDTH: u32 = 2048;

        let frame_label = frame.frame_timing.frame_label();
        let Some(tlas) = frame.base_scene.tlas_handle(frame_label) else {
            return;
        };

        let image_info =
            |view: vk::ImageView| vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(view)];

        cmd.begin_label("Ray trace", glam::vec4(0.0, 1.0, 0.0, 1.0));
        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::RAY_TRACING_KHR, self.pipeline.pipeline);
        cmd.push_descriptor_set(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            gpu::renderer::render_passes::realtime_rt::SET_NUM,
            &[
                RealtimeRtDescriptorBinding::tlas().write_tals(vk::DescriptorSet::null(), 0, vec![tlas]),
                RealtimeRtDescriptorBinding::rt_single_frame_output().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(single_frame_output_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_a().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(gbuffer_a_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_b().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(gbuffer_b_view),
                ),
                RealtimeRtDescriptorBinding::gbuffer_c().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(gbuffer_c_view),
                ),
                RealtimeRtDescriptorBinding::dlss_depth().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(depth_view),
                ),
                RealtimeRtDescriptorBinding::dlss_motion_vectors().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(motion_vectors_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_diffuse_albedo().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(rr_diffuse_albedo_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_specular_albedo().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(rr_specular_albedo_view),
                ),
                RealtimeRtDescriptorBinding::dlss_rr_specular_hit_distance().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    image_info(rr_specular_hit_distance_view),
                ),
            ],
        );
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            0,
            &frame.global_descriptors.global_sets(frame_label),
            None,
        );
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.pipeline.pipeline_layout,
            gpu::renderer::render_passes::realtime_rt::SHARC_SET_NUM,
            &[self.sharc_descriptor_set.handle()],
            None,
        );

        let mut push_constant = gpu::renderer::render_passes::realtime_rt::PushConstants {
            spp_idx: 0,
            channel: debug_channel,
            sky_sampling_mode,
            sky_brightness,
            analytic_nee_enabled: u32::from(analytic_nee_enabled),
            sharc_mode,
            sharc_phase: SHARC_PHASE_NONE,
            sharc_capacity,
            sharc_scene_scale,
        };
        let trace_extent = [single_frame_extent.width, single_frame_extent.height, 1];
        let shader_stages = vk::ShaderStageFlags::RAYGEN_KHR
            | vk::ShaderStageFlags::MISS_KHR
            | vk::ShaderStageFlags::ANY_HIT_KHR
            | vk::ShaderStageFlags::CLOSEST_HIT_KHR;

        let push_and_trace = |pc: &gpu::renderer::render_passes::realtime_rt::PushConstants, extent: [u32; 3]| {
            cmd.cmd_push_constants(self.pipeline.pipeline_layout, shader_stages, 0, BytesConvert::bytes_of(pc));
            cmd.trace_rays(
                self.sbt.raygen_region(),
                self.sbt.miss_region(),
                self.sbt.hit_region(),
                self.sbt.callable_region(),
                extent,
            );
        };

        let barrier_sharc_buffers = || {
            cmd.memory_barrier(&[vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR | vk::PipelineStageFlags2::CLEAR)
                .src_access_mask(
                    vk::AccessFlags2::SHADER_WRITE | vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::TRANSFER_WRITE,
                )
                .dst_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR)
                .dst_access_mask(vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE)]);
        };

        barrier_sharc_buffers();
        if sharc_mode != SHARC_MODE_OFF {
            if sharc_reset {
                cmd.memory_barrier(&[vk::MemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR | vk::PipelineStageFlags2::CLEAR)
                    .src_access_mask(
                        vk::AccessFlags2::SHADER_READ
                            | vk::AccessFlags2::SHADER_WRITE
                            | vk::AccessFlags2::TRANSFER_WRITE,
                    )
                    .dst_stage_mask(vk::PipelineStageFlags2::CLEAR)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)]);
                for buffer in self.sharc_cache_buffers {
                    cmd.cmd_fill_buffer(buffer, 0, vk::WHOLE_SIZE, 0);
                }
                barrier_sharc_buffers();
            }
            let resolve_width = SHARC_RESOLVE_DISPATCH_WIDTH.min(sharc_capacity.max(1));
            let resolve_height = sharc_capacity.div_ceil(resolve_width);
            let sharc_resolve_extent = [resolve_width, resolve_height, 1];

            push_constant.sharc_phase = SHARC_PHASE_UPDATE;
            push_and_trace(&push_constant, trace_extent);
            barrier_sharc_buffers();

            push_constant.sharc_phase = SHARC_PHASE_SNAPSHOT;
            push_and_trace(&push_constant, sharc_resolve_extent);
            barrier_sharc_buffers();

            push_constant.sharc_phase = SHARC_PHASE_RESOLVE;
            push_and_trace(&push_constant, sharc_resolve_extent);
            barrier_sharc_buffers();

            push_constant.sharc_phase = SHARC_PHASE_NONE;
        }

        push_and_trace(&push_constant, trace_extent);
        cmd.end_label();
    }
}
