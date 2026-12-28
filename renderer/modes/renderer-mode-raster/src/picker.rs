use ash::vk;

use renderer_common::compute_pass::ComputePass;
use renderer_common::picking::PickReadbackRing;
use renderer_kit::picking::{CompletedPick, PickQuery};
use truvis_descriptor_layout_macro::DescriptorBinding;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxResourceCtx};
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_graph::render_graph::{
    RenderGraphBuilder, RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext,
};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::picking::{
    RasterIdPickPushConstants, SET_NUM,
};
use truvis_shader_manifest::ShaderArtifactPath;
use truvis_world::GameWorld;

#[derive(DescriptorBinding)]
struct RasterIdPickDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _pick_id: (),

    #[binding = 1]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _depth: (),

    #[binding = 2]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _normal_roughness: (),

    #[binding = 3]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _queries: (),

    #[binding = 4]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _hits: (),
}

/// 基于 GBuffer PickID + Depth + Normal 联合读取的光栅化专属异步拾取器。
pub struct RasterIdPicker {
    pass: ComputePass<RasterIdPickPushConstants, RasterIdPickDescriptorBinding>,
    ring: PickReadbackRing,
}

impl RasterIdPicker {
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
            ShaderArtifactPath::resolve("renderer", "picking/raster_id_pick.slang").as_str(),
        );
        let ring = PickReadbackRing::new(resource_ctx, "raster-id-pick");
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

    #[allow(clippy::too_many_arguments)]
    pub fn contribute_pass<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        record_ctx: RenderPassRecordCtx<'a>,
        pick_id: RgImageHandle,
        depth: RgImageHandle,
        normal_roughness: RgImageHandle,
        extent: vk::Extent2D,
    ) -> bool {
        let Some((frame_label, query_count)) = self.ring.active_batch() else {
            return false;
        };
        graph.add_pass(
            "raster-id-pick",
            RasterIdPickRgPass {
                picker: self,
                record_ctx,
                pick_id,
                depth,
                normal_roughness,
                extent,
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

struct RasterIdPickRgPass<'a> {
    picker: &'a RasterIdPicker,
    record_ctx: RenderPassRecordCtx<'a>,
    pick_id: RgImageHandle,
    depth: RgImageHandle,
    normal_roughness: RgImageHandle,
    extent: vk::Extent2D,
    frame_label: FrameLabel,
    query_count: u32,
}

impl RgPass for RasterIdPickRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.pick_id, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.depth, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.normal_roughness, RgImageState::SHADER_READ_COMPUTE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let sampled_info = |handle: RgImageHandle| {
            let view_handle = ctx.get_image_view_handle(handle).unwrap();
            let view = self.record_ctx.gfx_resource_registry.get_image_view(view_handle).unwrap().handle();
            vec![
                vk::DescriptorImageInfo::default()
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .image_view(view),
            ]
        };

        let writes = [
            RasterIdPickDescriptorBinding::pick_id().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.pick_id),
            ),
            RasterIdPickDescriptorBinding::depth().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.depth),
            ),
            RasterIdPickDescriptorBinding::normal_roughness().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.normal_roughness),
            ),
            RasterIdPickDescriptorBinding::queries().write_buffer(
                vk::DescriptorSet::null(),
                0,
                vec![vk::DescriptorBufferInfo::default()
                    .buffer(self.picker.ring.query_buffer(self.frame_label))
                    .offset(0)
                    .range(vk::WHOLE_SIZE)],
            ),
            RasterIdPickDescriptorBinding::hits().write_buffer(
                vk::DescriptorSet::null(),
                0,
                vec![vk::DescriptorBufferInfo::default()
                    .buffer(self.picker.ring.raw_hit_buffer(self.frame_label))
                    .offset(0)
                    .range(vk::WHOLE_SIZE)],
            ),
        ];

        let push = RasterIdPickPushConstants {
            image_size: glam::uvec2(self.extent.width, self.extent.height).into(),
            query_count: self.query_count,
            _padding_0: 0,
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
