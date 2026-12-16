use std::collections::{HashSet, VecDeque};

use ash::vk;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::handle::TextureAssetHandle;
use truvis_asset::load::LoadState;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxQueueCtx, GfxResourceCtx};
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::image_view::GfxImageViewDesc;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::handles::{GfxImageHandle, GfxImageViewHandle};

use crate::assets::TextureRecord;
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;
use crate::resources::transfer_upload_queue::{CompletedTextureUpload, TransferUploadQueue};

/// shader 可见的纹理绑定缓存。
///
/// `image_handle`/`view_handle` 归 `GfxResourceRegistry` 管理，`srv_handle` 是 bindless 表中的稳定引用。
/// 材质解析只需要后两者，不直接接触上传队列或 loader owner。
#[derive(Clone, Copy)]
pub struct GpuTexture {
    /// 注册到 `GfxResourceRegistry` 的 image owner handle。
    pub image_handle: GfxImageHandle,
    /// shader SRV 使用的 image view handle。
    pub view_handle: GfxImageViewHandle,
    /// bindless 表中的稳定 SRV 引用。
    pub srv_handle: BindlessSrvHandle,
}

/// 渲染侧纹理资产上传与绑定缓存。
///
/// 只有完成 copy 且 bindless 条目已登记的纹理才可查询到 GPU binding。
pub struct GpuTextureStore {
    textures: SecondaryMap<TextureAssetHandle, GpuTexture>,
    pending_textures: HashSet<TextureAssetHandle>,
    /// 已知的提交失败保留到退出，避免每帧重试。
    failed_textures: HashSet<TextureAssetHandle>,
    current_frame_id: u64,
}

impl GpuTextureStore {
    pub(crate) fn begin_frame(&mut self, current_frame_id: u64) {
        self.current_frame_id = current_frame_id;
    }

    pub(crate) fn new() -> Self {
        Self {
            textures: SecondaryMap::new(),
            pending_textures: HashSet::new(),
            failed_textures: HashSet::new(),
            current_frame_id: 0,
        }
    }

    /// 普通纹理和 fallback 在 copy 完成后共用同一条 view、bindless 登记路径。
    pub(crate) fn register_texture_binding(
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
        image: GfxImage,
        view_name: &str,
    ) -> GpuTexture {
        let image_format = image.format();
        let image_handle = gfx_resource_registry.register_image(image);
        let view_handle = gfx_resource_registry.get_or_create_image_view(
            device_ctx,
            image_handle,
            GfxImageViewDesc::new_2d(image_format, vk::ImageAspectFlags::COLOR),
            view_name,
        );
        shader_binding_system.register_srv(view_handle);
        GpuTexture {
            image_handle,
            view_handle,
            srv_handle: shader_binding_system.get_shader_srv_handle(view_handle),
        }
    }

    /// 加载和提交出错都不会重试，材质无需继续轮询这些空绑定。
    pub(super) fn can_publish(&self, handle: TextureAssetHandle, record: &TextureRecord) -> bool {
        !matches!(record.load, LoadState::Failed(_)) && !self.failed_textures.contains(&handle)
    }

    /// 仅请求有实际绑定的纹理，pending 与已发布记录按完整资产键去重。
    pub(super) fn submit_texture(
        &mut self,
        handle: TextureAssetHandle,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        upload_queue: &mut TransferUploadQueue,
    ) {
        if !self.needs_upload(handle) {
            return;
        }
        let Some(data) = assets.get(handle).and_then(|record| record.load.data()) else {
            return;
        };
        match upload_queue.submit_texture(resource_ctx, device_ctx, queue_ctx, handle, data) {
            Ok(()) => {
                self.pending_textures.insert(handle);
            }
            Err(err) => {
                self.failed_textures.insert(handle);
                log::error!("Failed to submit texture upload {handle:?}: {err}");
            }
        }
    }

    /// 逐项安装共享 timeline 已完成的 image；未接管结果仍留在上传 queue。
    pub fn publish_completed_uploads(
        &mut self,
        completed_uploads: &mut VecDeque<CompletedTextureUpload>,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) {
        let _span = tracy_client::span!("GpuTextureStore::publish_completed_uploads");
        while let Some(completed) = completed_uploads.pop_front() {
            let handle = completed.handle;
            let image = completed.image;
            self.pending_textures.remove(&handle);
            if !assets.contains_key(handle) {
                image.destroy(resource_ctx, DestroyReason::DeferredCleanup);
                log::debug!("Discarded completed upload for removed texture {handle:?}");
                continue;
            }
            if self.textures.contains_key(handle) {
                image.destroy(resource_ctx, DestroyReason::DeferredCleanup);
                log::error!("GpuTextureStore: reject duplicate upload for immutable texture {:?}", handle);
                continue;
            }
            let texture = Self::register_texture_binding(
                device_ctx,
                gfx_resource_registry,
                shader_binding_system,
                image,
                "AssetTextureView",
            );
            self.textures.insert(handle, texture);
        }
    }

    /// 移除 scene texture 对应的 shader-visible cache。
    ///
    /// 已提交但尚未完成的上传不能取消；completion 通过 CPU registry 的 generational handle
    /// 检查发现删除，timeline 完成后只销毁 image，不会重新 publish。
    pub fn remove_textures(
        &mut self,
        handles: &[TextureAssetHandle],
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) {
        for &handle in handles {
            self.pending_textures.remove(&handle);
            let Some(texture) = self.textures.remove(handle) else {
                continue;
            };
            shader_binding_system.unregister_srv(texture.view_handle);
            gfx_resource_registry.release_image_deferred(texture.image_handle, self.current_frame_id);
        }
    }

    /// 按 CPU registry 的完整 membership 清理已经删除的 render-side texture。
    ///
    /// 删除事实来自最终 scene 状态，不要求 RenderWorld 可靠消费一条 remove event；
    /// 已提交的异步上传在 completion 时再次检查同一 registry，无需长期保存删除 tombstone。
    pub fn remove_stale_textures(
        &mut self,
        assets: &SlotMap<TextureAssetHandle, TextureRecord>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) -> bool {
        let stale_handles = self
            .textures
            .keys()
            .filter(|handle| !assets.contains_key(*handle))
            .collect::<Vec<_>>();
        if stale_handles.is_empty() {
            return false;
        }

        self.remove_textures(&stale_handles, gfx_resource_registry, shader_binding_system);
        true
    }

    pub(crate) fn needs_upload(&self, handle: TextureAssetHandle) -> bool {
        !self.textures.contains_key(handle)
            && !self.pending_textures.contains(&handle)
            && !self.failed_textures.contains(&handle)
    }

    /// 在 GPU 安全点释放已注册纹理。
    ///
    /// 调用方必须先关闭共享上传 queue，并保证已发布纹理不再被在途渲染使用。
    pub fn destroy(
        mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) {
        for (_, texture) in self.textures.drain() {
            shader_binding_system.unregister_srv(texture.view_handle);
            gfx_resource_registry.release_image_immediate(
                resource_ctx,
                device_ctx,
                texture.image_handle,
                DestroyReason::Shutdown,
            );
        }

    }

    pub(crate) fn binding(&self, handle: TextureAssetHandle) -> Option<BindlessSrvHandle> {
        self.textures.get(handle).map(|texture| texture.srv_handle)
    }
}
