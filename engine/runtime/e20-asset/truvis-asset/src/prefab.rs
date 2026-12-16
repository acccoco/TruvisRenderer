//! Import 与 Load 共用同一节点布局。局部索引在登记时解析一次，模板发布后只读。

use std::path::PathBuf;

use crate::handle::{MaterialAssetHandle, MeshAssetHandle};
use crate::material::RawMaterialData;
use crate::mesh::MeshData;

/// 索引仅在所属模型内有效，不能用作 World 的节点身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeId(pub usize);

#[derive(Debug)]
pub struct Node<B> {
    pub name: String,
    pub local_transform: glam::Mat4,
    pub children: Vec<NodeId>,
    pub mesh: Option<B>,
}

#[derive(Debug)]
pub struct RootSet {
    pub name: Option<String>,
    pub roots: Vec<NodeId>,
}

#[derive(Debug, Clone)]
pub struct RawBinding {
    pub mesh_index: u32,
    pub material_indices: Vec<u32>,
}

/// 材质槽与 Submesh 一一对应。放入时只复制句柄，后续可以逐节点改绑。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeshBinding {
    pub mesh: MeshAssetHandle,
    pub materials: Vec<MaterialAssetHandle>,
}

/// 两种 reader 都只交付已校验的有序森林和最终几何，FFI 对象在交付前已释放。
#[derive(Debug)]
pub struct ImportedModel {
    pub source_path: PathBuf,
    pub meshes: Vec<MeshData>,
    pub materials: Vec<RawMaterialData>,
    pub nodes: Vec<Node<RawBinding>>,
    pub scenes: Vec<RootSet>,
    pub default_scene: Option<usize>,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum PrefabSelection {
    #[default]
    Default,
    Scene(usize),
    Subtree(NodeId),
}

#[derive(Debug)]
pub struct PrefabData {
    pub nodes: Vec<Node<MeshBinding>>,
    pub scenes: Vec<RootSet>,
    pub default_scene: Option<usize>,
}

impl PrefabData {
    /// 选择仅决定放入范围。没有源 scene 时，reader 已按声明顺序收集所有无父节点。
    pub fn select(&self, selection: PrefabSelection) -> Result<Vec<NodeId>, String> {
        let index = match selection {
            PrefabSelection::Default => self.default_scene.unwrap_or(0),
            PrefabSelection::Scene(index) => index,
            PrefabSelection::Subtree(id) => {
                self.nodes.get(id.0).ok_or_else(|| format!("unknown prefab node {}", id.0))?;
                return Ok(vec![id]);
            }
        };
        self.scenes.get(index).map(|scene| scene.roots.clone()).ok_or_else(|| format!("unknown prefab scene {index}"))
    }
}
