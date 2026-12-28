use ash::vk;

use renderer_kit::picking::{CompletedPick, PickQuery};
use truvis_descriptor_layout_macro::DescriptorBinding;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxResourceCtx};
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::picking::{
    RayQueryPickPushConstants, SET_NUM,
};
use truvis_shader_manifest::ShaderArtifactPath;
use truvis_world::GameWorld;

use crate::compute_pass::ComputePass;
use crate::picking::PickReadbackRing;

#[derive(DescriptorBinding)]
struct RayQueryPickDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "ACCELERATION_STRUCTURE_KHR"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _tlas: (),

    #[binding = 1]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _queries: (),

    #[binding = 2]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _hits: (),
}

/// 基于 Inline RayQuery 的公用异步拾取器（供实时光追与离线路径追踪直接复用）。
pub struct RayQueryPicker {
    pass: ComputePass<RayQueryPickPushConstants, RayQueryPickDescriptorBinding>,
    ring: PickReadbackRing,
}

impl RayQueryPicker {
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        global_descriptor_sets: &GlobalDescriptorSets,
    ) -> Self {
        let pass = ComputePass::new(
            device_ctx,
            global_descriptor_sets,
            SET_NUM,
            c"main",
            ShaderArtifactPath::resolve("renderer", "picking/ray_query_pick.slang").as_str(),
        );
        let ring = PickReadbackRing::new(resource_ctx, "ray-query-pick");
        Self { pass, ring }
    }

    pub fn queue_queries(&mut self, frame_id: u64, queries: &[PickQuery]) {
        self.ring.queue_queries(frame_id, queries);
    }

    pub fn upload_pending(&mut self, resource_ctx: GfxResourceCtx<'_>, frame_label: FrameLabel) {
        self.ring.upload_pending(resource_ctx, frame_label);
    }

    pub fn harvest(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick> {
        self.ring.harvest(resource_ctx, completed_frame_id, world, base_scene)
    }

    pub fn finish_submitted(&mut self, pass_executed: bool) {
        self.ring.finish_submitted(pass_executed);
    }

    /// 若当前帧存在待处理查询且 TLAS 有效，将 RayQuery 拾取 + 回读拷贝加入 RenderGraph。
    /// 返回是否实际加入了 pass。
    pub fn contribute_pass<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        record_ctx: RenderPassRecordCtx<'a>,
        render_scene: &'a dyn RenderSceneView,
    ) -> bool {
        let Some((frame_label, query_count)) = self.ring.active_batch() else {
            return false;
        };
        let Some(tlas) = render_scene.tlas_handle(frame_label) else {
            return false;
        };
        graph.add_pass(
            "ray-query-pick",
            RayQueryPickRgPass {
                picker: self,
                record_ctx,
                tlas,
                frame_label,
                query_count,
            },
        );
        true
    }

    pub fn destroy(mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        self.ring.destroy(resource_ctx);
        self.pass.destroy(device_ctx);
    }
}

struct RayQueryPickRgPass<'a> {
    picker: &'a RayQueryPicker,
    record_ctx: RenderPassRecordCtx<'a>,
    tlas: vk::AccelerationStructureKHR,
    frame_label: FrameLabel,
    query_count: u32,
}

impl RgPass for RayQueryPickRgPass<'_> {
    fn setup(&mut self, _builder: &mut RgPassBuilder) {}

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let writes = [
            RayQueryPickDescriptorBinding::tlas().write_tals(vk::DescriptorSet::null(), 0, vec![self.tlas]),
            RayQueryPickDescriptorBinding::queries().write_buffer(
                vk::DescriptorSet::null(),
                0,
                vec![vk::DescriptorBufferInfo::default()
                    .buffer(self.picker.ring.query_buffer(self.frame_label))
                    .offset(0)
                    .range(vk::WHOLE_SIZE)],
            ),
            RayQueryPickDescriptorBinding::hits().write_buffer(
                vk::DescriptorSet::null(),
                0,
                vec![vk::DescriptorBufferInfo::default()
                    .buffer(self.picker.ring.raw_hit_buffer(self.frame_label))
                    .offset(0)
                    .range(vk::WHOLE_SIZE)],
            ),
        ];
        let push = RayQueryPickPushConstants {
            query_count: self.query_count,
            _padding_0: 0,
            _padding_1: 0,
            _padding_2: 0,
        };
        self.picker
            .ring
            .record_pre_dispatch_barrier(ctx.cmd, self.frame_label, self.query_count);
        self.picker.pass.exec(
            ctx.cmd,
            self.frame_label,
            self.record_ctx.shader_bindings.global_descriptor_sets(),
            &writes,
            &push,
            glam::uvec3(self.query_count.div_ceil(32), 1, 1),
        );
        self.picker
            .ring
            .record_copy_to_readback(ctx.cmd, self.frame_label, self.query_count);
    }
}
