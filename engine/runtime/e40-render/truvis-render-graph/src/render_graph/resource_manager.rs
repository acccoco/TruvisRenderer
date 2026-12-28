use slotmap::{Key, SlotMap};

use super::resource_handle::RgImageHandle;
use crate::render_graph::image_resource::RgImageResource;

/// 管理 RenderGraph 中所有声明的资源，提供虚拟句柄到资源信息的映射。
#[derive(Default)]
pub struct RgResourceManager {
    images: SlotMap<RgImageHandle, RgImageResource>,
}

impl RgResourceManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_image(&mut self, rg_image_resource: RgImageResource) -> RgImageHandle {
        let image = rg_image_resource.image_handle;
        assert!(!image.is_null(), "cannot import a null image");
        assert!(
            rg_image_resource.view_handle.is_none_or(|view| !view.is_null()),
            "use None instead of importing a null image view"
        );
        // 当前按 image 跟踪状态，不支持用不同 view 将同一物理图像拆成独立同步域。
        assert!(
            self.images.values().all(|existing| existing.image_handle != image),
            "image {:?} already imported; reuse its graph handle",
            image
        );
        self.images.insert(rg_image_resource)
    }

    #[inline]
    pub fn get_image(&self, handle: RgImageHandle) -> Option<&RgImageResource> {
        self.images.get(handle)
    }

    #[inline]
    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    #[inline]
    pub fn iter_images(&self) -> impl Iterator<Item = (RgImageHandle, &RgImageResource)> {
        self.images.iter()
    }
}
