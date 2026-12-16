use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::protocol::{LightId, LightKindDto, MaterialId, NodeId};

/// Web 可理解的当前网格或灯光 selection。
///
/// node/material ID 都直接来源于当前 GameWorld SlotMap key；submesh index 是 node-local
/// 顺序，不表示 GPU geometry slot。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(tag = "type", rename_all = "snake_case")]
pub enum SelectionDto {
    Node {
        node_id: NodeId,
    },
    Submesh {
        node_id: NodeId,
        submesh_index: u32,
        material_id: MaterialId,
    },
    Light {
        light_id: LightId,
        kind: LightKindDto,
    },
}
