use serde::{Deserialize, Serialize};

use super::{
    EditorError, MaterialDto, MaterialId, MaterialPatch, NodeDetailsDto, NodeId, NodeTransformDto, SceneObjectsPage,
    SceneVersion,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomationQuery {
    GetSceneSummary,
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
    GetPrefabStatus {
        prefab_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomationCommand {
    InstantiatePrefab {
        prefab_id: String,
        parent: Option<NodeId>,
        scene: Option<usize>,
        subtree: Option<usize>,
        placement: Option<NodeTransformDto>,
        expected_scene_version: Option<SceneVersion>,
    },
    UpdateTransform {
        node_id: NodeId,
        transform: NodeTransformDto,
        expected_scene_version: Option<SceneVersion>,
    },
    UpdateMaterial {
        material_id: MaterialId,
        patch: MaterialPatch,
        expected_scene_version: Option<SceneVersion>,
    },
    LoadPrefab {
        path: String,
        expected_scene_version: Option<SceneVersion>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "category", content = "payload", rename_all = "snake_case")]
pub enum AutomationRequest {
    Query(AutomationQuery),
    Command(AutomationCommand),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum AutomationResponse {
    SceneSummary(SceneSummaryDto),
    SceneObjects(SceneObjectsPage),
    NodeDetails(NodeDetailsDto),
    Material(MaterialDto),
    CommandApplied {
        scene_version: SceneVersion,
        material: Option<MaterialDto>,
    },
    PrefabInstantiated {
        roots: Vec<NodeId>,
        scene_version: SceneVersion,
    },
    PrefabAccepted {
        prefab_id: String,
        scene_version: SceneVersion,
    },
    PrefabStatus(PrefabStatusDto),
    Error(EditorError),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneSummaryDto {
    pub scene_version: SceneVersion,
    pub object_count: u32,
    pub material_count: u32,
    pub mesh_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefabStatusDto {
    pub prefab_id: String,
    pub status: String,
    pub error: Option<String>,
    pub default_scene: Option<usize>,
    pub scenes: Vec<PrefabSceneDto>,
    pub nodes: Vec<PrefabNodeDto>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefabSceneDto {
    pub name: Option<String>,
    pub roots: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrefabNodeDto {
    pub name: String,
    pub children: Vec<usize>,
    pub has_mesh: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum AutomationNotification {
    SceneVersionChanged(SceneVersion),
}
