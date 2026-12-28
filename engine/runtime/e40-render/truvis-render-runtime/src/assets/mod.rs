//! 管理共享 CPU 资产及其 GPU 表示。在途任务由 AssetImports 绑定到这些长期记录。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

use slotmap::SlotMap;

use truvis_asset::handle::{MaterialAssetHandle, MeshAssetHandle, PrefabAssetHandle, TextureAssetHandle};
use truvis_asset::load::LoadState;
use truvis_asset::material::MaterialData;
use truvis_asset::mesh::MeshData;
use truvis_asset::prefab::{MeshBinding, PrefabData};
use truvis_asset::texture::{TextureColorSpace, TextureData};
use truvis_gfx::commands::barrier::GfxBarrierMask;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxQueueCtx, GfxResourceCtx};
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_world::GameWorld;

use self::gpu_mesh_store::GpuMeshStore;
use self::material_table::MaterialTable;
use self::mesh_geometry::MeshRenderData;
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;
use crate::resources::transfer_upload_queue::{CompletedTextureUpload, TransferUploadQueue};

mod gpu_mesh_store;
mod gpu_texture_store;
mod imports;
mod material_table;
pub mod mesh_geometry;

pub(crate) use gpu_texture_store::GpuTextureStore;
pub use imports::AssetImports;

/// 资源的可持久化来源描述。来源不进入资源 handle，而是随 record 保存。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AssetSource {
    File { path: PathBuf },
    Embedded { scene_path: PathBuf, image_index: u32 },
}

#[derive(Debug)]
pub struct TextureRecord {
    pub source: AssetSource,
    pub color_space: TextureColorSpace,
    pub load: LoadState<TextureData>,
}

/// 当前两个 reader 都没有额外导入选项，规范化路径就是完整的模型来源键。
pub struct PrefabRecord {
    pub source: PathBuf,
    pub load: LoadState<PrefabData>,
}

/// 仅供定位来源，不延长模板寿命。程序化资产没有模型来源。
#[derive(Clone, Copy, Debug)]
pub struct ModelPart {
    pub prefab: PrefabAssetHandle,
    pub index: usize,
}

struct MeshRecord {
    source: Option<ModelPart>,
    data: MeshData,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TextureKey {
    source: AssetSource,
    color_space: TextureColorSpace,
}

/// Runtime 持有的共享资产。Scene 和导入任务分别由 World 与导入协调持有。
pub struct AssetSystem {
    textures: SlotMap<TextureAssetHandle, TextureRecord>,
    texture_by_source: HashMap<TextureKey, TextureAssetHandle>,
    prefabs: SlotMap<PrefabAssetHandle, PrefabRecord>,
    prefab_by_source: HashMap<PathBuf, PrefabAssetHandle>,
    meshes: SlotMap<MeshAssetHandle, MeshRecord>,
    materials: MaterialTable,
    revision: u64,

    /// GPU 投影由同一 owner 推进，共享资产寿命与 World 无关。
    gpu_textures: GpuTextureStore,
    gpu_meshes: GpuMeshStore,
}

impl AssetSystem {
    pub(crate) fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        frame_id: u64,
    ) -> Self {
        Self {
            textures: SlotMap::with_key(),
            texture_by_source: HashMap::new(),
            prefabs: SlotMap::with_key(),
            prefab_by_source: HashMap::new(),
            meshes: SlotMap::with_key(),
            materials: MaterialTable::new(resource_ctx, frame_id),
            revision: 0,
            gpu_textures: GpuTextureStore::new(),
            gpu_meshes: GpuMeshStore::new(device_ctx, queue_ctx, frame_id),
        }
    }

    pub(crate) fn begin_frame(&mut self, frame_id: u64) {
        self.gpu_textures.begin_frame(frame_id);
        self.gpu_meshes.begin_frame(frame_id);
        self.materials.begin_frame(frame_id);
    }

    /// Mesh 使用 graphics timeline（BLAS 按需构建），纹理 copy 由 Runtime 的共享 transfer queue 推进。
    pub(crate) fn submit_uploads(
        &mut self,
        world: &GameWorld,
        build_blas: bool,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        registry: &mut GfxResourceRegistry,
        bindings: &mut ShaderBindingSystem,
        queue: &mut TransferUploadQueue,
    ) {
        self.gpu_textures.remove_stale_textures(&self.textures, registry, bindings);
        self.gpu_meshes.remove_stale_meshes(&self.meshes);
        // 包括尚未激活的几何。材质修改和纹理晚到都读取当帧的最终引用。
        let mut texture = |handle| {
            self.gpu_textures.submit_texture(handle, &self.textures, resource_ctx, device_ctx, queue_ctx, queue)
        };
        for (_, binding) in world.mesh_instances() {
            let mesh = &self.meshes[binding.mesh].data;
            self.gpu_meshes.submit_mesh(binding.mesh, mesh, build_blas, resource_ctx, device_ctx, queue_ctx);
            for &id in &binding.materials {
                let data = self.materials.data(id).expect("stale material binding");
                for slot in data.textures.iter().flatten() {
                    texture(slot.texture);
                }
            }
        }
        if let Some(handle) = world.sky_state().texture {
            texture(handle);
        }
        self.gpu_meshes.poll(&self.meshes, resource_ctx, device_ctx);
    }

    /// 在 GPU idle 安全点释放全部 BLAS，保留常驻顶点/索引 buffer。
    pub(crate) fn release_all_blas(&mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        self.gpu_meshes.release_all_blas(&self.meshes, resource_ctx, device_ctx);
    }

    pub(crate) fn publish_textures(
        &mut self,
        completed: &mut VecDeque<CompletedTextureUpload>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        registry: &mut GfxResourceRegistry,
        bindings: &mut ShaderBindingSystem,
    ) {
        self.gpu_textures.publish_completed_uploads(
            completed,
            &self.textures,
            resource_ctx,
            device_ctx,
            registry,
            bindings,
        );
        self.materials.resolve_waiting(&self.textures, &self.gpu_textures);
    }

    pub(crate) fn upload_materials(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        cmd: &GfxCommandBuffer,
        barrier: GfxBarrierMask,
        label: FrameLabel,
    ) {
        self.materials.upload(resource_ctx, cmd, barrier, label);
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

    /// 返回已驻留的 Mesh GPU 几何（供光栅化模式与公用高亮描边直接复用，无需等待 BLAS）。
    pub fn mesh_geometries(&self, handle: MeshAssetHandle) -> Option<&[mesh_geometry::GpuGeometry]> {
        self.gpu_meshes.geometries(handle)
    }

    pub(crate) fn mesh_is_ready(&self, handle: MeshAssetHandle, require_blas: bool) -> bool {
        self.gpu_meshes.is_ready(handle, require_blas)
    }

    pub(crate) fn texture_binding(&self, handle: TextureAssetHandle) -> Option<BindlessSrvHandle> {
        self.gpu_textures.binding(handle)
    }

    /// 材质登记成功后，逻辑 slot 和材质参数在同一查询中有效。
    pub(crate) fn material_binding(&self, handle: MaterialAssetHandle) -> Option<(u32, &MaterialData)> {
        self.materials.binding(handle)
    }

    pub(crate) fn material_render_revision(&self, handle: MaterialAssetHandle) -> Option<u64> {
        self.materials.revision(handle)
    }

    pub(crate) fn available_material_slots(&self) -> usize {
        self.materials.free_slot_count()
    }

    /// Runtime 已关闭共享上传队列并确认在飞帧结束，资源才能进入显式释放。
    pub(crate) fn destroy(
        self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        registry: &mut GfxResourceRegistry,
        bindings: &mut ShaderBindingSystem,
    ) {
        self.materials.destroy(resource_ctx);
        self.gpu_textures.destroy(resource_ctx, device_ctx, registry, bindings);
        self.gpu_meshes.destroy(resource_ctx, device_ctx);
    }

    /// Editor 等 CPU 消费者使用的注册表版本，与 GPU 发布和 FIF 无关。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn texture_record(&self, handle: TextureAssetHandle) -> Option<&TextureRecord> {
        self.textures.get(handle)
    }

    pub(crate) fn texture_data(&self, handle: TextureAssetHandle) -> Option<&TextureData> {
        self.textures.get(handle)?.load.data()
    }

    pub fn prefab(&self, handle: PrefabAssetHandle) -> Option<&PrefabRecord> {
        self.prefabs.get(handle)
    }

    pub(crate) fn begin_prefab_load(&mut self, path: &Path) -> Result<(PrefabAssetHandle, bool), String> {
        if let Some(&id) = self.prefab_by_source.get(path) {
            if let LoadState::Failed(error) = &self.prefabs[id].load {
                return Err(error.clone());
            }
            return Ok((id, false));
        }
        let id = self.prefabs.insert(PrefabRecord {
            source: path.to_owned(),
            load: LoadState::Loading,
        });
        self.prefab_by_source.insert(path.to_owned(), id);
        self.revision = self.revision.saturating_add(1);
        Ok((id, true))
    }

    pub(crate) fn finish_prefab_load(&mut self, id: PrefabAssetHandle, result: Result<PrefabData, String>) {
        let record = &mut self.prefabs[id];
        assert!(matches!(record.load, LoadState::Loading));
        record.load = match result {
            Ok(data) => LoadState::Ready(data),
            Err(error) => {
                log::error!("Failed to load prefab {:?}: {error}", record.source);
                LoadState::Failed(error)
            }
        };
    }

    /// 模型引用也需要失败纹理的稳定身份。只有显式加载接口把已有错误返回调用方。
    pub(crate) fn begin_texture_load(
        &mut self,
        source: AssetSource,
        color_space: TextureColorSpace,
    ) -> (TextureAssetHandle, bool) {
        let key = TextureKey { source, color_space };
        if let Some(&id) = self.texture_by_source.get(&key) {
            return (id, false);
        }
        let id = self.textures.insert(TextureRecord {
            source: key.source.clone(),
            color_space,
            load: LoadState::Loading,
        });
        self.texture_by_source.insert(key, id);
        self.revision = self.revision.saturating_add(1);
        (id, true)
    }

    pub(crate) fn finish_texture_load(&mut self, id: TextureAssetHandle, result: Result<TextureData, String>) {
        let Some(record) = self.textures.get_mut(id) else {
            log::warn!("Discarding stale texture result {id:?}");
            return;
        };
        assert!(matches!(record.load, LoadState::Loading));
        record.load = match result {
            Ok(data) => LoadState::Ready(data),
            Err(error) => {
                log::error!("Failed to load texture {:?}: {error}", record.source);
                LoadState::Failed(error)
            }
        };
    }

    pub fn validate_binding(&self, binding: &MeshBinding) -> Result<(), String> {
        let mesh = self.mesh_data(binding.mesh).ok_or("stale mesh handle")?;
        if binding.materials.len() != mesh.submesh_count() {
            return Err(format!("material count mismatch for mesh {}", mesh.name));
        }
        if binding.materials.iter().any(|&h| self.material_data(h).is_none()) {
            return Err("stale material handle".into());
        }
        Ok(())
    }

    pub fn mesh_source(&self, handle: MeshAssetHandle) -> Option<ModelPart> {
        self.meshes.get(handle)?.source
    }

    pub fn material_source(&self, handle: MaterialAssetHandle) -> Option<ModelPart> {
        self.materials.source(handle)
    }

    pub fn mesh_handles(&self) -> impl Iterator<Item = MeshAssetHandle> + '_ {
        self.meshes.keys()
    }

    pub fn mesh_data(&self, handle: MeshAssetHandle) -> Option<&MeshData> {
        self.meshes.get(handle).map(|record| &record.data)
    }

    pub fn register_mesh(&mut self, data: MeshData) -> anyhow::Result<MeshAssetHandle> {
        data.validate().map_err(anyhow::Error::msg)?;
        Ok(self.insert_validated_mesh(data, None))
    }

    /// 批量导入先校验整批输入，随后复用这一登记路径。
    pub(crate) fn insert_validated_mesh(&mut self, data: MeshData, source: Option<ModelPart>) -> MeshAssetHandle {
        let handle = self.meshes.insert(MeshRecord { source, data });
        self.revision = self.revision.saturating_add(1);
        handle
    }

    pub fn material_handles(&self) -> impl Iterator<Item = MaterialAssetHandle> + '_ {
        self.materials.handles()
    }

    pub fn material_data(&self, handle: MaterialAssetHandle) -> Option<&MaterialData> {
        self.materials.data(handle)
    }

    pub fn register_material(&mut self, data: MaterialData) -> anyhow::Result<MaterialAssetHandle> {
        data.validate().map_err(anyhow::Error::msg)?;
        self.insert_validated_material(data, None)
    }

    pub(crate) fn insert_validated_material(
        &mut self,
        data: MaterialData,
        source: Option<ModelPart>,
    ) -> anyhow::Result<MaterialAssetHandle> {
        let handle = self.materials.register(data, source, &self.textures, &self.gpu_textures)?;
        self.revision = self.revision.saturating_add(1);
        Ok(handle)
    }

    pub fn update_material(&mut self, handle: MaterialAssetHandle, data: MaterialData) -> anyhow::Result<()> {
        if self.materials.update(handle, data, &self.textures, &self.gpu_textures)? {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(())
    }

    /// 调用方在随后的提交前处理材质引用；GPU 对象随后按帧同步退役。
    pub fn remove_material(&mut self, handle: MaterialAssetHandle) -> bool {
        let removed = self.materials.remove(handle);
        self.revision = self.revision.saturating_add(u64::from(removed));
        removed
    }

    /// 调用方在随后的提交前处理实例引用。
    pub fn remove_mesh(&mut self, handle: MeshAssetHandle) -> bool {
        let removed = self.meshes.remove(handle).is_some();
        self.revision = self.revision.saturating_add(u64::from(removed));
        removed
    }

    /// 调用方在随后的提交前处理材质与天空引用。
    pub fn remove_texture(&mut self, handle: TextureAssetHandle) -> bool {
        let Some(record) = self.textures.remove(handle) else {
            return false;
        };
        self.texture_by_source.remove(&TextureKey {
            source: record.source,
            color_space: record.color_space,
        });
        self.revision = self.revision.saturating_add(1);
        true
    }
}
