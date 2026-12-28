//! 渲染侧 GPU 资产镜像层。
//!
//! `AssetRegistry`（位于 `truvis-asset`）保存纯 CPU 资产权威；`GpuAssetSystem` 通过
//! `SecondaryMap` 镜像其材质、纹理与网格数据到 GPU，并统一管理延迟槽位回收与异步上传。

use std::collections::VecDeque;

use truvis_asset::AssetRegistry;
use truvis_asset::handle::{MaterialAssetHandle, MeshAssetHandle, TextureAssetHandle};
use truvis_gfx::commands::barrier::GfxBarrierMask;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_world::GameWorld;

use self::gpu_mesh_store::GpuMeshStore;
use self::material_table::GpuMaterialStore;
use self::mesh_geometry::MeshRenderData;
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::transfer_upload_queue::{CompletedTextureUpload, TransferUploadQueue};

mod gpu_mesh_store;
mod gpu_texture_store;
mod material_table;
pub mod mesh_geometry;

pub(crate) use gpu_texture_store::GpuTextureStore;

/// `RenderRuntime` 持有的纯 GPU 资产镜像系统。
pub struct GpuAssetSystem {
    gpu_textures: GpuTextureStore,
    gpu_meshes: GpuMeshStore,
    materials: GpuMaterialStore,
}

impl GpuAssetSystem {
    pub(crate) fn new(gfx: &Gfx) -> Self {
        Self {
            gpu_textures: GpuTextureStore::new(),
            gpu_meshes: GpuMeshStore::new(gfx),
            materials: GpuMaterialStore::new(gfx),
        }
    }

    /// 帧开始时回收跨过 FIF 窗口的空材质 slot（调用前已等待对应 timeline）。
    pub(crate) fn reclaim_retired_slots(&mut self, frame_id: u64) {
        self.materials.reclaim_retired_slots(frame_id);
    }

    /// 对账纯 CPU `AssetRegistry` 与 `GameWorld`，提交所需的网格/BLAS 与纹理上传。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_uploads(
        &mut self,
        assets: &AssetRegistry,
        world: &GameWorld,
        build_blas: bool,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        queue: &mut TransferUploadQueue,
        frame_id: u64,
    ) {
        self.gpu_textures.remove_stale_textures(assets.textures(), images, bindings, frame_id);
        self.gpu_meshes.remove_stale_meshes(assets.meshes(), frame_id);
        self.materials.sync_from_registry(assets.materials(), assets.textures(), &self.gpu_textures, frame_id);

        for (_, binding) in world.mesh_instances() {
            if let Some(mesh_record) = assets.meshes().get(binding.mesh) {
                self.gpu_meshes.submit_mesh(binding.mesh, &mesh_record.data, build_blas, gfx);
            }
            for &material in &binding.materials {
                if let Some(data) = assets.material_data(material) {
                    for slot in data.textures.iter().flatten() {
                        self.gpu_textures.submit_texture(slot.texture, assets.textures(), gfx, queue);
                    }
                }
            }
        }
        if let Some(handle) = world.sky_state().texture {
            self.gpu_textures.submit_texture(handle, assets.textures(), gfx, queue);
        }
        self.gpu_meshes.poll(assets.meshes(), gfx, frame_id);
    }

    pub(crate) fn release_all_blas(&mut self, assets: &AssetRegistry, gfx: &Gfx) {
        self.gpu_meshes.release_all_blas(assets.meshes(), gfx);
    }

    pub(crate) fn publish_textures(
        &mut self,
        completed: &mut VecDeque<CompletedTextureUpload>,
        assets: &AssetRegistry,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) {
        self.gpu_textures.publish_completed_uploads(completed, assets.textures(), gfx, images, bindings, frame_id);
        self.materials.resolve_waiting(assets.materials(), assets.textures(), &self.gpu_textures, frame_id);
    }

    pub(crate) fn upload_materials(
        &mut self,
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        barrier: GfxBarrierMask,
        label: FrameLabel,
    ) {
        self.materials.upload(gfx, cmd, barrier, label);
    }

    pub(crate) fn commit_uploaded_frame(&mut self, label: FrameLabel) {
        self.materials.commit_submitted_frame(label);
    }

    pub(crate) fn material_buffer_device_address(&self, label: FrameLabel) -> ash::vk::DeviceAddress {
        self.materials.material_buffer_device_address(label)
    }

    pub(crate) fn resolve_mesh(&self, handle: MeshAssetHandle) -> Option<MeshRenderData<'_>> {
        self.gpu_meshes.resolve_mesh(handle)
    }

    /// 返回已驻留的 Mesh GPU 几何（供光栅化模式与高亮描边直接复用，无需等待 BLAS）。
    pub fn mesh_geometries(&self, handle: MeshAssetHandle) -> Option<&[mesh_geometry::GpuGeometry]> {
        self.gpu_meshes.geometries(handle)
    }

    pub(crate) fn mesh_is_ready(&self, handle: MeshAssetHandle, require_blas: bool) -> bool {
        self.gpu_meshes.is_ready(handle, require_blas)
    }

    pub(crate) fn texture_binding(&self, handle: TextureAssetHandle) -> Option<BindlessSrvHandle> {
        self.gpu_textures.binding(handle)
    }

    pub(crate) fn material_slot(&self, handle: MaterialAssetHandle) -> Option<u32> {
        self.materials.slot(handle)
    }

    pub(crate) fn material_gpu_revision(&self, handle: MaterialAssetHandle) -> Option<u64> {
        self.materials.gpu_revision(handle)
    }

    pub(crate) fn destroy(
        self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) {
        self.materials.destroy(gfx);
        self.gpu_textures.destroy(gfx, images, bindings, frame_id);
        self.gpu_meshes.destroy(gfx);
    }
}
