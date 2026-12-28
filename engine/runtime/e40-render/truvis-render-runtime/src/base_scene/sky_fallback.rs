use slotmap::Key;

use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};

use crate::assets::GpuTextureStore;
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;

/// 常驻轻量的 1×1 中性天空纹理与 Bindless SRV。
pub(crate) struct BaseSkyFallback {
    image_handle: GfxImageHandle,
    view_handle: GfxImageViewHandle,
    srv_handle: BindlessSrvHandle,
}

impl BaseSkyFallback {
    pub(crate) fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) -> Self {
        let pixels: [u8; 4] = [10, 13, 15, 255];
        let image = GfxImage::from_rgba8(gfx, 1, 1, &pixels, "FallbackSky");
        let texture = GpuTextureStore::register_texture_binding(gfx, images, bindings, image, "FallbackSkyView", frame_id);

        Self {
            image_handle: texture.image_handle,
            view_handle: texture.view_handle,
            srv_handle: texture.srv_handle,
        }
    }

    #[inline]
    pub(crate) fn srv_handle(&self) -> BindlessSrvHandle {
        self.srv_handle
    }

    pub(crate) fn destroy_mut(
        &mut self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
        reason: DestroyReason,
    ) {
        if !self.view_handle.is_null() {
            bindings.unregister_srv(self.view_handle, frame_id);
            self.view_handle = GfxImageViewHandle::null();
        }
        if !self.image_handle.is_null() {
            let handle = self.image_handle;
            self.image_handle = GfxImageHandle::null();
            images.release_image_immediate(gfx, handle, reason);
        }
        self.srv_handle = BindlessSrvHandle::default();
    }
}

impl Drop for BaseSkyFallback {
    fn drop(&mut self) {
        debug_assert!(self.image_handle.is_null());
        debug_assert!(self.view_handle.is_null());
    }
}
