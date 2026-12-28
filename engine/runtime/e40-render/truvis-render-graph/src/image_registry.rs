use std::collections::HashMap;

use ash::vk::Handle;
use slotmap::{Key, SecondaryMap, SlotMap, new_key_type};

use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image::{GfxImage, GfxImageCreateInfo};
use truvis_gfx::resources::image_view::{GfxImageView, GfxImageViewDesc};
use truvis_gfx::resources::lifecycle::DestroyReason;

use crate::frame_label::FrameLabel;

// key 只标识创建它的 registry 内的 slot/generation；不能跨 registry/device 使用或延长 native 生命周期。
new_key_type! {
    pub struct GfxImageHandle;
    pub struct GfxImageViewHandle;
}

/// GPU 图像与视图资源注册表。
///
/// 使用 SlotMap 存储 `GfxImage` 与 `GfxImageView`，对外提供轻量级 generational handle，
/// 并支持按 Frames in Flight 延迟销毁。
pub struct GfxImageRegistry {
    image_pool: SlotMap<GfxImageHandle, GfxImage>,
    image_view_pool: SlotMap<GfxImageViewHandle, GfxImageView>,

    /// 快速查询：(ImageHandle, ViewDesc) -> ImageViewHandle
    image_view_lookup: HashMap<(GfxImageHandle, GfxImageViewDesc), GfxImageViewHandle>,
    /// ImageHandle -> 所有关联的 ImageViewHandle
    image_to_views: SecondaryMap<GfxImageHandle, Vec<GfxImageViewHandle>>,

    /// 每个 handle 只保留最新退役帧；cleanup 前须确认对应 FIF 已完成。
    pending_destroy_images: Vec<(GfxImageHandle, u64, DestroyReason)>,

    destroyed: bool,
}

impl Default for GfxImageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl GfxImageRegistry {
    pub fn new() -> Self {
        let _span = tracy_client::span!("GfxImageRegistry::new");

        Self {
            image_pool: SlotMap::with_key(),
            image_view_pool: SlotMap::with_key(),
            image_view_lookup: HashMap::new(),
            image_to_views: SecondaryMap::new(),
            pending_destroy_images: Vec::new(),
            destroyed: false,
        }
    }

    pub fn destroy(mut self, gfx: &Gfx) {
        self.destroy_all(gfx, DestroyReason::Shutdown);
    }

    pub fn destroy_all(&mut self, gfx: &Gfx, reason: DestroyReason) {
        let _span = tracy_client::span!("GfxImageRegistry::destroy_all");

        for (view_handle, image_view) in self.image_view_pool.drain() {
            log::debug!(
                "GfxImageRegistry releasing image view manager={:?} name={} raw={:#x} reason={}",
                view_handle,
                image_view.debug_name(),
                image_view.handle().as_raw(),
                reason
            );
            image_view.destroy(gfx, reason);
        }
        self.image_view_lookup.clear();
        self.image_to_views.clear();

        for (image_handle, image) in self.image_pool.drain() {
            log::debug!(
                "GfxImageRegistry releasing image manager={:?} name={} raw={:#x} reason={}",
                image_handle,
                image.debug_name(),
                image.handle().as_raw(),
                reason
            );
            image.destroy(gfx, reason);
        }

        self.pending_destroy_images.clear();

        #[cfg(debug_assertions)]
        {
            self.destroyed = true;
        }
    }

    /// 清理已过期的延迟销毁图像；调用前必须确认 `current_frame_id - FIF` 已完成。
    pub fn cleanup(&mut self, gfx: &Gfx, current_frame_id: u64) {
        let _span = tracy_client::span!("GfxImageRegistry::cleanup");

        const FIF: u64 = FrameLabel::COUNT as u64;
        let mut images_to_destroy = Vec::new();
        self.pending_destroy_images.retain(|(image_handle, frame_index, reason)| {
            if current_frame_id.checked_sub(*frame_index).is_some_and(|age| age >= FIF) {
                images_to_destroy.push((*image_handle, *reason));
                false
            } else {
                true
            }
        });
        for (image_handle, reason) in images_to_destroy {
            self.release_image_now(gfx, image_handle, reason);
        }
    }

    pub fn register_image(&mut self, image: GfxImage) -> GfxImageHandle {
        self.destroyed = false;
        self.image_pool.insert(image)
    }

    pub fn create_image(
        &mut self,
        gfx: &Gfx,
        image_info: &GfxImageCreateInfo,
        alloc_info: &vk_mem::AllocationCreateInfo,
        debug_name: &str,
    ) -> GfxImageHandle {
        let image = GfxImage::new(gfx, image_info, alloc_info, debug_name);
        self.register_image(image)
    }

    #[inline]
    pub fn get_image(&self, handle: GfxImageHandle) -> Option<&GfxImage> {
        self.image_pool.get(handle)
    }

    /// 停止后续使用后登记退役帧；到期后同时释放全部关联 ImageView。
    pub fn release_image_deferred(&mut self, handle: GfxImageHandle, current_frame_index: u64) {
        if !self.image_pool.contains_key(handle) {
            return;
        }
        if let Some((_, frame, _)) = self.pending_destroy_images.iter_mut().find(|(pending, _, _)| *pending == handle) {
            *frame = (*frame).max(current_frame_index);
            return;
        }
        self.pending_destroy_images.push((handle, current_frame_index, DestroyReason::DeferredCleanup));
    }

    /// 立即销毁 Image 及其关联的所有 ImageView；调用者须保证 GPU 不再引用该资源。
    pub fn release_image_immediate(&mut self, gfx: &Gfx, handle: GfxImageHandle, reason: DestroyReason) {
        self.release_image_now(gfx, handle, reason);
    }

    fn release_image_now(&mut self, gfx: &Gfx, handle: GfxImageHandle, reason: DestroyReason) {
        if handle.is_null() {
            return;
        }

        if let Some(view_handles) = self.image_to_views.remove(handle) {
            for image_view_handle in view_handles {
                if let Some(image_view) = self.image_view_pool.get(image_view_handle) {
                    let view_desc = *image_view.desc();
                    self.image_view_lookup.remove(&(handle, view_desc));
                }
                if let Some(image_view) = self.image_view_pool.remove(image_view_handle) {
                    log::trace!(
                        "GfxImageRegistry releasing image view manager={:?} parent={:?} name={} raw={:#x} reason={}",
                        image_view_handle,
                        handle,
                        image_view.debug_name(),
                        image_view.handle().as_raw(),
                        reason
                    );
                    image_view.destroy(gfx, reason);
                }
            }
        }

        self.pending_destroy_images.retain(|(h, _, _)| *h != handle);

        if let Some(image) = self.image_pool.remove(handle) {
            log::trace!(
                "GfxImageRegistry releasing image manager={:?} name={} raw={:#x} reason={}",
                handle,
                image.debug_name(),
                image.handle().as_raw(),
                reason
            );
            image.destroy(gfx, reason);
        }
    }

    pub fn get_or_create_image_view(
        &mut self,
        gfx: &Gfx,
        image_handle: GfxImageHandle,
        view_desc: GfxImageViewDesc,
        name: impl AsRef<str>,
    ) -> GfxImageViewHandle {
        let _span = tracy_client::span!("GfxImageRegistry::get_or_create_image_view");

        let lookup_key = (image_handle, view_desc);
        if let Some(&existing_handle) = self.image_view_lookup.get(&lookup_key) {
            return existing_handle;
        }

        let image = self.image_pool.get(image_handle).expect("Invalid image handle");
        let image_view = GfxImageView::new(gfx, image.handle(), view_desc, name);
        let image_view_handle = self.image_view_pool.insert(image_view);

        self.image_view_lookup.insert(lookup_key, image_view_handle);
        self.image_to_views.entry(image_handle).unwrap().or_default().push(image_view_handle);

        image_view_handle
    }

    #[inline]
    pub fn get_image_view(&self, handle: GfxImageViewHandle) -> Option<&GfxImageView> {
        self.image_view_pool.get(handle)
    }
}

impl Drop for GfxImageRegistry {
    fn drop(&mut self) {
        #[cfg(debug_assertions)]
        {
            assert!(self.destroyed, "GfxImageRegistry dropped without explicit destroy");
        }
    }
}
