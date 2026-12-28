use ash::vk;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::GpuResourceCtx;

/// 光栅模式私有的 GBuffer、拾取 ID、深度、主阴影贴图与线性 HDR 图像集合。
pub(crate) struct RasterTargets {
    pub albedo_metallic: PerFrameImageSet,
    pub normal_roughness: PerFrameImageSet,
    pub emissive: PerFrameImageSet,
    pub pick_id: PerFrameImageSet,
    pub depth: PerFrameImageSet,
    pub hdr_color: PerFrameImageSet,
    pub shadow_map: PerFrameImageSet,
}

impl RasterTargets {
    pub(crate) const ALBEDO_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const NORMAL_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const EMISSIVE_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const PICK_ID_FORMAT: vk::Format = vk::Format::R32G32_UINT;
    pub(crate) const DEPTH_FORMAT: vk::Format = vk::Format::D32_SFLOAT;
    pub(crate) const HDR_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
    pub(crate) const SHADOW_EXTENT: vk::Extent2D = vk::Extent2D {
        width: 2048,
        height: 2048,
    };

    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>) -> Self {
        let extent = ctx.present.swapchain_image_info().image_extent;
        let frame_id = ctx.frame_timing.frame_id();
        let (albedo_metallic, normal_roughness, emissive, pick_id, depth, hdr_color) =
            Self::build_viewport_targets(ctx.gfx, ctx.images, extent, frame_id);
        let shadow_map = PerFrameImageSet::new(
            ctx.gfx,
            ctx.images,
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

    pub(crate) fn rebuild_viewport(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.albedo_metallic,
                &mut self.normal_roughness,
                &mut self.emissive,
                &mut self.pick_id,
                &mut self.depth,
                &mut self.hdr_color,
            ],
            ctx.gfx,
            ctx.images,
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
        ) = Self::build_viewport_targets(ctx.gfx, ctx.images, extent, frame_id);
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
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
            gfx,
            images,
            DestroyReason::Shutdown,
        );
    }

    #[inline]
    pub(crate) fn debug_target(&self, frame_label: FrameLabel, id: &str) -> Option<ImageTarget> {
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
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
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
        let make = |images: &mut GfxImageRegistry, name_prefix, format, usage| {
            PerFrameImageSet::new(
                gfx,
                images,
                TargetImageDesc {
                    name_prefix,
                    format,
                    extent,
                    usage,
                },
                frame_id,
            )
        };
        let albedo_metallic = make(images, "raster-gbuffer-albedo", Self::ALBEDO_FORMAT, color_usage);
        let normal_roughness = make(images, "raster-gbuffer-normal", Self::NORMAL_FORMAT, color_usage);
        let emissive = make(images, "raster-gbuffer-emissive", Self::EMISSIVE_FORMAT, color_usage);
        let pick_id = make(images, "raster-pick-id", Self::PICK_ID_FORMAT, color_usage);
        let depth = make(
            images,
            "raster-depth",
            Self::DEPTH_FORMAT,
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        );
        let hdr_color = make(
            images,
            "raster-hdr-color",
            Self::HDR_FORMAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
        );
        (albedo_metallic, normal_roughness, emissive, pick_id, depth, hdr_color)
    }
}
