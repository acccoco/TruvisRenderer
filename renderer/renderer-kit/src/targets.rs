//! Renderer 子系统共享的 image target 构建和释放。资源 owner 通过当前阶段的 ctx 显式操作 registry。

use ash::vk;
use itertools::Itertools;
use slotmap::Key;
use truvis_gfx::{
    commands::barrier::GfxImageBarrier,
    gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx},
    resources::{
        image::{GfxImage, GfxImageCreateInfo},
        image_view::GfxImageViewDesc,
        lifecycle::DestroyReason,
    },
};
use truvis_render_foundation::{
    frame_label::FrameLabel,
    handles::{GfxImageHandle, GfxImageViewHandle},
};
use truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry;

/// RenderGraph 导入图像所需的 handle、格式和尺寸快照。
///
/// 这里的 handle 不是资源所有权本身，而是 `GfxResourceRegistry` 中已注册对象的稳定索引。
/// 调用方只能在 owner 存活期间把它导入 RenderGraph；真实释放仍由 owner 在
/// resize / shutdown 阶段通过 manager 显式完成。
#[derive(Clone, Copy)]
pub struct ImageTarget
{
    /// manager-owned image handle，用于 RenderGraph import。
    pub image: GfxImageHandle,
    /// 对应 image view handle；具体 pass 在录制时把它写入自己的 descriptor。
    pub view: GfxImageViewHandle,
    /// pass 创建和 RenderGraph import 必须使用同一格式，避免 view 与 pipeline attachment 不一致。
    pub format: vk::Format,
    /// target 创建时的窗口尺寸快照，供 pass 设置 viewport、dispatch size 或 copy/resolve extent。
    pub extent: vk::Extent2D,
}

/// 一组按 frame label 轮转的窗口尺寸图像。
///
/// 这类 target 会被当前 frame label 对应的 command buffer 写入；同一 label 再次复用前，
/// runtime 的 FIF timeline 已经保证上一轮提交完成。因此它适合放置单帧 RT 输出、
/// main view color 等“每个在飞帧各一份”的图像。
pub struct PerFrameImageSet
{
    images: [GfxImageHandle; FrameLabel::COUNT],
    views: [GfxImageViewHandle; FrameLabel::COUNT],
    format: vk::Format,
    extent: vk::Extent2D,
}

impl PerFrameImageSet
{
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        desc: TargetImageDesc<'_>,
        frame_id: u64,
    ) -> Self
    {
        let images = FrameLabel::ALL.map(|frame_label| {
            desc.create_image(resource_ctx, format!("{}-{}-{}", desc.name_prefix, frame_label, frame_id))
        });

        // 不捕获 transition：submit/wait 异常不能证明这组 image 已不再被 GPU 使用。
        let aspect = aspect_for_format(desc.format);
        transition_images_to_general(immediate_ctx, &images, aspect, &format!("transfer-{}-layout", desc.name_prefix));

        // view 生命周期由 `GfxResourceRegistry` 跟随 image 释放。owner 只保存 view handle；
        // pass-local descriptor 在 command recording 时按值写入，不形成额外的长期资源 owner。
        let mut target = Self {
            images: images.map(|image| gfx_resource_registry.register_image(image)),
            views: Default::default(),
            format: desc.format,
            extent: desc.extent,
        };
        for frame_label in FrameLabel::ALL {
            target.views[*frame_label] = gfx_resource_registry.get_or_create_image_view(
                device_ctx,
                target.images[*frame_label],
                GfxImageViewDesc::new_2d(desc.format, aspect),
                format!("{}-{}-{}", desc.name_prefix, frame_label, frame_id),
            );
        }
        target
    }

    pub fn images(&self) -> &[GfxImageHandle; FrameLabel::COUNT]
    {
        &self.images
    }

    pub fn target(&self, frame_label: FrameLabel) -> ImageTarget
    {
        ImageTarget {
            image: self.images[*frame_label],
            view: self.views[*frame_label],
            format: self.format,
            extent: self.extent,
        }
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    )
    {
        Self::destroy_all(&mut [self], resource_ctx, device_ctx, gfx_resource_registry, reason);
    }

    /// 调用方已满足 resize/shutdown 的 GPU safe point；registry 保证 view-before-image。
    pub fn destroy_all(
        targets: &mut [&mut Self],
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    )
    {
        for target in targets {
            target.views = Default::default();
            for image in std::mem::take(&mut target.images) {
                gfx_resource_registry.release_image_immediate(resource_ctx, device_ctx, image, reason);
            }
        }
    }
}

impl Drop for PerFrameImageSet
{
    fn drop(&mut self)
    {
        debug_assert!(self.images.iter().all(|img| img.is_null()));
    }
}
/// 单张窗口尺寸图像。
///
/// 这类 target 不随 frame label 轮转，适合保存跨帧持续累积的渲染子系统私有历史。
/// 调用方必须通过 RenderGraph 为每次读写声明状态；本类型只负责 image/view 生命周期，
/// 不表达 descriptor 绑定或任何跨帧同步语义。
pub struct SingleImageTarget
{
    image: GfxImageHandle,
    view: GfxImageViewHandle,
    format: vk::Format,
    extent: vk::Extent2D,
}

impl SingleImageTarget
{
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        desc: TargetImageDesc<'_>,
        frame_id: u64,
    ) -> Self
    {
        let image = desc.create_image(resource_ctx, format!("{}-{}", desc.name_prefix, frame_id));
        let aspect = aspect_for_format(desc.format);
        transition_images_to_general(
            immediate_ctx,
            std::slice::from_ref(&image),
            aspect,
            &format!("transfer-{}-layout", desc.name_prefix),
        );

        let image_handle = gfx_resource_registry.register_image(image);
        let mut target = Self {
            image: image_handle,
            view: GfxImageViewHandle::default(),
            format: desc.format,
            extent: desc.extent,
        };
        target.view = gfx_resource_registry.get_or_create_image_view(
            device_ctx,
            image_handle,
            GfxImageViewDesc::new_2d(desc.format, aspect),
            format!("{}-{}", desc.name_prefix, frame_id),
        );

        target
    }

    pub fn target(&self) -> ImageTarget
    {
        ImageTarget {
            image: self.image,
            view: self.view,
            format: self.format,
            extent: self.extent,
        }
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    )
    {
        // registry 在传播释放诊断前已撤销资源索引，owner 不能保留过期 handle。
        let image = std::mem::take(&mut self.image);
        self.view = GfxImageViewHandle::default();
        gfx_resource_registry.release_image_immediate(resource_ctx, device_ctx, image, reason);
    }
}

impl Drop for SingleImageTarget
{
    fn drop(&mut self)
    {
        debug_assert!(self.image.is_null());
        debug_assert!(self.view.is_null());
    }
}

impl Default for ImageTarget
{
    fn default() -> Self
    {
        Self {
            image: GfxImageHandle::default(),
            view: GfxImageViewHandle::default(),
            format: vk::Format::UNDEFINED,
            extent: vk::Extent2D::default(),
        }
    }
}

pub struct TargetImageDesc<'a>
{
    /// 资源名用于 debug name、Tracy span 和 destroy 日志定位。
    pub name_prefix: &'a str,
    /// image 与 view 使用同一格式；调用方负责保证 pipeline attachment 格式匹配。
    pub format: vk::Format,
    /// 创建时的窗口尺寸快照，resize 后必须重建 owner。
    pub extent: vk::Extent2D,
    /// 由具体 target 语义决定的 Vulkan usage，不在 engine 中硬编码。
    pub usage: vk::ImageUsageFlags,
}

impl TargetImageDesc<'_>
{
    /// 为需要自行上传初始内容的目标创建图像，由调用方完成 layout transition 和注册。
    pub fn create_image(&self, resource_ctx: GfxResourceCtx<'_>, name: impl AsRef<str>) -> GfxImage
    {
        let image_create_info = GfxImageCreateInfo::new_image_2d_info(self.extent, self.format, self.usage);
        GfxImage::new(
            resource_ctx,
            &image_create_info,
            &vk_mem::AllocationCreateInfo {
                usage: vk_mem::MemoryUsage::AutoPreferDevice,
                ..Default::default()
            },
            name.as_ref(),
        )
    }
}

fn aspect_for_format(format: vk::Format) -> vk::ImageAspectFlags
{
    match format {
        vk::Format::D16_UNORM | vk::Format::D32_SFLOAT | vk::Format::X8_D24_UNORM_PACK32 => {
            vk::ImageAspectFlags::DEPTH
        }
        vk::Format::S8_UINT => vk::ImageAspectFlags::STENCIL,
        vk::Format::D16_UNORM_S8_UINT | vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT => {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        }
        _ => vk::ImageAspectFlags::COLOR,
    }
}

fn transition_images_to_general(
    immediate_ctx: GfxImmediateCtx<'_>,
    images: &[GfxImage],
    aspect: vk::ImageAspectFlags,
    label: &str,
)
{
    // target 在本项目里以 GENERAL 作为初始稳定布局，
    // 后续精确读写状态由 RenderGraph 在每帧导入后继续接管。
    immediate_ctx.one_time_exec(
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
