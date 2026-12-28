use ash::vk;

use renderer_common::compute_pass::ComputePass;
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

pub struct AccumPassData {
    pub single_frame_image: GfxImageViewHandle,
    pub accum_image: GfxImageViewHandle,
    pub image_size: vk::Extent2D,
    pub accum_frames: u32,
}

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
pub struct AccumPass {
    accum_pass: ComputePass<gpu::renderer::render_passes::post_accum::PushConstant, AccumDescriptorBinding>,
}

impl AccumPass {
    pub fn new(ctx: GfxDeviceCtx<'_>, render_descriptor_sets: &GlobalDescriptorSets) -> Self {
        Self {
            accum_pass: ComputePass::new(
                ctx,
                render_descriptor_sets,
                gpu::renderer::render_passes::post_accum::SET_NUM,
                c"main",
                ShaderArtifactPath::resolve("renderer", "post/accum.slang").as_str(),
            ),
        }
    }

    pub fn destroy(self, ctx: GfxDeviceCtx<'_>) {
        self.accum_pass.destroy(ctx);
    }

    pub fn exec(&self, cmd: &GfxCommandBuffer, data: AccumPassData, record_ctx: &RenderPassRecordCtx<'_>) {
        let image_view = |handle| {
            record_ctx.gfx_resource_registry.get_image_view(handle).expect("AccumPass: image view not found").handle()
        };
        let image_info =
            |view| vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(view)];
        let descriptor_writes = [
            AccumDescriptorBinding::single_frame_input().write_image(
                vk::DescriptorSet::null(),
                0,
                image_info(image_view(data.single_frame_image)),
            ),
            AccumDescriptorBinding::accum_output().write_image(
                vk::DescriptorSet::null(),
                0,
                image_info(image_view(data.accum_image)),
            ),
        ];
        let frame_label = record_ctx.frame_timing.frame_label();
        self.accum_pass.exec(
            cmd,
            frame_label,
            record_ctx.shader_bindings.global_descriptor_sets(),
            &descriptor_writes,
            &gpu::renderer::render_passes::post_accum::PushConstant {
                image_size: glam::uvec2(data.image_size.width, data.image_size.height).into(),
                accum_frames: data.accum_frames,
                _padding_: 0,
            },
            glam::uvec3(
                data.image_size.width.div_ceil(gpu::renderer::render_passes::post_accum::SHADER_X as u32),
                data.image_size.height.div_ceil(gpu::renderer::render_passes::post_accum::SHADER_Y as u32),
                1,
            ),
        );
    }
}

pub struct AccumRgPass<'a> {
    pub accum_pass: &'a AccumPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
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
        let single_frame_view_handle = ctx.get_image_view_handle(self.single_frame_image).unwrap();
        let accum_view_handle = ctx.get_image_view_handle(self.accum_image).unwrap();
        self.accum_pass.exec(
            ctx.cmd,
            AccumPassData {
                single_frame_image: single_frame_view_handle,
                accum_image: accum_view_handle,
                image_size: self.image_extent,
                accum_frames: self.accum_frames,
            },
            &self.record_ctx,
        );
    }
}
