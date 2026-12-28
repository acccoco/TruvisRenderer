mod lights;
mod nodes;
mod sky;

use indexmap::IndexSet;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::prefab::MeshBinding;

use crate::{LightHandle, NodeHandle};

pub use lights::{AreaLight, PointLight, SpotLight};
pub use nodes::WorldNode;
pub use sky::SceneSkyState;

/// 当前 World 的 CPU 场景权威。
///
/// 实例、灯光和环境在 update 阶段提交。资产 handle 在场景中只表示引用，不包含任何 GPU/Shader ABI 类型。
#[derive(Default)]
pub struct GameWorld {
    /// CPU scene 的全局语义版本；只在实际 mutation 成功后推进，失败和 no-op 不推进。
    scene_version: u64,
    /// 节点是身份和变换的唯一来源，只有挂载几何的节点进入第二张表。
    roots: Vec<NodeHandle>,
    nodes: SlotMap<NodeHandle, WorldNode>,
    mesh_instances: SecondaryMap<NodeHandle, MeshBinding>,
    /// 只记录待对账身份，包含已删除 handle；紧凑存储使消费成本与变更数相关。
    changed_instances: IndexSet<NodeHandle>,
    /// CPU sky / environment 权威状态。
    sky_state: SceneSkyState,
    /// 纯 CPU live point light 存储；GPU ABI 转换与上传由 render runtime 处理。
    all_point_lights: SlotMap<LightHandle, PointLight>,
    /// 纯 CPU live spot light 存储。
    all_spot_lights: SlotMap<LightHandle, SpotLight>,
    /// 纯 CPU live area light 存储。
    all_area_lights: SlotMap<LightHandle, AreaLight>,
    /// point/spot/area light 语义变化版本，用于渲染端判断历史是否仍然有效。
    light_revision: u32,
}

impl GameWorld {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回 CPU scene 的单调递增全局语义版本。
    #[inline]
    pub fn scene_version(&self) -> u64 {
        self.scene_version
    }

    /// prepare 同步接管整个批次；CPU 最终状态仍由 GameWorld 持有。
    pub fn take_instance_changes(&mut self) -> IndexSet<NodeHandle> {
        std::mem::take(&mut self.changed_instances)
    }

    fn bump_scene_version(&mut self) {
        self.scene_version = self.scene_version.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use slotmap::KeyData;

    use truvis_asset::handle::{MaterialAssetHandle, MeshAssetHandle};

    use super::*;
    use crate::SceneEditError;

    #[test]
    fn validates_instance_material_count_against_mesh_submeshes() {
        let mut scene = GameWorld::new();
        let mesh = MeshAssetHandle::from(KeyData::from_ffi(1));
        let material_a = MaterialAssetHandle::from(KeyData::from_ffi(1));
        let material_b = MaterialAssetHandle::from(KeyData::from_ffi(2));

        let node = scene.create_node("mesh".into(), None, glam::Mat4::IDENTITY).unwrap();
        let err = scene
            .set_mesh(
                node,
                MeshBinding {
                    mesh,
                    materials: vec![material_a],
                },
                2,
            )
            .unwrap_err();
        assert_eq!(err, SceneEditError::MaterialCountMismatch { expected: 2, actual: 1 });

        scene
            .set_mesh(
                node,
                MeshBinding {
                    mesh,
                    materials: vec![material_a, material_b],
                },
                2,
            )
            .unwrap();
        let err = scene
            .set_mesh(
                node,
                MeshBinding {
                    mesh,
                    materials: vec![material_a],
                },
                2,
            )
            .unwrap_err();
        assert_eq!(err, SceneEditError::MaterialCountMismatch { expected: 2, actual: 1 });
    }
}
