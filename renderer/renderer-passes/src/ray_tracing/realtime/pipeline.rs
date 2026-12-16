//! 实时光追管线的 shader 顺序、SBT、descriptor 分配和销毁。

use std::{rc::Rc, sync::LazyLock};

use ash::{vk, vk::Handle};
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;

use truvis_gfx::{
    descriptors::{
        descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout},
        descriptor_pool::{GfxDescriptorPool, GfxDescriptorPoolCreateInfo},
    },
    gfx::{GfxDeviceCtx, GfxDeviceInfoCtx, GfxResourceCtx},
    pipelines::shader::{GfxShaderGroupInfo, GfxShaderModuleCache, GfxShaderStageInfo},
    resources::{lifecycle::DestroyReason, special_buffers::sbt_buffer::GfxSBTBuffer},
    utilities::descriptor_cursor::GfxDescriptorCursor,
};
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

use super::{
    RealtimeRtPass,
    descriptors::{RealtimeRtDescriptorBinding, RestirSurfaceDescriptorBinding, SharcDescriptorBinding},
};
use crate::ray_tracing::pipeline::GfxRtPipeline;

/// Shader stage 的 enum 声明顺序就是 VkPipelineShaderStageCreateInfo 数组顺序；
/// shader group 通过这个顺序写入 stage index，新增或移动变体时必须同步检查下方 group 表。
#[derive(Debug, Clone, Copy, Enum)]
enum ShaderStages
{
    RayGen,
    SkyMiss,
    ShadowMiss,
    ClosestHit,
    TransAny,
}

impl ShaderStages
{
    fn index(self) -> usize
    {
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

// Shader group 的 enum 声明顺序同时决定 SBT region 索引；
// `GfxSBTBuffer::from_shader_groups` 的 raygen/miss/hit 参数必须和这里保持一致。
#[derive(Debug, Clone, Copy, Enum)]
enum ShaderGroups
{
    RayGen,
    SkyMiss,
    ShadowMiss,
    Hit,
}

impl ShaderGroups
{
    const COUNT: usize = <Self as Enum>::LENGTH;

    fn index(self) -> usize
    {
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

impl RealtimeRtPass
{
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        device_info_ctx: GfxDeviceInfoCtx<'_>,
        render_descriptor_sets: &GlobalDescriptorSets,
        sharc_hash_entries: vk::Buffer,
        sharc_accumulation: vk::Buffer,
        sharc_resolved: vk::Buffer,
        sharc_resolve_hash_entries: vk::Buffer,
        sharc_resolve_history: vk::Buffer,
    ) -> Self
    {
        assert!(
            unsafe {
                device_info_ctx
                    .instance()
                    .ash_instance()
                    .get_physical_device_properties(device_info_ctx.physical_device().vk_handle())
            }
            .limits
            .max_bound_descriptor_sets >
                gpu::renderer::render_passes::realtime_rt::SURFACE_SET_NUM,
            "Realtime RT requires global, RT, SHARC and surface descriptor sets"
        );
        let mut shader_module_cache = GfxShaderModuleCache::new();
        let mut rt_pipeline = GfxRtPipeline {
            pipeline: vk::Pipeline::null(),
            pipeline_layout: vk::PipelineLayout::null(),
        };
        let rt_descriptor_set_layout;
        let sbt;
        let sharc_descriptor_set_layout;
        let sharc_descriptor_pool;
        let sharc_descriptor_set;
        let surface_descriptor_set_layout;
        let surface_descriptor_pool;
        let surface_descriptor_sets;
        let stage_infos = SHADER_STAGES
            .values()
            .map(|stage| {
                vk::PipelineShaderStageCreateInfo::default()
                    .module(shader_module_cache.get_or_load(device_ctx, stage.path()).handle())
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
                vk::ShaderStageFlags::RAYGEN_KHR |
                    vk::ShaderStageFlags::MISS_KHR |
                    vk::ShaderStageFlags::ANY_HIT_KHR |
                    vk::ShaderStageFlags::CLOSEST_HIT_KHR,
            )
            .offset(0)
            .size(size_of::<gpu::renderer::render_passes::realtime_rt::PushConstants>() as u32);

        rt_descriptor_set_layout = GfxDescriptorSetLayout::<RealtimeRtDescriptorBinding>::new(
            device_ctx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "simple-rt-descriptor-set-layout",
        );
        // SHARC buffer 独立成 set：避免 realtime push set 超过 maxPushDescriptors，也避免一个 pipeline layout
        // 出现两个 push set（Vulkan 不允许）。因此这里用 **regular** set（无 PUSH_DESCRIPTOR flag）。
        sharc_descriptor_set_layout = GfxDescriptorSetLayout::<SharcDescriptorBinding>::new(
            device_ctx,
            vk::DescriptorSetLayoutCreateFlags::empty(),
            "sharc-descriptor-set-layout",
        );

        surface_descriptor_set_layout = GfxDescriptorSetLayout::<RestirSurfaceDescriptorBinding>::new(
            device_ctx,
            vk::DescriptorSetLayoutCreateFlags::empty(),
            "restir-surface-descriptor-set-layout",
        );

        rt_pipeline.pipeline_layout = {
            // set 顺序与 shader ABI 一致：global、RT push、SHARC regular、surface regular。
            let mut descriptor_set_layouts = render_descriptor_sets.global_set_layouts();
            descriptor_set_layouts.push(rt_descriptor_set_layout.handle());
            descriptor_set_layouts.push(sharc_descriptor_set_layout.handle());
            descriptor_set_layouts.push(surface_descriptor_set_layout.handle());
            let pipeline_layout_ci = vk::PipelineLayoutCreateInfo::default()
                .set_layouts(&descriptor_set_layouts)
                .push_constant_ranges(std::slice::from_ref(&push_constant_range));

            unsafe { device_ctx.device().create_pipeline_layout(&pipeline_layout_ci, None).unwrap() }
        };
        device_ctx.device().set_object_debug_name(rt_pipeline.pipeline_layout, "simple-rt-pipeline-layout");
        let pipeline_ci = vk::RayTracingPipelineCreateInfoKHR::default()
            .stages(&stage_infos)
            .groups(&shader_groups)
            .layout(rt_pipeline.pipeline_layout)
            // 这个仅仅是用来分配栈内存的，并不会在超过递归深度后让调用被丢弃
            // 需要手动跟踪递归深度
            .max_pipeline_ray_recursion_depth(2);

        rt_pipeline.pipeline = match unsafe {
            device_ctx.device().ray_tracing_pipeline().create_ray_tracing_pipelines(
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
                        device_ctx.device().destroy_pipeline(pipeline, None);
                    }
                }
                panic!("failed to create ray tracing pipeline: {error:?}");
            }
        };
        device_ctx.device().set_object_debug_name(rt_pipeline.pipeline, "simple-rt-pipeline");

        sbt = GfxSBTBuffer::from_shader_groups(
            resource_ctx,
            device_ctx,
            device_info_ctx,
            rt_pipeline.pipeline,
            ShaderGroups::COUNT as u32,
            ShaderGroups::RayGen.index(),
            &[ShaderGroups::SkyMiss.index(), ShaderGroups::ShadowMiss.index()],
            &[ShaderGroups::Hit.index()],
            &[],
            "simple-rt-sbt",
        );

        surface_descriptor_pool = GfxDescriptorPool::new(
            device_ctx,
            Rc::new(GfxDescriptorPoolCreateInfo::new(
                vk::DescriptorPoolCreateFlags::empty(),
                FrameLabel::COUNT as u32,
                vec![vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_IMAGE,
                    descriptor_count: 8 * FrameLabel::COUNT as u32,
                }],
            )),
            "restir-surface-descriptor-pool",
        );
        surface_descriptor_sets = std::array::from_fn(|slot| {
            GfxDescriptorSet::<RestirSurfaceDescriptorBinding>::new(
                device_ctx,
                &surface_descriptor_pool,
                &surface_descriptor_set_layout,
                format!("restir-surface-descriptor-set-{slot}"),
            )
        });

        // SHARC regular descriptor set：分配一次并写入持久 buffer，之后每帧只 bind 不再更新。
        // SHARC buffer 由 Renderer 层 SharcTargets 拥有，不随帧/resize 变化，所以这种「一次写入」是安全的。
        sharc_descriptor_pool = GfxDescriptorPool::new(
            device_ctx,
            Rc::new(GfxDescriptorPoolCreateInfo::new(
                vk::DescriptorPoolCreateFlags::empty(),
                1,
                vec![vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_BUFFER,
                    descriptor_count: 5,
                }],
            )),
            "sharc-descriptor-pool",
        );
        sharc_descriptor_set = GfxDescriptorSet::<SharcDescriptorBinding>::new(
            device_ctx,
            &sharc_descriptor_pool,
            &sharc_descriptor_set_layout,
            "sharc-descriptor-set",
        );
        let sharc_buffer_info = |buffer: vk::Buffer| {
            vec![vk::DescriptorBufferInfo::default().buffer(buffer).offset(0).range(vk::WHOLE_SIZE)]
        };
        device_ctx.device().write_descriptor_sets(&[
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
        shader_module_cache.destroy(device_ctx);

        Self {
            pipeline: rt_pipeline,
            sbt: sbt,
            _rt_descriptor_set_layout: rt_descriptor_set_layout,
            sharc_descriptor_set_layout: sharc_descriptor_set_layout,
            sharc_descriptor_pool: sharc_descriptor_pool,
            sharc_descriptor_set: sharc_descriptor_set,
            sharc_cache_buffers: [sharc_hash_entries, sharc_accumulation, sharc_resolved],
            surface_descriptor_set_layout: surface_descriptor_set_layout,
            surface_descriptor_pool: surface_descriptor_pool,
            surface_descriptor_sets: surface_descriptor_sets,
        }
    }

    pub fn destroy(self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>)
    {
        let Self {
            pipeline,
            sbt,
            _rt_descriptor_set_layout,
            sharc_descriptor_set_layout,
            sharc_descriptor_pool,
            sharc_descriptor_set: _sharc_descriptor_set,
            sharc_cache_buffers: _,
            surface_descriptor_set_layout,
            surface_descriptor_pool,
            surface_descriptor_sets: _surface_descriptor_sets,
        } = self;
        pipeline.destroy(device_ctx);
        _rt_descriptor_set_layout.destroy(device_ctx);
        // descriptor set 跟随 pool 释放；显式释放 pool 与 layout。
        surface_descriptor_pool.destroy(device_ctx);
        surface_descriptor_set_layout.destroy(device_ctx);
        sharc_descriptor_pool.destroy(device_ctx);
        sharc_descriptor_set_layout.destroy(device_ctx);
        // SBT buffer 释放后的诊断日志即使失败，也不阻断其他 native 对象的回收。
        sbt.destroy(resource_ctx, DestroyReason::Shutdown);
    }
}
