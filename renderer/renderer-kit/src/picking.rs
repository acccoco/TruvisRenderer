//! 跨渲染模式共享的拾取与选择契约。
//!
//! 只携带 CPU 权威 handle 与世界空间几何信息，不暴露任何 GPU instance slot 或模式私有状态。

use truvis_asset::handle::{MaterialAssetHandle, MeshAssetHandle};
use truvis_world::NodeHandle;

/// CPU `GameWorld` 语义下的单个 submesh 选择。
///
/// `mesh` 是选中时的绑定快照，换 Mesh 后即使槽位序号相同也不能沿用旧选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldSubmeshSelection {
    pub node: NodeHandle,
    pub mesh: MeshAssetHandle,
    pub submesh_index: u32,
}

/// 跨渲染模式统一的拾取射线（世界空间，单位 m）。
#[derive(Clone, Copy, Debug)]
pub struct PickRay {
    pub origin_ws: glam::Vec3,
    pub direction_ws: glam::Vec3,
    pub t_min: f32,
    pub t_max: f32,
}

/// 单条拾取请求的关联 ID（由宿主 `ViewportInteraction` 单调分配）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PickQueryId(pub u64);

/// 统一拾取查询请求：同时提供归一化视口坐标与世界射线，模式按自身实现各取所需。
///
/// - 光栅模式使用 `uv_norm` 采样 ID + Depth Buffer 并反投影世界坐标；
/// - 光追/路径追踪模式使用 `ray` 执行精确 Inline RayQuery。
#[derive(Clone, Copy, Debug)]
pub struct PickQuery {
    pub id: PickQueryId,
    /// 归一化视口坐标 [0, 1]（左上角为 (0, 0)）。
    pub uv_norm: [f32; 2],
    pub ray: PickRay,
}

/// 已还原为 CPU 权威句柄的拾取命中结果。
#[derive(Clone, Debug)]
pub struct PickHit {
    pub node: NodeHandle,
    pub mesh: MeshAssetHandle,
    pub material: MaterialAssetHandle,
    pub submesh_index: u32,
    /// 光栅 ID 模式不输出 triangle index 时为 `None`。
    pub primitive_index: Option<u32>,
    pub position_ws: glam::Vec3,
    pub normal_ws: glam::Vec3,
    /// 光栅 ID 模式不回读 UV 时为 `None`。
    pub uv: Option<glam::Vec2>,
    pub hit_t: f32,
}

#[derive(Clone, Debug)]
pub enum PickResult {
    Miss,
    Hit(PickHit),
}

#[derive(Clone, Debug)]
pub struct CompletedPick {
    pub id: PickQueryId,
    pub result: PickResult,
}
