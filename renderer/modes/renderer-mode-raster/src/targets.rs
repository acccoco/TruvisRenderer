use ash::vk;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::{RenderRuntimeInitCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx};

/// 光栅模式私有的 GBuffer、拾取 ID、深度、主阴影贴图与线性 HDR 图像集合。
pub struct RasterTargets {
    pub albedo_metallic: PerFrameImageSet,
    pub normal_roughness: PerFrameImageSet,
    pub emissive: PerFrameImageSet,
    pub pick_id: PerFrameImageSet,
    pub depth: PerFrameImageSet,
    pub hdr_color: PerFrameImageSet,
    /// 固定 2048x2048 阴影贴图，不随窗口 resize 重建。
    pub shadow_map: PerFrameImageSet,
}

impl RasterTargets {
    pub const ALBEDO_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const NORMAL_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const EMISSIVE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const PICK_ID_FORMAT: vk::Format = vk::Format::R32G32_UINT;
    pub const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;
    pub const HDR_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
    pub const SHADOW_EXTENT: vk::Extent2D = vk::Extent2D {
        width: 2048,
        height: 2048,
    };

    pub fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self {
        let extent = ctx.present.swapchain_image_info().image_extent;
        let frame_id = ctx.frame_timing.frame_id();
        let (albedo_metallic, normal_roughness, emissive, pick_id, depth, hdr_color) = Self::build_viewport_targets(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            extent,
            frame_id,
        );
        let shadow_map = PerFrameImageSet::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "raster-shadow-map",
                format: Self::DEPTH_FORMAT,
                extent: Self::SHADOW_EXTENT,
                usage: vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        );
        Self {
            albedo_metallic,
            normal_roughness,
            emissive,
            pick_id,
            depth,
            hdr_color,
            shadow_map,
        }
    }

    pub fn rebuild_viewport(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.albedo_metallic,
                &mut self.normal_roughness,
                &mut self.emissive,
                &mut self.pick_id,
                &mut self.depth,
                &mut self.hdr_color,
            ],
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Resize,
        );
        let extent = ctx.present.swapchain_image_info().image_extent;
        let frame_id = ctx.frame_timing.frame_id();
        (
            self.albedo_metallic,
            self.normal_roughness,
            self.emissive,
            self.pick_id,
            self.depth,
            self.hdr_color,
        ) = Self::build_viewport_targets(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            extent,
            frame_id,
        );
    }

    pub fn destroy(mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.albedo_metallic,
                &mut self.normal_roughness,
                &mut self.emissive,
                &mut self.pick_id,
                &mut self.depth,
                &mut self.hdr_color,
                &mut self.shadow_map,
            ],
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );
    }

    #[inline]
    pub fn debug_target(&self, frame_label: FrameLabel, id: &str) -> Option<ImageTarget> {
        match id {
            "raster-hdr" => Some(self.hdr_color.target(frame_label)),
            "raster-albedo-metallic" => Some(self.albedo_metallic.target(frame_label)),
            "raster-normal-roughness" => Some(self.normal_roughness.target(frame_label)),
            "raster-emissive" => Some(self.emissive.target(frame_label)),
            "raster-depth" => Some(self.depth.target(frame_label)),
            "raster-shadow-map" => Some(self.shadow_map.target(frame_label)),
            _ => None,
        }
    }

    fn build_viewport_targets(
        resource_ctx: truvis_gfx::gfx::GfxResourceCtx<'_>,
        device_ctx: truvis_gfx::gfx::GfxDeviceCtx<'_>,
        immediate_ctx: truvis_gfx::gfx::GfxImmediateCtx<'_>,
        registry: &mut truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry,
        extent: vk::Extent2D,
        frame_id: u64,
    ) -> (
        PerFrameImageSet,
        PerFrameImageSet,
        PerFrameImageSet,
        PerFrameImageSet,
        PerFrameImageSet,
        PerFrameImageSet,
    ) {
        let color_usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
        let albedo_metallic = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-gbuffer-albedo",
                format: Self::ALBEDO_FORMAT,
                extent,
                usage: color_usage,
            },
            frame_id,
        );
        let normal_roughness = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-gbuffer-normal",
                format: Self::NORMAL_FORMAT,
                extent,
                usage: color_usage,
            },
            frame_id,
        );
        let emissive = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-gbuffer-emissive",
                format: Self::EMISSIVE_FORMAT,
                extent,
                usage: color_usage,
            },
            frame_id,
        );
        let pick_id = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-pick-id",
                format: Self::PICK_ID_FORMAT,
                extent,
                usage: color_usage,
            },
            frame_id,
        );
        let depth = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-depth",
                format: Self::DEPTH_FORMAT,
                extent,
                usage: vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        );
        let hdr_color = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "raster-hdr-color",
                format: Self::HDR_FORMAT,
                extent,
                usage: vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        );
        (albedo_metallic, normal_roughness, emissive, pick_id, depth, hdr_color)
    }
}
