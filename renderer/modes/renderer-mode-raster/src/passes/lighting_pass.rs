use ash::vk;

use renderer_common::compute_pass::ComputePass;
use truvis_descriptor_layout_macro::DescriptorBinding;
use truvis_gfx::gfx::GfxDeviceCtx;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::{LightingPushConstants, SET_NUM};
use truvis_shader_manifest::ShaderArtifactPath;

#[derive(DescriptorBinding)]
struct DeferredLightingDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _albedo_metallic: (),

    #[binding = 1]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _normal_roughness: (),

    #[binding = 2]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _emissive: (),

    #[binding = 3]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _pick_id: (),

    #[binding = 4]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _depth: (),

    #[binding = 5]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _shadow_map: (),

    #[binding = 6]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _out_hdr_color: (),
}

/// 延迟 PBR + 阴影 + 环境光计算 Pass，输出标准线性 HDR 图像供公用后处理消费。
pub struct DeferredLightingPass {
    pass: ComputePass<LightingPushConstants, DeferredLightingDescriptorBinding>,
}

impl DeferredLightingPass {
    pub fn new(ctx: GfxDeviceCtx<'_>, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        Self {
            pass: ComputePass::new(
                ctx,
                global_descriptor_sets,
                SET_NUM,
                c"main",
                ShaderArtifactPath::resolve("renderer", "raster/deferred_lighting.slang").as_str(),
            ),
        }
    }

    pub fn destroy(self, ctx: GfxDeviceCtx<'_>) {
        self.pass.destroy(ctx);
    }
}

pub struct DeferredLightingRgPass<'a> {
    pub pass: &'a DeferredLightingPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
    pub albedo_metallic: RgImageHandle,
    pub normal_roughness: RgImageHandle,
    pub emissive: RgImageHandle,
    pub pick_id: RgImageHandle,
    pub depth: RgImageHandle,
    pub shadow_map: RgImageHandle,
    pub out_hdr_color: RgImageHandle,
    pub push_constants: LightingPushConstants,
}

impl RgPass for DeferredLightingRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.albedo_metallic, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.normal_roughness, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.emissive, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.pick_id, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.depth, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.shadow_map, RgImageState::SHADER_READ_COMPUTE);
        builder.write_image(self.out_hdr_color, RgImageState::STORAGE_WRITE_COMPUTE);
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
        let out_view_handle = ctx.get_image_view_handle(self.out_hdr_color).unwrap();
        let out_view = self.record_ctx.gfx_resource_registry.get_image_view(out_view_handle).unwrap().handle();

        let writes = [
            DeferredLightingDescriptorBinding::albedo_metallic().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.albedo_metallic),
            ),
            DeferredLightingDescriptorBinding::normal_roughness().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.normal_roughness),
            ),
            DeferredLightingDescriptorBinding::emissive().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.emissive),
            ),
            DeferredLightingDescriptorBinding::pick_id().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.pick_id),
            ),
            DeferredLightingDescriptorBinding::depth().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.depth),
            ),
            DeferredLightingDescriptorBinding::shadow_map().write_image(
                vk::DescriptorSet::null(),
                0,
                sampled_info(self.shadow_map),
            ),
            DeferredLightingDescriptorBinding::out_hdr_color().write_image(
                vk::DescriptorSet::null(),
                0,
                vec![
                    vk::DescriptorImageInfo::default()
                        .image_layout(vk::ImageLayout::GENERAL)
                        .image_view(out_view),
                ],
            ),
        ];

        self.pass.pass.exec(
            ctx.cmd,
            self.record_ctx.frame_timing.frame_label(),
            self.record_ctx.shader_bindings.global_descriptor_sets(),
            &writes,
            &self.push_constants,
            glam::uvec3(
                self.push_constants.image_size.x.div_ceil(8),
                self.push_constants.image_size.y.div_ceil(8),
                1,
            ),
        );
    }
}
