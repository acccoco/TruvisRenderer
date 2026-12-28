use ash::vk;

use truvis_descriptor_layout_macro::DescriptorBinding;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::GfxDeviceCtx;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_foundation::handles::GfxImageViewHandle;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

use crate::compute_pass::ComputePass;

pub struct ImageClearPassData {
    pub dst_image: GfxImageViewHandle,
    pub image_extent: vk::Extent2D,
    pub clear_color: glam::Vec4,
}

#[derive(DescriptorBinding)]
struct ImageClearDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _dst_image: (),
}

/// 单张 storage image 的确定颜色清理 compute pass。
pub struct ImageClearPass {
    clear_pass: ComputePass<gpu::renderer::render_passes::image_clear::PushConstant, ImageClearDescriptorBinding>,
}

impl ImageClearPass {
    pub fn new(ctx: GfxDeviceCtx<'_>, render_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let clear_pass =
            ComputePass::<gpu::renderer::render_passes::image_clear::PushConstant, ImageClearDescriptorBinding>::new(
                ctx,
                render_descriptor_sets,
                gpu::renderer::render_passes::image_clear::SET_NUM,
                c"main",
                ShaderArtifactPath::resolve("renderer", "post/image_clear.slang").as_str(),
            );
        Self { clear_pass }
    }

    pub fn destroy(self, ctx: GfxDeviceCtx<'_>) {
        self.clear_pass.destroy(ctx);
    }

    pub fn exec(&self, cmd: &GfxCommandBuffer, data: ImageClearPassData, record_ctx: &RenderPassRecordCtx<'_>) {
        let dst_view = record_ctx
            .gfx_resource_registry
            .get_image_view(data.dst_image)
            .expect("ImageClearPass: dst image view not found")
            .handle();
        let descriptor_writes = [ImageClearDescriptorBinding::dst_image().write_image(
            vk::DescriptorSet::null(),
            0,
            vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(dst_view)],
        )];
        let frame_label = record_ctx.frame_timing.frame_label();
        self.clear_pass.exec(
            cmd,
            frame_label,
            record_ctx.shader_bindings.global_descriptor_sets(),
            &descriptor_writes,
            &gpu::renderer::render_passes::image_clear::PushConstant {
                clear_color: data.clear_color.into(),
                image_size: glam::uvec2(data.image_extent.width, data.image_extent.height).into(),
                _padding_0: glam::UVec2::ZERO.into(),
            },
            glam::uvec3(
                data.image_extent.width.div_ceil(gpu::renderer::render_passes::image_clear::SHADER_X as u32),
                data.image_extent.height.div_ceil(gpu::renderer::render_passes::image_clear::SHADER_Y as u32),
                1,
            ),
        );
    }
}

pub struct ImageClearRgPass<'a> {
    pub clear_pass: &'a ImageClearPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
    pub dst_image: RgImageHandle,
    pub image_extent: vk::Extent2D,
    pub clear_color: glam::Vec4,
}

impl RgPass for ImageClearRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.dst_image, RgImageState::STORAGE_WRITE_COMPUTE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let dst_image = ctx.get_image_view_handle(self.dst_image).expect("ImageClearRgPass: dst_image not found");
        self.clear_pass.exec(
            ctx.cmd,
            ImageClearPassData {
                dst_image,
                image_extent: self.image_extent,
                clear_color: self.clear_color,
            },
            &self.record_ctx,
        );
    }
}
