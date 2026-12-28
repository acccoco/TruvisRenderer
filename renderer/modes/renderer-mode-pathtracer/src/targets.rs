//! 离线路径追踪模式私有图像目标（仅 `single_frame_image` 与持久 `accum_image`；SDR 输出由公用后处理拥有）。

use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, SingleImageTarget, TargetImageDesc};
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry;
use truvis_render_runtime::state::frame_state::FrameRenderState;

pub struct OfflineTargets {
    single_frame_image: PerFrameImageSet,
    accum_image: SingleImageTarget,
}

impl OfflineTargets {
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self {
        let storage_usage =
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED;
        let single_frame_image = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "offline-single-frame",
                format: frame_state.hdr_color_format,
                extent: frame_state.render_extent,
                usage: storage_usage,
            },
            frame_id,
        );
        let accum_image = SingleImageTarget::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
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

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) {
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, frame_state, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    ) {
        self.single_frame_image.destroy(resource_ctx, device_ctx, gfx_resource_registry, reason);
        self.accum_image.destroy(resource_ctx, device_ctx, gfx_resource_registry, reason);
    }

    #[inline]
    pub fn single_frame_image(&self, frame_label: FrameLabel) -> ImageTarget {
        self.single_frame_image.target(frame_label)
    }

    #[inline]
    pub fn accum_image(&self) -> ImageTarget {
        self.accum_image.target()
    }
}

impl Drop for OfflineTargets {
    fn drop(&mut self) {
        debug_assert!(self.single_frame_image.images().iter().all(|img| img.is_null()));
        debug_assert!(self.accum_image.target().image.is_null());
    }
}
