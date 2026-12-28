//! Realtime RT GBuffer（A: normal+roughness, B: world_pos+linear_depth, C: albedo+metallic）。

use ash::vk;

use renderer_kit::targets::{PerFrameImageSet, TargetImageDesc};
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::handles::{GfxImageHandle, GfxImageViewHandle};
use truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry;

pub struct GBuffer {
    a: PerFrameImageSet,
    b: PerFrameImageSet,
    c: PerFrameImageSet,
    extent: vk::Extent2D,
}

impl GBuffer {
    pub const A_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const B_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const C_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        extent: vk::Extent2D,
        frame_id: u64,
    ) -> Self {
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        let a = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "gbuffer-a",
                format: Self::A_FORMAT,
                extent,
                usage,
            },
            frame_id,
        );
        let b = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "gbuffer-b",
                format: Self::B_FORMAT,
                extent,
                usage,
            },
            frame_id,
        );
        let c = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "gbuffer-c",
                format: Self::C_FORMAT,
                extent,
                usage,
            },
            frame_id,
        );
        Self { a, b, c, extent }
    }

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        extent: vk::Extent2D,
        frame_id: u64,
    ) {
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, extent, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    ) {
        PerFrameImageSet::destroy_all(
            &mut [&mut self.a, &mut self.b, &mut self.c],
            resource_ctx,
            device_ctx,
            gfx_resource_registry,
            reason,
        );
    }

    #[inline]
    pub fn a_handle(&self, frame_label: FrameLabel) -> (GfxImageHandle, GfxImageViewHandle) {
        let target = self.a.target(frame_label);
        (target.image, target.view)
    }

    #[inline]
    pub fn b_handle(&self, frame_label: FrameLabel) -> (GfxImageHandle, GfxImageViewHandle) {
        let target = self.b.target(frame_label);
        (target.image, target.view)
    }

    #[inline]
    pub fn c_handle(&self, frame_label: FrameLabel) -> (GfxImageHandle, GfxImageViewHandle) {
        let target = self.c.target(frame_label);
        (target.image, target.view)
    }

    #[inline]
    pub fn extent(&self) -> vk::Extent2D {
        self.extent
    }
}
