use ash::vk;

use renderer_kit::ComputePass;
use truvis_gfx::descriptors::DescriptorBinding;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

#[derive(DescriptorBinding)]
struct ImageClearDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _dst_image: (),
}

/// 单张 storage image 的确定颜色清理 compute pass。
pub(crate) struct ImageClearPass {
    clear_pass: ComputePass<gpu::renderer::render_passes::image_clear::PushConstant, ImageClearDescriptorBinding>,
}

impl ImageClearPass {
    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let clear_pass = ComputePass::new(
            gfx,
            global_descriptor_sets,
            gpu::renderer::render_passes::image_clear::SET_NUM,
            c"main",
            ShaderArtifactPath::resolve("renderer", "post/image_clear.slang").as_str(),
        );
        Self { clear_pass }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.clear_pass.destroy(gfx);
    }
}

pub(crate) struct ImageClearRgPass<'a> {
    pub clear_pass: &'a ImageClearPass,
    pub frame: RenderFrameCtx<'a>,
    pub dst_image: RgImageHandle,
    pub image_extent: vk::Extent2D,
    pub clear_color: glam::Vec4,
}

impl RgPass for ImageClearRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.dst_image, RgImageState::STORAGE_WRITE_COMPUTE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let dst_view = ctx.get_image_view(self.dst_image).expect("ImageClearRgPass: dst_image not found").handle();
        let descriptor_writes = [ImageClearDescriptorBinding::dst_image().write_image(
            vk::DescriptorSet::null(),
            0,
            vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(dst_view)],
        )];
        self.clear_pass.clear_pass.exec(
            ctx.cmd,
            self.frame.frame_timing.frame_label(),
            self.frame.global_descriptors,
            &descriptor_writes,
            &gpu::renderer::render_passes::image_clear::PushConstant {
                clear_color: self.clear_color.into(),
                image_size: glam::uvec2(self.image_extent.width, self.image_extent.height).into(),
                _padding_0: glam::UVec2::ZERO.into(),
            },
            glam::uvec3(
                self.image_extent.width.div_ceil(gpu::renderer::render_passes::image_clear::SHADER_X as u32),
                self.image_extent.height.div_ceil(gpu::renderer::render_passes::image_clear::SHADER_Y as u32),
                1,
            ),
        );
    }
}
