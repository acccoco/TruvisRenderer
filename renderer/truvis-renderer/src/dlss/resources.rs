use ash::vk;
use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use slotmap::Key;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image_view::GfxImageViewDesc;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::state::frame_state::FrameRenderState;

/// SR/RR 共用按 FIF 轮转的 HDR 输出。SR 固定曝光图像由所有帧只读共享，resize 时不重建。
pub(super) struct DlssTargets {
    output: PerFrameImageSet,
    exposure: ImageTarget,
}

impl DlssTargets {
    pub(super) fn new(gfx: &Gfx, images: &mut GfxImageRegistry, frame_state: FrameRenderState, frame_id: u64) -> Self {
        let desc = TargetImageDesc {
            name_prefix: "dlss-sr-exposure",
            format: vk::Format::R32_SFLOAT,
            extent: vk::Extent2D { width: 1, height: 1 },
            usage: vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
        };
        let name = format!("{}-{frame_id}", desc.name_prefix);
        let image = desc.create_image(gfx, &name);

        let bytes = 1.0_f32.to_ne_bytes();
        let stage_buffer = gfx.one_time_exec(|cmd| image.transfer_data(gfx, cmd, &bytes), "dlss-sr-exposure-upload");
        stage_buffer.destroy(gfx, DestroyReason::ScopeDrop);

        let image = images.register_image(image);
        let view = images.get_or_create_image_view(
            gfx,
            image,
            GfxImageViewDesc::new_2d(desc.format, vk::ImageAspectFlags::COLOR),
            name,
        );
        let exposure = ImageTarget {
            image,
            view,
            format: desc.format,
            extent: desc.extent,
        };
        let output = Self::create_output(gfx, images, frame_state, frame_id);
        Self { output, exposure }
    }

    pub(super) fn resize(
        &mut self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) {
        self.output.destroy(gfx, images, DestroyReason::Resize);
        self.output = Self::create_output(gfx, images, *frame_state, frame_id);
    }

    pub(super) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        let exposure = std::mem::take(&mut self.exposure);
        images.release_image_immediate(gfx, exposure.image, DestroyReason::Shutdown);
        self.output.destroy(gfx, images, DestroyReason::Shutdown);
    }

    pub(super) fn output(&self, frame_label: FrameLabel) -> ImageTarget {
        self.output.target(frame_label)
    }

    pub(super) fn exposure(&self) -> ImageTarget {
        self.exposure
    }

    fn create_output(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: FrameRenderState,
        frame_id: u64,
    ) -> PerFrameImageSet {
        PerFrameImageSet::new(
            gfx,
            images,
            TargetImageDesc {
                name_prefix: "dlss-output",
                format: frame_state.hdr_color_format,
                extent: frame_state.output_extent,
                usage: vk::ImageUsageFlags::STORAGE
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        )
    }
}

impl Drop for DlssTargets {
    fn drop(&mut self) {
        debug_assert!(self.exposure.image.is_null());
        debug_assert!(self.exposure.view.is_null());
    }
}
