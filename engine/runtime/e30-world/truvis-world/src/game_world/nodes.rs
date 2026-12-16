//! 层级写入只在 GameWorld 内进行。所有可失败的检查均在改树或交付变更前完成。

use glam::Mat4;

use truvis_asset::prefab::{MeshBinding, PrefabData, PrefabSelection};

use crate::guid_new_type::NodeHandle;
use crate::{GameWorld, SceneEditError, SceneHandleKind};

/// World 对外只提供共享借用。世界矩阵是立即更新的只读缓存，允许累计 shear。
pub struct WorldNode {
    pub name: String,
    pub parent: Option<NodeHandle>,
    pub children: Vec<NodeHandle>,
    pub local_transform: Mat4,
    pub world_transform: Mat4,
}

impl WorldNode {
    fn validate(matrix: Mat4, invertible: bool) -> Result<(), SceneEditError> {
        if !matrix.is_finite() || matrix.row(3) != glam::Vec4::W {
            return Err(SceneEditError::InvalidNodeData {
                reason: "transform must be finite and affine".into(),
            });
        }
        if invertible {
            let det = matrix.determinant();
            if !det.is_finite() || det == 0.0 || !matrix.inverse().is_finite() {
                return Err(SceneEditError::InvalidNodeData {
                    reason: "transform has no finite inverse".into(),
                });
            }
        }
        Ok(())
    }
}

impl GameWorld {
    const STALE_NODE: SceneEditError = SceneEditError::StaleHandle {
        kind: SceneHandleKind::Node,
    };

    pub fn roots(&self) -> &[NodeHandle] {
        &self.roots
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    pub fn node(&self, id: NodeHandle) -> Option<&WorldNode> {
        self.nodes.get(id)
    }
    pub fn mesh_binding(&self, id: NodeHandle) -> Option<&MeshBinding> {
        self.mesh_instances.get(id)
    }
    pub fn mesh_instances(&self) -> impl Iterator<Item = (NodeHandle, &MeshBinding)> {
        self.mesh_instances.iter()
    }

    fn parent_matrix(&self, parent: Option<NodeHandle>) -> Result<Mat4, SceneEditError> {
        match parent {
            Some(id) => Ok(self.node(id).ok_or(Self::STALE_NODE)?.world_transform),
            None => Ok(Mat4::IDENTITY),
        }
    }

    fn children_mut(&mut self, parent: Option<NodeHandle>) -> &mut Vec<NodeHandle> {
        match parent {
            Some(id) => &mut self.nodes[id].children,
            None => &mut self.roots,
        }
    }

    /// 只接收已校验的父节点、矩阵及绑定。批量放入与程序化创建共用挂接顺序。
    fn insert_node(
        &mut self,
        name: String,
        parent: Option<NodeHandle>,
        local: Mat4,
        mesh: Option<MeshBinding>,
    ) -> NodeHandle {
        let world_transform = parent.map_or(local, |p| self.nodes[p].world_transform * local);
        let id = self.nodes.insert(WorldNode {
            name,
            parent,
            children: Vec::new(),
            local_transform: local,
            world_transform,
        });
        self.children_mut(parent).push(id);
        if let Some(binding) = mesh {
            self.mesh_instances.insert(id, binding);
            self.changed_instances.insert(id);
        }
        id
    }

    pub fn create_node(
        &mut self,
        name: String,
        parent: Option<NodeHandle>,
        local: Mat4,
    ) -> Result<NodeHandle, SceneEditError> {
        WorldNode::validate(local, false)?;
        WorldNode::validate(self.parent_matrix(parent)? * local, false)?;
        let id = self.insert_node(name, parent, local, None);
        self.bump_scene_version();
        Ok(id)
    }

    /// 用调用方提供的只读校验检查共享资产，World 不持有资产系统或模板引用。
    pub fn instantiate(
        &mut self,
        data: &PrefabData,
        selection: PrefabSelection,
        parent: Option<NodeHandle>,
        placement: Mat4,
        validate_binding: impl Fn(&MeshBinding) -> Result<(), String>,
    ) -> Result<Vec<NodeHandle>, SceneEditError> {
        let invalid = |reason| SceneEditError::InvalidNodeData { reason };
        let roots = data.select(selection).map_err(invalid)?;
        let parent_world = self.parent_matrix(parent)?;
        WorldNode::validate(placement, false)?;
        let mut check = Vec::new();
        for &root in &roots {
            check.push((root, parent_world, placement * data.nodes[root.0].local_transform));
            while let Some((index, parent_world, local)) = check.pop() {
                let node = &data.nodes[index.0];
                WorldNode::validate(local, false)?;
                let world = parent_world * local;
                WorldNode::validate(world, node.mesh.is_some())?;
                if let Some(binding) = &node.mesh {
                    validate_binding(binding).map_err(invalid)?;
                }
                check.extend(node.children.iter().map(|&child| (child, world, data.nodes[child.0].local_transform)));
            }
        }

        // 单父森林没有跨节点引用。先建父节点，栈只携带尚未挂接的孩子和新父句柄。
        let mut created = Vec::with_capacity(roots.len());
        let mut pending = Vec::new();
        for root in roots {
            let node = &data.nodes[root.0];
            let id = self.insert_node(node.name.clone(), parent, placement * node.local_transform, node.mesh.clone());
            created.push(id);
            pending.extend(node.children.iter().rev().map(|&child| (child, id)));
            while let Some((index, parent)) = pending.pop() {
                let node = &data.nodes[index.0];
                let id = self.insert_node(node.name.clone(), Some(parent), node.local_transform, node.mesh.clone());
                pending.extend(node.children.iter().rev().map(|&child| (child, id)));
            }
        }
        if !created.is_empty() {
            self.bump_scene_version();
        }
        Ok(created)
    }

    pub fn rename_node(&mut self, id: NodeHandle, name: String) -> Result<(), SceneEditError> {
        let node = self.nodes.get_mut(id).ok_or(Self::STALE_NODE)?;
        if node.name != name {
            node.name = name;
            self.bump_scene_version();
        }
        Ok(())
    }

    /// 调用方从实际 Mesh 解析槽数并检查资产身份。更换网格保留原节点和子树。
    pub fn set_mesh(&mut self, id: NodeHandle, binding: MeshBinding, expected: usize) -> Result<(), SceneEditError> {
        let node = self.node(id).ok_or(Self::STALE_NODE)?;
        WorldNode::validate(node.world_transform, true)?;
        if expected == 0 || binding.materials.len() != expected {
            return Err(SceneEditError::MaterialCountMismatch {
                expected,
                actual: binding.materials.len(),
            });
        }
        if self.mesh_binding(id) != Some(&binding) {
            self.mesh_instances.insert(id, binding);
            self.changed_instances.insert(id);
            self.bump_scene_version();
        }
        Ok(())
    }

    pub fn detach_mesh(&mut self, id: NodeHandle) -> Result<(), SceneEditError> {
        self.node(id).ok_or(Self::STALE_NODE)?;
        if self.mesh_instances.remove(id).is_some() {
            self.changed_instances.insert(id);
            self.bump_scene_version();
        }
        Ok(())
    }

    pub fn remove_subtree(&mut self, id: NodeHandle) -> Result<(), SceneEditError> {
        let parent = self.node(id).ok_or(Self::STALE_NODE)?.parent;
        self.children_mut(parent).retain(|&child| child != id);
        let mut pending = vec![id];
        while let Some(key) = pending.pop() {
            // SecondaryMap 不会跟随主表删除。先交付旧 generation，避免同帧复用覆盖旧绑定。
            if self.mesh_instances.remove(key).is_some() {
                self.changed_instances.insert(key);
            }
            pending.extend(self.nodes.remove(key).unwrap().children);
        }
        self.bump_scene_version();
        Ok(())
    }

    /// Gizmo 输入世界矩阵。先还原 local，避免把父节点变换重复应用到子节点。
    pub fn set_world_transform(&mut self, id: NodeHandle, world: Mat4) -> Result<(), SceneEditError> {
        let node = self.node(id).ok_or(Self::STALE_NODE)?;
        if node.world_transform == world {
            return Ok(());
        }
        let parent = self.parent_matrix(node.parent)?;
        WorldNode::validate(parent, true)?;
        WorldNode::validate(world, false)?;
        // 仿射求逆保持最后一行精确为 (0, 0, 0, 1)，避免普通矩阵求逆的舍入误差导致误拒绝。
        let inverse = glam::Affine3A::from_mat4(parent).inverse();
        self.set_local_transform(id, Mat4::from(inverse) * world)
    }

    pub fn set_local_transform(&mut self, id: NodeHandle, local: Mat4) -> Result<(), SceneEditError> {
        let node = self.node(id).ok_or(Self::STALE_NODE)?;
        if node.local_transform == local {
            return Ok(());
        }
        WorldNode::validate(local, false)?;
        let mut pending = vec![(id, self.parent_matrix(node.parent)? * local)];
        let mut changes = Vec::new();
        while let Some((key, world)) = pending.pop() {
            let current = &self.nodes[key];
            if current.world_transform == world {
                continue;
            }
            WorldNode::validate(world, self.mesh_instances.contains_key(key))?;
            changes.push((key, world));
            pending.extend(current.children.iter().map(|&child| (child, world * self.nodes[child].local_transform)));
        }

        self.nodes[id].local_transform = local;
        for (key, world) in changes {
            self.nodes[key].world_transform = world;
            if self.mesh_instances.contains_key(key) {
                self.changed_instances.insert(key);
            }
        }
        self.bump_scene_version();
        Ok(())
    }
}
