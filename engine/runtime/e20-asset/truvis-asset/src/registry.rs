//! 纯 CPU 共享资产注册表。
//!
//! 本模块不持有任何 Vulkan/GPU 对象或 Shader ABI 类型；GPU 镜像、slot 分配与 timeline 上传
//! 由 render runtime 的 `GpuAssetSystem` 通过 `SecondaryMap` 按需同步。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use slotmap::SlotMap;

use crate::handle::{MaterialAssetHandle, MeshAssetHandle, PrefabAssetHandle, TextureAssetHandle};
use crate::load::LoadState;
use crate::material::MaterialData;
use crate::mesh::MeshData;
use crate::prefab::{MeshBinding, PrefabData};
use crate::texture::{TextureColorSpace, TextureData};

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

pub struct MeshRecord {
    pub source: Option<ModelPart>,
    pub data: MeshData,
}

pub struct MaterialRecord {
    pub source: Option<ModelPart>,
    pub data: MaterialData,
    /// 仅在渲染参数变化时推进；修改名称等纯 CPU 元数据不会触发 GPU 上传。
    pub render_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TextureKey {
    source: AssetSource,
    color_space: TextureColorSpace,
}

/// 纯 CPU 共享资产注册表。
pub struct AssetRegistry {
    textures: SlotMap<TextureAssetHandle, TextureRecord>,
    texture_by_source: HashMap<TextureKey, TextureAssetHandle>,
    prefabs: SlotMap<PrefabAssetHandle, PrefabRecord>,
    prefab_by_source: HashMap<PathBuf, PrefabAssetHandle>,
    meshes: SlotMap<MeshAssetHandle, MeshRecord>,
    materials: SlotMap<MaterialAssetHandle, MaterialRecord>,
    revision: u64,
}

impl Default for AssetRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetRegistry {
    pub fn new() -> Self {
        Self {
            textures: SlotMap::with_key(),
            texture_by_source: HashMap::new(),
            prefabs: SlotMap::with_key(),
            prefab_by_source: HashMap::new(),
            meshes: SlotMap::with_key(),
            materials: SlotMap::with_key(),
            revision: 0,
        }
    }

    /// Editor 等 CPU 消费者使用的注册表版本，与 GPU 发布和 FIF 无关。
    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn textures(&self) -> &SlotMap<TextureAssetHandle, TextureRecord> {
        &self.textures
    }

    pub fn texture_record(&self, handle: TextureAssetHandle) -> Option<&TextureRecord> {
        self.textures.get(handle)
    }

    pub fn texture_data(&self, handle: TextureAssetHandle) -> Option<&TextureData> {
        self.textures.get(handle)?.load.data()
    }

    pub fn prefab(&self, handle: PrefabAssetHandle) -> Option<&PrefabRecord> {
        self.prefabs.get(handle)
    }

    pub fn begin_prefab_load(&mut self, path: &Path) -> Result<(PrefabAssetHandle, bool), String> {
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

    pub fn finish_prefab_load(&mut self, id: PrefabAssetHandle, result: Result<PrefabData, String>) {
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
    pub fn begin_texture_load(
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

    pub fn finish_texture_load(&mut self, id: TextureAssetHandle, result: Result<TextureData, String>) {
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

    pub fn meshes(&self) -> &SlotMap<MeshAssetHandle, MeshRecord> {
        &self.meshes
    }

    pub fn mesh_source(&self, handle: MeshAssetHandle) -> Option<ModelPart> {
        self.meshes.get(handle)?.source
    }

    pub fn mesh_handles(&self) -> impl Iterator<Item = MeshAssetHandle> + '_ {
        self.meshes.keys()
    }

    pub fn mesh_data(&self, handle: MeshAssetHandle) -> Option<&MeshData> {
        self.meshes.get(handle).map(|record| &record.data)
    }

    pub fn register_mesh(&mut self, data: MeshData) -> Result<MeshAssetHandle, String> {
        data.validate()?;
        Ok(self.insert_validated_mesh(data, None))
    }

    pub(crate) fn insert_validated_mesh(&mut self, data: MeshData, source: Option<ModelPart>) -> MeshAssetHandle {
        let handle = self.meshes.insert(MeshRecord { source, data });
        self.revision = self.revision.saturating_add(1);
        handle
    }

    pub fn materials(&self) -> &SlotMap<MaterialAssetHandle, MaterialRecord> {
        &self.materials
    }

    pub fn material_record(&self, handle: MaterialAssetHandle) -> Option<&MaterialRecord> {
        self.materials.get(handle)
    }

    pub fn material_source(&self, handle: MaterialAssetHandle) -> Option<ModelPart> {
        self.materials.get(handle)?.source
    }

    pub fn material_handles(&self) -> impl Iterator<Item = MaterialAssetHandle> + '_ {
        self.materials.keys()
    }

    pub fn material_data(&self, handle: MaterialAssetHandle) -> Option<&MaterialData> {
        self.materials.get(handle).map(|record| &record.data)
    }

    pub fn material_render_revision(&self, handle: MaterialAssetHandle) -> Option<u64> {
        self.materials.get(handle).map(|record| record.render_revision)
    }

    pub fn register_material(&mut self, data: MaterialData) -> Result<MaterialAssetHandle, String> {
        data.validate()?;
        Ok(self.insert_validated_material(data, None))
    }

    pub(crate) fn insert_validated_material(
        &mut self,
        data: MaterialData,
        source: Option<ModelPart>,
    ) -> MaterialAssetHandle {
        let handle = self.materials.insert(MaterialRecord {
            source,
            data,
            render_revision: 1,
        });
        self.revision = self.revision.saturating_add(1);
        handle
    }

    pub fn update_material(&mut self, handle: MaterialAssetHandle, data: MaterialData) -> Result<(), String> {
        data.validate()?;
        let record = self.materials.get_mut(handle).ok_or("stale material asset handle")?;
        if record.data == data {
            return Ok(());
        }
        let render_changed = !Self::same_render_projection(&record.data, &data);
        record.data = data;
        if render_changed {
            record.render_revision = record.render_revision.saturating_add(1);
        }
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    pub fn remove_material(&mut self, handle: MaterialAssetHandle) -> bool {
        let removed = self.materials.remove(handle).is_some();
        self.revision = self.revision.saturating_add(u64::from(removed));
        removed
    }

    pub fn remove_mesh(&mut self, handle: MeshAssetHandle) -> bool {
        let removed = self.meshes.remove(handle).is_some();
        self.revision = self.revision.saturating_add(u64::from(removed));
        removed
    }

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

    fn same_render_projection(left: &MaterialData, right: &MaterialData) -> bool {
        left.base_color == right.base_color
            && left.metallic == right.metallic
            && left.roughness == right.roughness
            && left.class == right.class
            && left.coverage == right.coverage
            && left.textures == right.textures
            && left.normal_scale == right.normal_scale
            && left.emissive_factor == right.emissive_factor
    }
}
