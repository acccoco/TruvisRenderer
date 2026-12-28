use std::collections::{HashSet, VecDeque};

use ash::vk;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::TextureRecord;
use truvis_asset::handle::TextureAssetHandle;
use truvis_asset::load::LoadState;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::image_view::GfxImageViewDesc;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};

use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::transfer_upload_queue::{CompletedTextureUpload, TransferUploadQueue};

/// shader 可见的纹理绑定缓存。
#[derive(Clone, Copy)]
pub struct GpuTexture {
    pub image_handle: GfxImageHandle,
    pub view_handle: GfxImageViewHandle,
    pub srv_handle: BindlessSrvHandle,
}

/// 渲染侧纹理资产上传与绑定缓存（镜像纯 CPU `AssetRegistry`）。
pub struct GpuTextureStore {
    textures: SecondaryMap<TextureAssetHandle, GpuTexture>,
    pending_textures: HashSet<TextureAssetHandle>,
    failed_textures: HashSet<TextureAssetHandle>,
}

impl GpuTextureStore {
    pub(crate) fn new() -> Self {
        Self {
            textures: SecondaryMap::new(),
            pending_textures: HashSet::new(),
            failed_textures: HashSet::new(),
        }
    }

    pub(crate) fn register_texture_binding(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        image: GfxImage,
        view_name: &str,
        frame_id: u64,
    ) -> GpuTexture {
        let image_format = image.format();
        let image_handle = images.register_image(image);
        let view_handle = images.get_or_create_image_view(
            gfx,
            image_handle,
            GfxImageViewDesc::new_2d(image_format, vk::ImageAspectFlags::COLOR),
            view_name,
        );
        bindings.register_srv(view_handle, frame_id);
        GpuTexture {
            image_handle,
            view_handle,
            srv_handle: bindings.get_shader_srv_handle(view_handle),
        }
    }

    pub(super) fn can_publish(&self, handle: TextureAssetHandle, record: &TextureRecord) -> bool {
        !matches!(record.load, LoadState::Failed(_)) && !self.failed_textures.contains(&handle)
    }

    pub(super) fn submit_texture(
        &mut self,
        handle: TextureAssetHandle,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        gfx: &Gfx,
        upload_queue: &mut TransferUploadQueue,
    ) {
        if !self.needs_upload(handle) {
            return;
        }
        let Some(data) = assets.get(handle).and_then(|record| record.load.data()) else {
            return;
        };
        match upload_queue.submit_texture(gfx, handle, data) {
            Ok(()) => {
                self.pending_textures.insert(handle);
            }
            Err(err) => {
                self.failed_textures.insert(handle);
                log::error!("Failed to submit texture upload {handle:?}: {err}");
            }
        }
    }

    pub(crate) fn publish_completed_uploads(
        &mut self,
        completed_uploads: &mut VecDeque<CompletedTextureUpload>,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) {
        let _span = tracy_client::span!("GpuTextureStore::publish_completed_uploads");
        while let Some(completed) = completed_uploads.pop_front() {
            let handle = completed.handle;
            let image = completed.image;
            self.pending_textures.remove(&handle);
            if !assets.contains_key(handle) {
                image.destroy(gfx, DestroyReason::DeferredCleanup);
                log::debug!("Discarded completed upload for removed texture {handle:?}");
                continue;
            }
            if self.textures.contains_key(handle) {
                image.destroy(gfx, DestroyReason::DeferredCleanup);
                log::error!("GpuTextureStore: reject duplicate upload for immutable texture {:?}", handle);
                continue;
            }
            let texture = Self::register_texture_binding(gfx, images, bindings, image, "AssetTextureView", frame_id);
            self.textures.insert(handle, texture);
        }
    }

    pub(super) fn remove_stale_textures(
        &mut self,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) {
        let stale_handles =
            self.textures.keys().filter(|handle| !assets.contains_key(*handle)).collect::<Vec<_>>();
        for handle in stale_handles {
            self.pending_textures.remove(&handle);
            let Some(texture) = self.textures.remove(handle) else {
                continue;
            };
            bindings.unregister_srv(texture.view_handle, frame_id);
            images.release_image_deferred(texture.image_handle, frame_id);
        }
    }

    pub(crate) fn needs_upload(&self, handle: TextureAssetHandle) -> bool {
        !self.textures.contains_key(handle)
            && !self.pending_textures.contains(&handle)
            && !self.failed_textures.contains(&handle)
    }

    pub(crate) fn destroy(
        mut self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) {
        for (_, texture) in self.textures.drain() {
            bindings.unregister_srv(texture.view_handle, frame_id);
            images.release_image_immediate(gfx, texture.image_handle, DestroyReason::Shutdown);
        }
    }

    pub(crate) fn binding(&self, handle: TextureAssetHandle) -> Option<BindlessSrvHandle> {
        self.textures.get(handle).map(|texture| texture.srv_handle)
    }
}
