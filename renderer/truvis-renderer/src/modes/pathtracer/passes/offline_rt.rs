use std::mem::size_of;
use std::sync::LazyLock;

use ash::vk::{self, Handle};
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::barrier::GfxImageBarrier;
use truvis_gfx::descriptors::DescriptorBinding;
use truvis_gfx::descriptors::descriptor::GfxDescriptorSetLayout;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::rt_pipeline::GfxRtPipeline;
use truvis_gfx::pipelines::shader::{GfxShaderGroupInfo, GfxShaderModuleCache, GfxShaderStageInfo};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::sbt_buffer::GfxSBTBuffer;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

#[derive(Debug, Clone, Copy, Enum)]
enum OfflineShaderStages {
    RayGen,
    SkyMiss,
    ShadowMiss,
    ClosestHit,
    TransAny,
}

impl OfflineShaderStages {
    fn index(self) -> usize {
        self.into_usize()
    }
}

static OFFLINE_SHADER_STAGES: LazyLock<EnumMap<OfflineShaderStages, GfxShaderStageInfo>> = LazyLock::new(|| {
    enum_map! {
        OfflineShaderStages::RayGen => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::RAYGEN_KHR,
            entry_point: c"main_ray_gen",
            path: ShaderArtifactPath::resolve("renderer", "offline_rt/raygen.slang"),
        },
        OfflineShaderStages::SkyMiss => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::MISS_KHR,
            entry_point: c"sky_miss",
            path: ShaderArtifactPath::resolve("renderer", "offline_rt/miss_sky.slang"),
        },
        OfflineShaderStages::ShadowMiss => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::MISS_KHR,
            entry_point: c"shadow_miss",
            path: ShaderArtifactPath::resolve("renderer", "offline_rt/miss_shadow.slang"),
        },
        OfflineShaderStages::ClosestHit => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            entry_point: c"main_closest_hit",
            path: ShaderArtifactPath::resolve("renderer", "offline_rt/closest_hit.slang"),
        },
        OfflineShaderStages::TransAny => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::ANY_HIT_KHR,
            entry_point: c"trans_any",
            path: ShaderArtifactPath::resolve("renderer", "offline_rt/any_hit.slang"),
        },
    }
});

#[derive(Debug, Clone, Copy, Enum)]
enum OfflineShaderGroups {
    RayGen,
    SkyMiss,
    ShadowMiss,
    Hit,
}

impl OfflineShaderGroups {
    const COUNT: usize = <Self as Enum>::LENGTH;

    fn index(self) -> usize {
        self.into_usize()
    }
}

static OFFLINE_SHADER_GROUPS: LazyLock<EnumMap<OfflineShaderGroups, GfxShaderGroupInfo>> = LazyLock::new(|| {
    enum_map! {
        OfflineShaderGroups::RayGen => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: OfflineShaderStages::RayGen.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        OfflineShaderGroups::SkyMiss => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: OfflineShaderStages::SkyMiss.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        OfflineShaderGroups::ShadowMiss => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: OfflineShaderStages::ShadowMiss.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        OfflineShaderGroups::Hit => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP,
            closest_hit: OfflineShaderStages::ClosestHit.index() as u32,
            any_hit: OfflineShaderStages::TransAny.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
    }
});

#[derive(DescriptorBinding)]
struct OfflineRtDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "ACCELERATION_STRUCTURE_KHR"]
    #[stage = "RAYGEN_KHR | CLOSEST_HIT_KHR | ANY_HIT_KHR | MISS_KHR"]
    #[count = 1]
    _tlas: (),

    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _rt_single_frame_output: (),
}

pub(crate) struct OfflineRtPass {
    pipeline: GfxRtPipeline,
    sbt: GfxSBTBuffer,
    _rt_descriptor_set_layout: GfxDescriptorSetLayout<OfflineRtDescriptorBinding>,
}

impl OfflineRtPass {
    pub(crate) fn new(gfx: &Gfx, render_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let mut shader_module_cache = GfxShaderModuleCache::new();
        let mut rt_pipeline = GfxRtPipeline {
            pipeline: vk::Pipeline::null(),
            pipeline_layout: vk::PipelineLayout::null(),
        };
        let stage_infos = OFFLINE_SHADER_STAGES
            .values()
            .map(|stage| {
                vk::PipelineShaderStageCreateInfo::default()
                    .module(shader_module_cache.get_or_load(gfx, stage.path()).handle())
                    .stage(stage.stage)
                    .name(stage.entry_point)
            })
            .collect_vec();

        let shader_groups = OFFLINE_SHADER_GROUPS
            .values()
            .map(|group| vk::RayTracingShaderGroupCreateInfoKHR {
                ty: group.ty,
                general_shader: group.general,
                any_hit_shader: group.any_hit,
                closest_hit_shader: group.closest_hit,
                intersection_shader: group.intersection,
                ..Default::default()
            })
            .collect_vec();

        let push_constant_range = vk::PushConstantRange::default()
            .stage_flags(
                vk::ShaderStageFlags::RAYGEN_KHR
                    | vk::ShaderStageFlags::MISS_KHR
                    | vk::ShaderStageFlags::ANY_HIT_KHR
                    | vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            )
            .offset(0)
            .size(size_of::<gpu::renderer::render_passes::offline_rt::PushConstants>() as u32);

        let rt_descriptor_set_layout = GfxDescriptorSetLayout::<OfflineRtDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "offline-rt-descriptor-set-layout",
        );

        let gfx_device = gfx.gfx_device();
        rt_pipeline.pipeline_layout = {
            let mut descriptor_set_layouts = render_descriptor_sets.global_set_layouts();
            descriptor_set_layouts.push(rt_descriptor_set_layout.handle());
            let pipeline_layout_ci = vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&descriptor_set_layouts)
                .push_constant_ranges(std::slice::from_ref(&push_constant_range));
            unsafe { gfx_device.create_pipeline_layout(&pipeline_layout_ci, None).unwrap() }
        };
        gfx_device.set_object_debug_name(rt_pipeline.pipeline_layout, "offline-rt-pipeline-layout");

        let pipeline_ci = vk::RayTracingPipelineCreateInfoKHR::default()
            .stages(&stage_infos)
            .groups(&shader_groups)
            .layout(rt_pipeline.pipeline_layout)
            .max_pipeline_ray_recursion_depth(2);

        rt_pipeline.pipeline = match unsafe {
            gfx_device.ray_tracing_pipeline().create_ray_tracing_pipelines(
                vk::DeferredOperationKHR::null(),
                vk::PipelineCache::null(),
                std::slice::from_ref(&pipeline_ci),
                None,
            )
        } {
            Ok(pipelines) => pipelines[0],
            Err((pipelines, error)) => {
                for pipeline in pipelines.into_iter().filter(|pipeline| !pipeline.is_null()) {
                    unsafe {
                        gfx_device.destroy_pipeline(pipeline, None);
                    }
                }
                panic!("failed to create offline ray tracing pipeline: {error:?}");
            }
        };
        gfx_device.set_object_debug_name(rt_pipeline.pipeline, "offline-rt-pipeline");

        let sbt = GfxSBTBuffer::from_shader_groups(
            gfx,
            rt_pipeline.pipeline,
            OfflineShaderGroups::COUNT as u32,
            OfflineShaderGroups::RayGen.index(),
            &[OfflineShaderGroups::SkyMiss.index(), OfflineShaderGroups::ShadowMiss.index()],
            &[OfflineShaderGroups::Hit.index()],
            &[],
            "offline-rt-sbt",
        );
        shader_module_cache.destroy(gfx);

        Self {
            pipeline: rt_pipeline,
            sbt,
            _rt_descriptor_set_layout: rt_descriptor_set_layout,
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        let Self {
            pipeline,
            sbt,
            _rt_descriptor_set_layout,
        } = self;
        pipeline.destroy(gfx);
        _rt_descriptor_set_layout.destroy(gfx);
        sbt.destroy(gfx, DestroyReason::Shutdown);
    }
}

pub(crate) struct OfflineRtRgPass<'a> {
    pub rt_pass: &'a OfflineRtPass,
    pub frame: RenderFrameCtx<'a>,
    pub single_frame_image: RgImageHandle,
    pub single_frame_extent: vk::Extent2D,
    pub spp_idx: u32,
    pub sample_jitter_px: glam::Vec2,
    pub debug_channel: u32,
    pub sky_sampling_mode: u32,
    pub sky_brightness: f32,
    pub analytic_nee_enabled: bool,
}

impl RgPass for OfflineRtRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.single_frame_image, RgImageState::STORAGE_WRITE_RAY_TRACING);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let frame_label = self.frame.frame_timing.frame_label();
        let Some(tlas) = self.frame.base_scene.tlas_handle(frame_label) else {
            return;
        };
        let (output_image, output_view) = ctx
            .get_image_and_view(self.single_frame_image)
            .expect("OfflineRtRgPass: single_frame_image not found");

        ctx.cmd.begin_label("Offline ray trace", glam::vec4(0.2, 0.8, 1.0, 1.0));
        ctx.cmd
            .cmd_bind_pipeline(vk::PipelineBindPoint::RAY_TRACING_KHR, self.rt_pass.pipeline.pipeline);
        ctx.cmd.push_descriptor_set(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.rt_pass.pipeline.pipeline_layout,
            gpu::renderer::render_passes::offline_rt::SET_NUM,
            &[
                OfflineRtDescriptorBinding::tlas().write_tals(vk::DescriptorSet::null(), 0, vec![tlas]),
                OfflineRtDescriptorBinding::rt_single_frame_output().write_image(
                    vk::DescriptorSet::null(),
                    0,
                    vec![
                        vk::DescriptorImageInfo::default()
                            .image_layout(vk::ImageLayout::GENERAL)
                            .image_view(output_view.handle()),
                    ],
                ),
            ],
        );
        ctx.cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::RAY_TRACING_KHR,
            self.rt_pass.pipeline.pipeline_layout,
            0,
            &self.frame.global_descriptors.global_sets(frame_label),
            None,
        );
        let push_constant = gpu::renderer::render_passes::offline_rt::PushConstants {
            spp_idx: self.spp_idx,
            channel: self.debug_channel,
            sky_sampling_mode: self.sky_sampling_mode,
            sky_brightness: self.sky_brightness,
            analytic_nee_enabled: u32::from(self.analytic_nee_enabled),
            _padding_0: 0,
            sample_jitter_px: self.sample_jitter_px.into(),
        };
        let shader_stages = vk::ShaderStageFlags::RAYGEN_KHR
            | vk::ShaderStageFlags::MISS_KHR
            | vk::ShaderStageFlags::ANY_HIT_KHR
            | vk::ShaderStageFlags::CLOSEST_HIT_KHR;
        ctx.cmd.cmd_push_constants(
            self.rt_pass.pipeline.pipeline_layout,
            shader_stages,
            0,
            BytesConvert::bytes_of(&push_constant),
        );
        ctx.cmd.trace_rays(
            self.rt_pass.sbt.raygen_region(),
            self.rt_pass.sbt.miss_region(),
            self.rt_pass.sbt.hit_region(),
            self.rt_pass.sbt.callable_region(),
            [self.single_frame_extent.width, self.single_frame_extent.height, 1],
        );

        let image_barrier = GfxImageBarrier::new()
            .image(output_image.handle())
            .image_aspect_flag(vk::ImageAspectFlags::COLOR)
            .src_mask(vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR, vk::AccessFlags2::SHADER_WRITE)
            .dst_mask(vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_STORAGE_READ);
        ctx.cmd.image_memory_barrier(vk::DependencyFlags::empty(), std::slice::from_ref(&image_barrier));
        ctx.cmd.end_label();
    }
}
