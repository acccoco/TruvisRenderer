use std::sync::LazyLock;

use ash::vk::{self, Handle};
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;

use truvis_gfx::descriptors::descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout};
use truvis_gfx::descriptors::descriptor_pool::GfxDescriptorPool;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::rt_pipeline::GfxRtPipeline;
use truvis_gfx::pipelines::shader::{GfxShaderGroupInfo, GfxShaderModuleCache, GfxShaderStageInfo};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::sbt_buffer::GfxSBTBuffer;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

use super::RealtimeRtPass;
use super::descriptors::{RealtimeRtDescriptorBinding, SharcDescriptorBinding};

#[derive(Debug, Clone, Copy, Enum)]
enum ShaderStages {
    RayGen,
    SkyMiss,
    ShadowMiss,
    ClosestHit,
    TransAny,
}

impl ShaderStages {
    fn index(self) -> usize {
        self.into_usize()
    }
}

static SHADER_STAGES: LazyLock<EnumMap<ShaderStages, GfxShaderStageInfo>> = LazyLock::new(|| {
    enum_map! {
        ShaderStages::RayGen => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::RAYGEN_KHR,
            entry_point: c"main_ray_gen",
            path: ShaderArtifactPath::resolve("renderer", "realtime_rt/raygen.slang"),
        },
        ShaderStages::SkyMiss => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::MISS_KHR,
            entry_point: c"sky_miss",
            path: ShaderArtifactPath::resolve("renderer", "realtime_rt/miss_sky.slang"),
        },
        ShaderStages::ShadowMiss => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::MISS_KHR,
            entry_point: c"shadow_miss",
            path: ShaderArtifactPath::resolve("renderer", "realtime_rt/miss_shadow.slang"),
        },
        ShaderStages::ClosestHit => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            entry_point: c"main_closest_hit",
            path: ShaderArtifactPath::resolve("renderer", "realtime_rt/closest_hit.slang"),
        },
        ShaderStages::TransAny => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::ANY_HIT_KHR,
            entry_point: c"trans_any",
            path: ShaderArtifactPath::resolve("renderer", "realtime_rt/any_hit.slang"),
        },
    }
});

#[derive(Debug, Clone, Copy, Enum)]
enum ShaderGroups {
    RayGen,
    SkyMiss,
    ShadowMiss,
    Hit,
}

impl ShaderGroups {
    const COUNT: usize = <Self as Enum>::LENGTH;

    fn index(self) -> usize {
        self.into_usize()
    }
}

static SHADER_GROUPS: LazyLock<EnumMap<ShaderGroups, GfxShaderGroupInfo>> = LazyLock::new(|| {
    enum_map! {
        ShaderGroups::RayGen => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: ShaderStages::RayGen.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        ShaderGroups::SkyMiss => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: ShaderStages::SkyMiss.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        ShaderGroups::ShadowMiss => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::GENERAL,
            general: ShaderStages::ShadowMiss.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
        ShaderGroups::Hit => GfxShaderGroupInfo {
            ty: vk::RayTracingShaderGroupTypeKHR::TRIANGLES_HIT_GROUP,
            closest_hit: ShaderStages::ClosestHit.index() as u32,
            any_hit: ShaderStages::TransAny.index() as u32,
            ..GfxShaderGroupInfo::unused()
        },
    }
});

impl RealtimeRtPass {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        gfx: &Gfx,
        render_descriptor_sets: &GlobalDescriptorSets,
        sharc_hash_entries: vk::Buffer,
        sharc_accumulation: vk::Buffer,
        sharc_resolved: vk::Buffer,
        sharc_resolve_hash_entries: vk::Buffer,
        sharc_resolve_history: vk::Buffer,
    ) -> Self {
        assert!(
            unsafe {
                gfx.instance()
                    .ash_instance()
                    .get_physical_device_properties(gfx.physical_device().vk_handle())
            }
            .limits
            .max_bound_descriptor_sets
                > gpu::renderer::render_passes::realtime_rt::SHARC_SET_NUM,
            "Realtime RT requires global, RT and SHARC descriptor sets"
        );
        let mut shader_module_cache = GfxShaderModuleCache::new();
        let mut rt_pipeline = GfxRtPipeline {
            pipeline: vk::Pipeline::null(),
            pipeline_layout: vk::PipelineLayout::null(),
        };
        let stage_infos = SHADER_STAGES
            .values()
            .map(|stage| {
                vk::PipelineShaderStageCreateInfo::default()
                    .module(shader_module_cache.get_or_load(gfx, stage.path()).handle())
                    .stage(stage.stage)
                    .name(stage.entry_point)
            })
            .collect_vec();

        let shader_groups = SHADER_GROUPS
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
            .size(size_of::<gpu::renderer::render_passes::realtime_rt::PushConstants>() as u32);

        let rt_descriptor_set_layout = GfxDescriptorSetLayout::<RealtimeRtDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "realtime-rt-descriptor-set-layout",
        );
        let sharc_descriptor_set_layout = GfxDescriptorSetLayout::<SharcDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::empty(),
            "sharc-descriptor-set-layout",
        );

        let gfx_device = gfx.gfx_device();
        rt_pipeline.pipeline_layout = {
            let mut descriptor_set_layouts = render_descriptor_sets.global_set_layouts();
            descriptor_set_layouts.push(rt_descriptor_set_layout.handle());
            descriptor_set_layouts.push(sharc_descriptor_set_layout.handle());
            let pipeline_layout_ci = vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&descriptor_set_layouts)
                .push_constant_ranges(std::slice::from_ref(&push_constant_range));
            unsafe { gfx_device.create_pipeline_layout(&pipeline_layout_ci, None).unwrap() }
        };
        gfx_device.set_object_debug_name(rt_pipeline.pipeline_layout, "realtime-rt-pipeline-layout");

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
                panic!("failed to create ray tracing pipeline: {error:?}");
            }
        };
        gfx_device.set_object_debug_name(rt_pipeline.pipeline, "realtime-rt-pipeline");

        let sbt = GfxSBTBuffer::from_shader_groups(
            gfx,
            rt_pipeline.pipeline,
            ShaderGroups::COUNT as u32,
            ShaderGroups::RayGen.index(),
            &[ShaderGroups::SkyMiss.index(), ShaderGroups::ShadowMiss.index()],
            &[ShaderGroups::Hit.index()],
            &[],
            "realtime-rt-sbt",
        );

        let sharc_descriptor_pool = GfxDescriptorPool::new(
            gfx,
            vk::DescriptorPoolCreateFlags::empty(),
            1,
            &[vk::DescriptorPoolSize {
                ty: vk::DescriptorType::STORAGE_BUFFER,
                descriptor_count: 5,
            }],
            "sharc-descriptor-pool",
        );
        let sharc_descriptor_set = GfxDescriptorSet::<SharcDescriptorBinding>::new(
            gfx,
            &sharc_descriptor_pool,
            &sharc_descriptor_set_layout,
            "sharc-descriptor-set",
        );
        let sharc_buffer_info = |buffer: vk::Buffer| {
            vec![vk::DescriptorBufferInfo::default().buffer(buffer).offset(0).range(vk::WHOLE_SIZE)]
        };
        gfx_device.write_descriptor_sets(&[
            SharcDescriptorBinding::sharc_hash_entries().write_buffer(
                sharc_descriptor_set.handle(),
                0,
                sharc_buffer_info(sharc_hash_entries),
            ),
            SharcDescriptorBinding::sharc_accumulation().write_buffer(
                sharc_descriptor_set.handle(),
                0,
                sharc_buffer_info(sharc_accumulation),
            ),
            SharcDescriptorBinding::sharc_resolved().write_buffer(
                sharc_descriptor_set.handle(),
                0,
                sharc_buffer_info(sharc_resolved),
            ),
            SharcDescriptorBinding::sharc_resolve_hash_entries().write_buffer(
                sharc_descriptor_set.handle(),
                0,
                sharc_buffer_info(sharc_resolve_hash_entries),
            ),
            SharcDescriptorBinding::sharc_resolve_history().write_buffer(
                sharc_descriptor_set.handle(),
                0,
                sharc_buffer_info(sharc_resolve_history),
            ),
        ]);
        shader_module_cache.destroy(gfx);

        Self {
            pipeline: rt_pipeline,
            sbt,
            _rt_descriptor_set_layout: rt_descriptor_set_layout,
            sharc_descriptor_set_layout,
            sharc_descriptor_pool,
            sharc_descriptor_set,
            sharc_cache_buffers: [sharc_hash_entries, sharc_accumulation, sharc_resolved],
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        let Self {
            pipeline,
            sbt,
            _rt_descriptor_set_layout,
            sharc_descriptor_set_layout,
            sharc_descriptor_pool,
            sharc_descriptor_set: _,
            sharc_cache_buffers: _,
        } = self;
        pipeline.destroy(gfx);
        _rt_descriptor_set_layout.destroy(gfx);
        sharc_descriptor_pool.destroy(gfx);
        sharc_descriptor_set_layout.destroy(gfx);
        sbt.destroy(gfx, DestroyReason::Shutdown);
    }
}
