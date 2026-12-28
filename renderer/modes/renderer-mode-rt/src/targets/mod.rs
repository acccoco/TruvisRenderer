//! Realtime RT 私有工作图像与长期 SHARC / DLSS 输入资源。

mod dlss;
mod sharc;

use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry;
use truvis_render_runtime::state::frame_state::FrameRenderState;

pub use dlss::{DlssRrInputTargets, DlssSrInputTargets};
pub use sharc::SharcTargets;

/// 单帧 RT 输出工作图像（低分辨率 render extent）。
pub struct RtWorkingTargets {
    single_frame_rt: PerFrameImageSet,
}

impl RtWorkingTargets {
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
        let single_frame_rt = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "single-frame-rt",
                format: frame_state.hdr_color_format,
                extent: frame_state.render_extent,
                usage: storage_usage,
            },
            frame_id,
        );
        Self { single_frame_rt }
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
        self.single_frame_rt.destroy(resource_ctx, device_ctx, gfx_resource_registry, reason);
    }

    #[inline]
    pub fn single_frame_rt(&self, frame_label: FrameLabel) -> ImageTarget {
        self.single_frame_rt.target(frame_label)
    }
}

impl Drop for RtWorkingTargets {
    fn drop(&mut self) {
        debug_assert!(self.single_frame_rt.images().iter().all(|img| img.is_null()));
    }
}
