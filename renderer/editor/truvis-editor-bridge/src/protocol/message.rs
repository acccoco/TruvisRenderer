use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::protocol::{
    EditorError, EnvironmentDetailsDto, EnvironmentPatch, LightDetailsDto, LightId, LightPatch, MaterialDto,
    MaterialId, MaterialPatch, NodeDetailsDto, NodeId, SceneObjectsPage, SceneVersion, SelectionDto,
};

/// 不修改 GameWorld 的 Editor 查询。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(tag = "type", rename_all = "snake_case")]
pub enum EditorQuery {
    GetSceneVersion,
    GetEnvironment,
    GetSelection,
    GetLightDetails {
        light_id: LightId,
    },
    GetSceneObjects {
        offset: u32,
        limit: u16,
        expected_scene_version: Option<SceneVersion>,
    },
    GetNodeDetails {
        node_id: NodeId,
    },
    GetMaterial {
        material_id: MaterialId,
    },
}

/// 修改 CPU GameWorld 权威状态的 Editor 命令。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(tag = "type", rename_all = "snake_case")]
pub enum EditorCommand {
    SelectNode {
        node_id: NodeId,
    },
    UpdateLight {
        light_id: LightId,
        patch: LightPatch,
    },
    UpdateEnvironment {
        patch: EnvironmentPatch,
    },
    UpdateMaterial {
        material_id: MaterialId,
        patch: MaterialPatch,
    },
}

/// Web 发送的领域请求分类。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "category", content = "payload", rename_all = "snake_case")]
#[ts(tag = "category", content = "payload", rename_all = "snake_case")]
pub enum EditorRequest {
    Query(EditorQuery),
    Command(EditorCommand),
}

/// Renderer 对指定请求返回的领域结果。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
#[ts(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum EditorResponse {
    SceneVersion(SceneVersion),
    Selection(Option<SelectionDto>),
    LightDetails(LightDetailsDto),
    Environment(EnvironmentDetailsDto),
    LightApplied(LightDetailsDto),
    EnvironmentApplied(EnvironmentDetailsDto),
    SceneObjects(SceneObjectsPage),
    NodeDetails(NodeDetailsDto),
    Material(MaterialDto),
    CommandApplied {
        scene_version: SceneVersion,
        material: MaterialDto,
    },
    Error(EditorError),
}

/// Renderer 主动发送的 best-effort 通知。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
#[ts(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum EditorNotification {
    SelectionChanged(Option<SelectionDto>),
    SceneVersionChanged(SceneVersion),
}
