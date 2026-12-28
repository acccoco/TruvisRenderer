use slotmap::Key;

use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::handles::{GfxImageHandle, GfxImageViewHandle};

use crate::assets::GpuTextureStore;
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;

/// 常驻轻量的 1×1 中性天空纹理与 Bindless SRV。
///
/// 即使激活模式未开启 `sky_importance_distribution`，底座仍保留该 fallback，
/// 避免光栅模式因为禁用 128 MiB Alias 表而出现未绑定天空 SRV 或洋红缺失色。
pub(crate) struct BaseSkyFallback {
    image_handle: GfxImageHandle,
    view_handle: GfxImageViewHandle,
    srv_handle: BindlessSrvHandle,
}

impl BaseSkyFallback {
    pub(crate) fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) -> Self {
        let pixels: [u8; 4] = [10, 13, 15, 255];
        let image = GfxImage::from_rgba8(resource_ctx, immediate_ctx, 1, 1, &pixels, "FallbackSky");
        let texture = GpuTextureStore::register_texture_binding(
            device_ctx,
            gfx_resource_registry,
            shader_binding_system,
            image,
            "FallbackSkyView",
        );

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
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
        reason: DestroyReason,
    ) {
        if !self.view_handle.is_null() {
            shader_binding_system.unregister_srv(self.view_handle);
            self.view_handle = GfxImageViewHandle::null();
        }
        if !self.image_handle.is_null() {
            let handle = self.image_handle;
            self.image_handle = GfxImageHandle::null();
            gfx_resource_registry.release_image_immediate(resource_ctx, device_ctx, handle, reason);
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
