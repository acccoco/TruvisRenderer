//! Renderer 子系统共享的 image target 构建和释放。

use ash::vk;
use itertools::Itertools;
use slotmap::Key;
use truvis_gfx::{
    commands::barrier::GfxImageBarrier,
    gfx::Gfx,
    resources::{
        image::{GfxImage, GfxImageCreateInfo},
        image_view::GfxImageViewDesc,
        lifecycle::DestroyReason,
    },
};
use truvis_render_graph::{FrameLabel, GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};

#[derive(Clone, Copy)]
pub struct ImageTarget {
    pub image: GfxImageHandle,
    pub view: GfxImageViewHandle,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
}

impl Default for ImageTarget {
    fn default() -> Self {
        Self {
            image: GfxImageHandle::default(),
            view: GfxImageViewHandle::default(),
            format: vk::Format::UNDEFINED,
            extent: vk::Extent2D::default(),
        }
    }
}

/// 一组按 frame label 轮转的图像 target。
pub struct PerFrameImageSet {
    images: [GfxImageHandle; FrameLabel::COUNT],
    views: [GfxImageViewHandle; FrameLabel::COUNT],
    format: vk::Format,
    extent: vk::Extent2D,
}

impl PerFrameImageSet {
    pub fn new(gfx: &Gfx, registry: &mut GfxImageRegistry, desc: TargetImageDesc<'_>, frame_id: u64) -> Self {
        let images =
            FrameLabel::ALL.map(|frame_label| desc.create_image(gfx, format!("{}-{frame_label}-{frame_id}", desc.name_prefix)));
        let aspect = aspect_for_format(desc.format);
        transition_images_to_general(gfx, &images, aspect, &format!("transfer-{}-layout", desc.name_prefix));

        let mut target = Self {
            images: images.map(|image| registry.register_image(image)),
            views: Default::default(),
            format: desc.format,
            extent: desc.extent,
        };
        for frame_label in FrameLabel::ALL {
            target.views[*frame_label] = registry.get_or_create_image_view(
                gfx,
                target.images[*frame_label],
                GfxImageViewDesc::new_2d(desc.format, aspect),
                format!("{}-{frame_label}-{frame_id}", desc.name_prefix),
            );
        }
        target
    }

    pub fn images(&self) -> &[GfxImageHandle; FrameLabel::COUNT] {
        &self.images
    }

    pub fn target(&self, frame_label: FrameLabel) -> ImageTarget {
        ImageTarget {
            image: self.images[*frame_label],
            view: self.views[*frame_label],
            format: self.format,
            extent: self.extent,
        }
    }

    pub fn destroy(&mut self, gfx: &Gfx, registry: &mut GfxImageRegistry, reason: DestroyReason) {
        Self::destroy_all(&mut [self], gfx, registry, reason);
    }

    pub fn destroy_all(targets: &mut [&mut Self], gfx: &Gfx, registry: &mut GfxImageRegistry, reason: DestroyReason) {
        for target in targets {
            target.views = Default::default();
            for image in std::mem::take(&mut target.images) {
                registry.release_image_immediate(gfx, image, reason);
            }
        }
    }
}

impl Drop for PerFrameImageSet {
    fn drop(&mut self) {
        debug_assert!(self.images.iter().all(|img| img.is_null()));
    }
}

/// 单张窗口尺寸图像 target。
pub struct SingleImageTarget {
    image: GfxImageHandle,
    view: GfxImageViewHandle,
    format: vk::Format,
    extent: vk::Extent2D,
}

impl SingleImageTarget {
    pub fn new(gfx: &Gfx, registry: &mut GfxImageRegistry, desc: TargetImageDesc<'_>, frame_id: u64) -> Self {
        let image = desc.create_image(gfx, format!("{}-{frame_id}", desc.name_prefix));
        let aspect = aspect_for_format(desc.format);
        transition_images_to_general(
            gfx,
            std::slice::from_ref(&image),
            aspect,
            &format!("transfer-{}-layout", desc.name_prefix),
        );

        let image_handle = registry.register_image(image);
        let view = registry.get_or_create_image_view(
            gfx,
            image_handle,
            GfxImageViewDesc::new_2d(desc.format, aspect),
            format!("{}-{frame_id}", desc.name_prefix),
        );
        Self {
            image: image_handle,
            view,
            format: desc.format,
            extent: desc.extent,
        }
    }

    pub fn target(&self) -> ImageTarget {
        ImageTarget {
            image: self.image,
            view: self.view,
            format: self.format,
            extent: self.extent,
        }
    }

    pub fn destroy(&mut self, gfx: &Gfx, registry: &mut GfxImageRegistry, reason: DestroyReason) {
        let image = std::mem::take(&mut self.image);
        self.view = GfxImageViewHandle::default();
        registry.release_image_immediate(gfx, image, reason);
    }
}

impl Drop for SingleImageTarget {
    fn drop(&mut self) {
        debug_assert!(self.image.is_null());
        debug_assert!(self.view.is_null());
    }
}

pub struct TargetImageDesc<'a> {
    pub name_prefix: &'a str,
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub usage: vk::ImageUsageFlags,
}

impl TargetImageDesc<'_> {
    pub fn create_image(&self, gfx: &Gfx, name: impl AsRef<str>) -> GfxImage {
        let image_create_info = GfxImageCreateInfo::new_image_2d_info(self.extent, self.format, self.usage);
        GfxImage::new(
            gfx,
            &image_create_info,
            &vk_mem::AllocationCreateInfo {
                usage: vk_mem::MemoryUsage::AutoPreferDevice,
                ..Default::default()
            },
            name.as_ref(),
        )
    }
}

fn aspect_for_format(format: vk::Format) -> vk::ImageAspectFlags {
    match format {
        vk::Format::D16_UNORM | vk::Format::D32_SFLOAT | vk::Format::X8_D24_UNORM_PACK32 => vk::ImageAspectFlags::DEPTH,
        vk::Format::S8_UINT => vk::ImageAspectFlags::STENCIL,
        vk::Format::D16_UNORM_S8_UINT | vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT => {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        }
        _ => vk::ImageAspectFlags::COLOR,
    }
}

fn transition_images_to_general(gfx: &Gfx, images: &[GfxImage], aspect: vk::ImageAspectFlags, label: &str) {
    gfx.one_time_exec(
        |cmd| {
            let image_barriers = images
                .iter()
                .map(|image| {
                    GfxImageBarrier::default()
                        .image(image.handle())
                        .src_mask(vk::PipelineStageFlags2::TOP_OF_PIPE, vk::AccessFlags2::empty())
                        .dst_mask(vk::PipelineStageFlags2::BOTTOM_OF_PIPE, vk::AccessFlags2::empty())
                        .layout_transfer(vk::ImageLayout::UNDEFINED, vk::ImageLayout::GENERAL)
                        .image_aspect_flag(aspect)
                })
                .collect_vec();
            cmd.image_memory_barrier(vk::DependencyFlags::empty(), &image_barriers);
        },
        label,
    );
}
