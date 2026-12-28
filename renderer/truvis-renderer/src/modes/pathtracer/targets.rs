use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, SingleImageTarget, TargetImageDesc};
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::state::frame_state::FrameRenderState;

pub(crate) struct OfflineTargets {
    single_frame_image: PerFrameImageSet,
    accum_image: SingleImageTarget,
}

impl OfflineTargets {
    pub(crate) fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: FrameRenderState,
        frame_id: u64,
    ) -> Self {
        let storage_usage =
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED;
        let single_frame_image = PerFrameImageSet::new(
            gfx,
            images,
            TargetImageDesc {
                name_prefix: "offline-single-frame",
                format: frame_state.hdr_color_format,
                extent: frame_state.render_extent,
                usage: storage_usage,
            },
            frame_id,
        );
        let accum_image = SingleImageTarget::new(
            gfx,
            images,
            TargetImageDesc {
                name_prefix: "offline-accum",
                format: frame_state.hdr_color_format,
                extent: frame_state.render_extent,
                usage: storage_usage,
            },
            frame_id,
        );
        Self {
            single_frame_image,
            accum_image,
        }
    }

    pub(crate) fn rebuild(
        &mut self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: FrameRenderState,
        frame_id: u64,
    ) {
        self.destroy(gfx, images, DestroyReason::Resize);
        *self = Self::new(gfx, images, frame_state, frame_id);
    }

    pub(crate) fn destroy(&mut self, gfx: &Gfx, images: &mut GfxImageRegistry, reason: DestroyReason) {
        self.single_frame_image.destroy(gfx, images, reason);
        self.accum_image.destroy(gfx, images, reason);
    }

    #[inline]
    pub(crate) fn single_frame_image(&self, frame_label: FrameLabel) -> ImageTarget {
        self.single_frame_image.target(frame_label)
    }

    #[inline]
    pub(crate) fn accum_image(&self) -> ImageTarget {
        self.accum_image.target()
    }
}

impl Drop for OfflineTargets {
    fn drop(&mut self) {
        debug_assert!(self.single_frame_image.images().iter().all(|img| img.is_null()));
        debug_assert!(self.accum_image.target().image.is_null());
    }
}
