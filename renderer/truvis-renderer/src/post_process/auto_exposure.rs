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
struct ExposureDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _source: (),
    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _histogram: (),
    #[binding = 2]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "COMPUTE"]
    #[count = 1]
    _exposure: (),
}

#[derive(Clone, Copy)]
pub(crate) enum ExposureStage {
    Clear,
    Histogram,
    Reduce,
}

/// 同一测光算法的三个 kernel；资源和跨帧历史由 `SharedPostProcess` 拥有。
pub(crate) struct AutoExposurePass {
    kernels: [ComputePass<gpu::renderer::render_passes::auto_exposure::PushConstant, ExposureDescriptorBinding>; 3],
}

impl AutoExposurePass {
    pub(crate) fn new(gfx: &Gfx, descriptors: &GlobalDescriptorSets) -> Self {
        let paths = [
            "post/exposure_clear.slang",
            "post/exposure_histogram.slang",
            "post/exposure_reduce.slang",
        ];
        let kernels = paths.map(|path| {
            ComputePass::new(
                gfx,
                descriptors,
                gpu::renderer::render_passes::auto_exposure::SET_NUM,
                c"main",
                ShaderArtifactPath::resolve("renderer", path).as_str(),
            )
        });
        Self { kernels }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        for kernel in self.kernels {
            kernel.destroy(gfx);
        }
    }
}

pub(crate) struct AutoExposureRgPass<'a> {
    pub pass: &'a AutoExposurePass,
    pub stage: ExposureStage,
    pub frame: RenderFrameCtx<'a>,
    pub source: RgImageHandle,
    pub histogram: RgImageHandle,
    pub exposure: RgImageHandle,
    pub params: gpu::renderer::render_passes::auto_exposure::PushConstant,
}

impl RgPass for AutoExposureRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        match self.stage {
            ExposureStage::Clear => {
                builder.write_image(self.histogram, RgImageState::STORAGE_WRITE_COMPUTE);
            }
            ExposureStage::Histogram => {
                builder.read_image(self.source, RgImageState::STORAGE_READ_COMPUTE);
                builder.write_image(self.histogram, RgImageState::STORAGE_READ_WRITE_COMPUTE);
            }
            ExposureStage::Reduce => {
                builder.read_image(self.histogram, RgImageState::STORAGE_READ_COMPUTE);
                builder.write_image(self.exposure, RgImageState::STORAGE_READ_WRITE_COMPUTE);
            }
        }
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let bindings = [
            ExposureDescriptorBinding::source(),
            ExposureDescriptorBinding::histogram(),
            ExposureDescriptorBinding::exposure(),
        ];
        let handles = [self.source, self.histogram, self.exposure];
        let writes: Vec<_> = bindings
            .into_iter()
            .zip(handles)
            .map(|(binding, handle)| {
                let view = ctx.get_image_view(handle).expect("AutoExposureRgPass: image view missing").handle();
                binding.write_image(
                    vk::DescriptorSet::null(),
                    0,
                    vec![vk::DescriptorImageInfo::default().image_layout(vk::ImageLayout::GENERAL).image_view(view)],
                )
            })
            .collect();
        let dispatch = match self.stage {
            ExposureStage::Histogram => {
                glam::uvec3(self.params.image_size.x.div_ceil(16), self.params.image_size.y.div_ceil(16), 1)
            }
            _ => glam::UVec3::ONE,
        };
        self.pass.kernels[self.stage as usize].exec(
            ctx.cmd,
            self.frame.frame_timing.frame_label(),
            self.frame.global_descriptors,
            &writes,
            &self.params,
            dispatch,
        );
    }
}
