mod lights;
mod nodes;
mod sky;

use indexmap::IndexSet;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::prefab::MeshBinding;
use truvis_shader_binding::gpu;

use crate::{LightHandle, NodeHandle};

pub use nodes::WorldNode;
pub use sky::SceneSkyState;

/// 当前 World 的 CPU 场景权威。
///
/// 实例、灯光和环境在 update 阶段提交。资产 handle 在场景中只表示引用。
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
    /// live point light 存储；GPU 侧打包和上传由 render runtime 处理。
    all_point_lights: SlotMap<LightHandle, gpu::engine::light::PointLight>,
    /// live spot light 存储；与 point light 分开保存，避免 CPU 语义层提前引入统一 light class。
    all_spot_lights: SlotMap<LightHandle, gpu::engine::light::SpotLight>,
    /// live area light 存储；矩形单面发光的采样语义由 realtime RT shader 解释。
    all_area_lights: SlotMap<LightHandle, gpu::engine::light::AreaLight>,
    /// point/spot/area light 语义变化版本，用于渲染端拒绝不匹配的 ReSTIR history。
    light_revision: u32,
}

impl GameWorld {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回 CPU scene 的单调递增全局语义版本。
    ///
    /// 该版本不会在 prepare 时清零，也不表示 GPU prepare 已完成；Editor
    /// 只用它检测多次最终一致查询之间是否发生 CPU 语义变化。
    #[inline]
    pub fn scene_version(&self) -> u64 {
        self.scene_version
    }

    /// prepare 同步接管整个批次；CPU 最终状态仍由 GameWorld 持有。
    pub fn take_instance_changes(&mut self) -> IndexSet<NodeHandle> {
        std::mem::take(&mut self.changed_instances)
    }

    fn bump_scene_version(&mut self) {
        // u64 饱和在实际工程生命周期内不可达；使用饱和加法保持“不会回退”的协议契约。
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
