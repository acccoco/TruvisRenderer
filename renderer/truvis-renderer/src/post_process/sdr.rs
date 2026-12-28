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

use super::settings::SdrPostProcessSettings;

#[derive(DescriptorBinding)]
struct SdrDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _src_image: (),
    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _dst_image: (),
    #[binding = 2]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _exposure: (),
    #[binding = 3]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _agx_lut: (),
}

/// HDR 到 SDR 的 compute pass。
pub(crate) struct SdrPass {
    sdr_pass: ComputePass<gpu::renderer::render_passes::sdr::PushConstant, SdrDescriptorBinding>,
}

impl SdrPass {
    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let sdr_pass = ComputePass::new(
            gfx,
            global_descriptor_sets,
            gpu::renderer::render_passes::sdr::SET_NUM,
            c"main",
            ShaderArtifactPath::resolve("renderer", "post/sdr.slang").as_str(),
        );
        Self { sdr_pass }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.sdr_pass.destroy(gfx);
    }
}

pub(crate) struct SdrRgPass<'a> {
    pub exposure: RgImageHandle,
    pub agx_lut: RgImageHandle,
    pub sdr_pass: &'a SdrPass,
    pub frame: RenderFrameCtx<'a>,
    pub src_image: RgImageHandle,
    pub dst_image: RgImageHandle,
    pub src_image_extent: vk::Extent2D,
    pub dst_image_extent: vk::Extent2D,
    pub radiance_channel: bool,
    pub post_process: SdrPostProcessSettings,
}

impl RgPass for SdrRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.exposure, RgImageState::STORAGE_READ_COMPUTE);
        builder.read_image(self.agx_lut, RgImageState::SHADER_READ_COMPUTE);
        builder.read_image(self.src_image, RgImageState::STORAGE_READ_COMPUTE);
        builder.write_image(self.dst_image, RgImageState::STORAGE_WRITE_COMPUTE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let view = |handle: RgImageHandle| ctx.get_image_view(handle).expect("SdrRgPass: image view missing").handle();
        let general =
            |v: vk::ImageView| vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(v)];
        let descriptor_writes = [
            SdrDescriptorBinding::src_image().write_image(vk::DescriptorSet::null(), 0, general(view(self.src_image))),
            SdrDescriptorBinding::dst_image().write_image(vk::DescriptorSet::null(), 0, general(view(self.dst_image))),
            SdrDescriptorBinding::exposure().write_image(vk::DescriptorSet::null(), 0, general(view(self.exposure))),
            SdrDescriptorBinding::agx_lut().write_image(
                vk::DescriptorSet::null(),
                0,
                vec![
                    vk::DescriptorImageInfo::default()
                        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                        .image_view(view(self.agx_lut)),
                ],
            ),
        ];

        let grading = self.post_process.color_grading;
        let white_balance = grading.white_balance_matrix().transpose();
        self.sdr_pass.sdr_pass.exec(
            ctx.cmd,
            self.frame.frame_timing.frame_label(),
            self.frame.global_descriptors,
            &descriptor_writes,
            &gpu::renderer::render_passes::sdr::PushConstant {
                image_size: glam::uvec2(self.dst_image_extent.width, self.dst_image_extent.height).into(),
                src_size: glam::uvec2(self.src_image_extent.width, self.src_image_extent.height).into(),
                radiance_channel: self.radiance_channel as u32,
                tone_mapping_mode: self.post_process.tone_mapping as u32,
                exposure_mode: self.post_process.exposure.mode as u32,
                dither: self.post_process.dither as u32,
                manual_ev: self.post_process.exposure.manual_ev,
                auto_compensation_ev: self.post_process.exposure.auto_compensation_ev,
                contrast: grading.contrast,
                saturation: grading.saturation,
                white_balance_r: white_balance.x_axis.extend(0.0).into(),
                white_balance_g: white_balance.y_axis.extend(0.0).into(),
                white_balance_b: white_balance.z_axis.extend(0.0).into(),
                tonal_gains: grading.tonal_gains().into(),
                _padding_0: 0.0,
            },
            glam::uvec3(
                self.dst_image_extent.width.div_ceil(gpu::renderer::render_passes::sdr::SHADER_X as u32),
                self.dst_image_extent.height.div_ceil(gpu::renderer::render_passes::sdr::SHADER_Y as u32),
                1,
            ),
        );
    }
}
