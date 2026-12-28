use ash::vk;

use crate::image_registry::{GfxImageHandle, GfxImageViewHandle};
use crate::render_graph::RgImageState;
use crate::render_graph::semaphore_info::RgSemaphoreInfo;

/// RenderGraph 导入图像资源条目（当前只支持从外部 `GfxImageRegistry` 导入）。
#[derive(Clone, Debug)]
pub struct RgImageResource {
    pub image_handle: GfxImageHandle,
    pub view_handle: Option<GfxImageViewHandle>,
    /// 可选的外部 semaphore 等待（在首次使用此资源前等待）。
    pub wait_semaphore: Option<RgSemaphoreInfo>,
    /// 当前状态。
    pub current_state: RgImageState,
    /// 图像格式（用于推断 barrier aspect）。
    pub format: vk::Format,
    /// 调试名称。
    pub name: String,
}

impl RgImageResource {
    pub fn imported(
        name: impl Into<String>,
        image_handle: GfxImageHandle,
        view_handle: Option<GfxImageViewHandle>,
        format: vk::Format,
        initial_state: RgImageState,
        wait_semaphore: Option<RgSemaphoreInfo>,
    ) -> Self {
        Self {
            image_handle,
            view_handle,
            wait_semaphore,
            current_state: initial_state,
            format,
            name: name.into(),
        }
    }

    /// 根据格式推断 aspect flags。
    #[inline]
    pub fn infer_aspect(&self) -> vk::ImageAspectFlags {
        match self.format {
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
}
