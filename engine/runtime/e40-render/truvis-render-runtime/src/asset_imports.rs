//! RenderThread 在 update 独占资产表，后台任务只持有请求输入。模板完成不会修改场景。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use truvis_asset::asset_load_service::{AssetLoadService, LoadResult};
use truvis_asset::handle::{
    LoadState, PrefabAssetHandle, RawTextureSource, SceneLoadDesc, SceneLoadHandle, TextureAssetHandle,
    TextureColorSpace, TextureLoadDesc, TextureLoadHandle,
};
use truvis_asset::material::MaterialData;
use truvis_asset::material_texture::{TextureChannel, TextureSlot};
use truvis_asset::prefab::{ImportedModel, MeshBinding, Node, PrefabData};

use crate::asset_system::{AssetSource, AssetSystem, ModelPart};

/// 只保留在途任务到长期身份的关联。每个结果消费一次，查询直接读取资产记录。
#[derive(Default)]
pub struct AssetImports {
    load_service: AssetLoadService,
    scene_loads: HashMap<SceneLoadHandle, PrefabAssetHandle>,
    texture_loads: HashMap<TextureLoadHandle, TextureAssetHandle>,
}

impl AssetImports {
    pub fn load_prefab(&mut self, assets: &mut AssetSystem, path: PathBuf) -> Result<PrefabAssetHandle, String> {
        let path = Self::source_path(path)?;
        let (id, new) = assets.begin_prefab_load(&path)?;
        if new {
            let task = self.load_service.request_scene(SceneLoadDesc { path });
            self.scene_loads.insert(task, id);
        }
        Ok(id)
    }

    pub fn import_texture(
        &mut self,
        assets: &mut AssetSystem,
        path: PathBuf,
        color_space: TextureColorSpace,
    ) -> Result<TextureAssetHandle, String> {
        let path = Self::source_path(path)?;
        let id = self.request_texture(
            assets,
            AssetSource::File { path: path.clone() },
            TextureLoadDesc::File { path, color_space },
        );
        match &assets.texture_record(id).unwrap().load {
            LoadState::Failed(error) => Err(error.clone()),
            _ => Ok(id),
        }
    }

    /// 缺失文件仍有稳定来源。实际 IO 错误由 worker 写回对应记录，可选贴图缺失不阻断整包。
    fn source_path(path: PathBuf) -> Result<PathBuf, String> {
        if path.as_os_str().is_empty() {
            return Err("empty asset path".into());
        }
        std::fs::canonicalize(&path)
            .or_else(|_| std::path::absolute(&path))
            .map_err(|err| format!("invalid asset path '{}': {err}", path.display()))
    }

    fn request_texture(
        &mut self,
        assets: &mut AssetSystem,
        source: AssetSource,
        desc: TextureLoadDesc,
    ) -> TextureAssetHandle {
        let (id, new) = assets.begin_texture_load(source, desc.color_space());
        if new {
            let task = self.load_service.request_texture(desc);
            self.texture_loads.insert(task, id);
        }
        id
    }

    pub(crate) fn poll(&mut self, assets: &mut AssetSystem) {
        while let Some(completion) = self.load_service.update() {
            match completion {
                LoadResult::Texture(task, result) => {
                    let id = self.texture_loads.remove(&task).expect("unmatched texture task");
                    assets.finish_texture_load(id, result);
                }
                LoadResult::Model(task, result) => {
                    let id = self.scene_loads.remove(&task).expect("unmatched model task");
                    let result = result.and_then(|model| self.register_model(assets, id, model));
                    assets.finish_prefab_load(id, result);
                }
            }
        }
    }

    /// reader 已校验最终几何与森林。整包通过引用、容量、参数和路径预检前，不登记任何子资产。
    fn register_model(
        &mut self,
        assets: &mut AssetSystem,
        prefab: PrefabAssetHandle,
        mut model: ImportedModel,
    ) -> Result<PrefabData, String> {
        if model.materials.len() > assets.available_material_slots() {
            return Err("model exceeds available material slots".into());
        }
        if model.meshes.iter().any(|mesh| mesh.submeshes.is_empty()) {
            return Err("empty mesh in model".into());
        }
        for node in &model.nodes {
            let Some(binding) = &node.mesh else { continue };
            let mesh = model
                .meshes
                .get(binding.mesh_index as usize)
                .ok_or_else(|| format!("node '{}' references missing mesh", node.name))?;
            if mesh.submesh_count() != binding.material_indices.len()
                || binding.material_indices.iter().any(|&i| i as usize >= model.materials.len())
            {
                return Err(format!("invalid material slots for node '{}'", node.name));
            }
        }
        let base = model.source_path.parent().unwrap_or(Path::new(""));
        for material in &mut model.materials {
            material.validate()?;
            for slot in material.textures.iter_mut().flatten() {
                if let RawTextureSource::ExternalPath(path) = &mut slot.texture {
                    *path = Self::source_path(base.join(&*path))?;
                }
            }
        }

        let meshes: Vec<_> = model
            .meshes
            .into_iter()
            .enumerate()
            .map(|(index, mesh)| assets.insert_validated_mesh(mesh, Some(ModelPart { prefab, index })))
            .collect();
        let mut materials = Vec::with_capacity(model.materials.len());
        for (index, raw) in model.materials.into_iter().enumerate() {
            let mut textures = [const { None }; TextureChannel::COUNT];
            for (channel, slot) in TextureChannel::ALL.into_iter().zip(raw.textures) {
                let Some(TextureSlot {
                    texture,
                    transform,
                    sampler,
                }) = slot
                else {
                    continue;
                };
                let color_space = channel.color_space();
                let (source, desc) = match texture {
                    RawTextureSource::ExternalPath(path) => {
                        (AssetSource::File { path: path.clone() }, TextureLoadDesc::File { path, color_space })
                    }
                    RawTextureSource::Embedded {
                        identity,
                        bytes,
                        mime_type,
                    } => (
                        AssetSource::Embedded {
                            scene_path: model.source_path.clone(),
                            image_index: identity.image_index,
                        },
                        TextureLoadDesc::Embedded {
                            identity,
                            bytes,
                            mime_type,
                            color_space,
                        },
                    ),
                };
                let texture = self.request_texture(assets, source, desc);
                textures[channel as usize] = Some(TextureSlot {
                    texture,
                    transform,
                    sampler,
                });
            }
            let data = MaterialData {
                textures,
                name: raw.name,
                base_color: raw.base_color,
                metallic: raw.metallic,
                roughness: raw.roughness,
                normal_scale: raw.normal_scale,
                class: raw.class,
                coverage: raw.coverage,
                emissive_factor: raw.emissive_factor,
            };
            materials.push(
                assets
                    .insert_validated_material(data, Some(ModelPart { prefab, index }))
                    .expect("material slots preflighted on RenderThread"),
            );
        }

        let nodes = model
            .nodes
            .into_iter()
            .map(|node| {
                let mesh = node.mesh.map(|raw| MeshBinding {
                    mesh: meshes[raw.mesh_index as usize],
                    materials: raw.material_indices.into_iter().map(|index| materials[index as usize]).collect(),
                });
                Node {
                    mesh,
                    name: node.name,
                    local_transform: node.local_transform,
                    children: node.children,
                }
            })
            .collect();
        Ok(PrefabData {
            nodes,
            scenes: model.scenes,
            default_scene: model.default_scene,
        })
    }
}
