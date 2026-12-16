use truvis_render_runtime::selection::WorldSubmeshSelection;
use truvis_asset::handle::MaterialAssetHandle;
use truvis_world::guid_new_type::NodeHandle;
use truvis_world::{GameWorld, LightTarget};

/// Renderer 唯一选择状态；使用 CPU 身份，不缓存 GPU slot 或材质。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneSelection {
    Submesh(WorldSubmeshSelection),
    Node(NodeHandle),
    Light(LightTarget),
}

impl SceneSelection {
    pub fn submesh(self) -> Option<WorldSubmeshSelection> {
        match self {
            Self::Submesh(value) => Some(value),
            Self::Node(_) | Self::Light(_) => None,
        }
    }

    pub fn light(self) -> Option<LightTarget> {
        match self {
            Self::Light(value) => Some(value),
            Self::Node(_) | Self::Submesh(_) => None,
        }
    }

    pub(crate) fn is_valid(self, world: &GameWorld) -> bool {
        match self {
            Self::Submesh(value) => world.mesh_binding(value.node).is_some_and(|instance| {
                instance.mesh == value.mesh && (value.submesh_index as usize) < instance.materials.len()
            }),
            Self::Node(id) => world.node(id).is_some(),
            Self::Light(value) => world.light_position(value).is_some(),
        }
    }
}

/// 通知只携带组装 Editor DTO 所需的瞬时数据，不成为第二份 selection。
#[derive(Clone, Copy)]
pub enum SelectionChange {
    Submesh {
        selection: WorldSubmeshSelection,
        material: MaterialAssetHandle,
    },
    Node(NodeHandle),
    Light(LightTarget),
}
