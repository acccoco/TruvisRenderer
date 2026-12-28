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
struct AccumDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _single_frame_input: (),

    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _accum_output: (),
}

/// 离线渐进累积 Compute Pass。
pub(crate) struct AccumPass {
    accum_pass: ComputePass<gpu::renderer::render_passes::post_accum::PushConstant, AccumDescriptorBinding>,
}

impl AccumPass {
    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        Self {
            accum_pass: ComputePass::new(
                gfx,
                global_descriptor_sets,
                gpu::renderer::render_passes::post_accum::SET_NUM,
                c"main",
                ShaderArtifactPath::resolve("renderer", "post/accum.slang").as_str(),
            ),
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.accum_pass.destroy(gfx);
    }
}

pub(crate) struct AccumRgPass<'a> {
    pub accum_pass: &'a AccumPass,
    pub frame: RenderFrameCtx<'a>,
    pub single_frame_image: RgImageHandle,
    pub accum_image: RgImageHandle,
    pub image_extent: vk::Extent2D,
    pub accum_frames: u32,
}

impl RgPass for AccumRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.single_frame_image, RgImageState::STORAGE_READ_COMPUTE);
        builder.read_write_image(self.accum_image, RgImageState::STORAGE_READ_WRITE_COMPUTE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let general = |handle: RgImageHandle| {
            let view = ctx.get_image_view(handle).expect("AccumRgPass: image view missing").handle();
            vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(view)]
        };
        let descriptor_writes = [
            AccumDescriptorBinding::single_frame_input().write_image(
                vk::DescriptorSet::null(),
                0,
                general(self.single_frame_image),
            ),
            AccumDescriptorBinding::accum_output().write_image(
                vk::DescriptorSet::null(),
                0,
                general(self.accum_image),
            ),
        ];
        self.accum_pass.accum_pass.exec(
            ctx.cmd,
            self.frame.frame_timing.frame_label(),
            self.frame.global_descriptors,
            &descriptor_writes,
            &gpu::renderer::render_passes::post_accum::PushConstant {
                image_size: glam::uvec2(self.image_extent.width, self.image_extent.height).into(),
                accum_frames: self.accum_frames,
                _padding_: 0,
            },
            glam::uvec3(
                self.image_extent.width.div_ceil(gpu::renderer::render_passes::post_accum::SHADER_X as u32),
                self.image_extent.height.div_ceil(gpu::renderer::render_passes::post_accum::SHADER_Y as u32),
                1,
            ),
        );
    }
}
