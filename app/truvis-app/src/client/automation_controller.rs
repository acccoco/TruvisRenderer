use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use truvis_asset::{
    handle::PrefabAssetHandle,
    load::LoadState,
    prefab::{NodeId, PrefabSelection},
};
use truvis_editor_bridge::{
    AutomationRendererEndpoint, RequestEnvelope,
    protocol::{
        AutomationCommand, AutomationQuery, AutomationRequest, AutomationResponse, EditorError, EditorErrorCode,
        NodeTransformDto, PrefabNodeDto, PrefabSceneDto, PrefabStatusDto, SceneSummaryDto, SceneVersion,
    },
};
use truvis_render_runtime::assets::{AssetImports, AssetSystem};
use truvis_world::{GameWorld, TransformTrs};

use super::scene_adapter::WorldSceneAdapter;

#[derive(Clone, Copy, Debug)]
pub(crate) struct AutomationControllerConfig
{
    pub(crate) max_requests_per_frame: usize,
    pub(crate) max_time_per_frame: Duration,
}

impl Default for AutomationControllerConfig
{
    fn default() -> Self
    {
        Self {
            max_requests_per_frame: 16,
            max_time_per_frame: Duration::from_micros(500),
        }
    }
}

pub(crate) struct AutomationController
{
    endpoint: AutomationRendererEndpoint,
    config: AutomationControllerConfig,
}

impl AutomationController
{
    pub(crate) fn new(endpoint: AutomationRendererEndpoint) -> Self
    {
        Self {
            endpoint,
            config: AutomationControllerConfig::default(),
        }
    }

    pub(crate) fn process_requests(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        imports: &mut AssetImports,
    )
    {
        let started = Instant::now();
        for _ in 0..self.config.max_requests_per_frame {
            if started.elapsed() >= self.config.max_time_per_frame {
                break;
            }
            let envelope = match self.endpoint.try_receive_request() {
                Ok(envelope) => envelope,
                Err(
                    tokio::sync::mpsc::error::TryRecvError::Empty |
                    tokio::sync::mpsc::error::TryRecvError::Disconnected,
                ) => break,
            };
            self.process_request(world, assets, imports, envelope);
        }
    }

    fn process_request(
        &self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        imports: &mut AssetImports,
        envelope: RequestEnvelope<AutomationRequest, AutomationResponse>,
    )
    {
        let response = match envelope.request {
            AutomationRequest::Query(query) => Self::query(world, assets, query),
            AutomationRequest::Command(command) => Self::command(world, assets, imports, command),
        };
        let _ = envelope.reply.send(response.unwrap_or_else(AutomationResponse::Error));
    }

    fn query(world: &GameWorld, assets: &AssetSystem, query: AutomationQuery)
    -> Result<AutomationResponse, EditorError>
    {
        Ok(match query {
            AutomationQuery::GetSceneSummary => AutomationResponse::SceneSummary(SceneSummaryDto {
                scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                object_count: world.node_count() as u32,
                material_count: assets.material_handles().count() as u32,
                mesh_count: assets.mesh_handles().count() as u32,
            }),
            AutomationQuery::GetSceneObjects {
                offset,
                limit,
                expected_scene_version,
            } => AutomationResponse::SceneObjects(WorldSceneAdapter::scene_objects_page(
                world,
                assets,
                offset,
                limit,
                expected_scene_version,
            )?),
            AutomationQuery::GetNodeDetails { node_id } => {
                AutomationResponse::NodeDetails(WorldSceneAdapter::node_details(world, assets, node_id)?)
            }
            AutomationQuery::GetMaterial { material_id } => {
                AutomationResponse::Material(WorldSceneAdapter::material(assets, &material_id)?)
            }
            AutomationQuery::GetPrefabStatus { prefab_id } => {
                AutomationResponse::PrefabStatus(Self::prefab_status(assets, prefab_id)?)
            }
        })
    }

    fn command(
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        imports: &mut AssetImports,
        command: AutomationCommand,
    ) -> Result<AutomationResponse, EditorError>
    {
        let invalid = |message| EditorError::new(EditorErrorCode::InvalidRequest, message);
        match command {
            AutomationCommand::UpdateMaterial {
                material_id,
                patch,
                expected_scene_version,
            } => {
                WorldSceneAdapter::check_version(world, assets, expected_scene_version)?;
                let material = WorldSceneAdapter::update_material(assets, &material_id, patch)?;
                Ok(AutomationResponse::CommandApplied {
                    scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                    material: Some(material),
                })
            }
            AutomationCommand::UpdateTransform {
                node_id,
                transform,
                expected_scene_version,
            } => {
                WorldSceneAdapter::check_version(world, assets, expected_scene_version)?;
                let handle = WorldSceneAdapter::decode_node_id(&node_id)?;
                if world.node(handle).is_none() {
                    return Err(EditorError::new(EditorErrorCode::StaleObject, "node ID is no longer valid"));
                }
                world
                    .set_world_transform(handle, Self::transform_matrix(transform)?)
                    .map_err(|error| invalid(format!("transform update failed: {error}")))?;
                Ok(AutomationResponse::CommandApplied {
                    scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                    material: None,
                })
            }
            AutomationCommand::InstantiatePrefab {
                prefab_id,
                parent,
                scene,
                subtree,
                placement,
                expected_scene_version,
            } => {
                WorldSceneAdapter::check_version(world, assets, expected_scene_version)?;
                let id = WorldSceneAdapter::decode_key::<PrefabAssetHandle>("prefab", &prefab_id)?;
                let record = assets
                    .prefab(id)
                    .ok_or_else(|| EditorError::new(EditorErrorCode::StaleObject, "unknown prefab"))?;
                let data = match &record.load {
                    LoadState::Ready(data) => data,
                    LoadState::Loading => return Err(invalid("prefab is loading".into())),
                    LoadState::Failed(error) => return Err(invalid(error.clone())),
                };
                let parent = parent.as_ref().map(WorldSceneAdapter::decode_node_id).transpose()?;
                let selection = match (scene, subtree) {
                    (None, None) => PrefabSelection::Default,
                    (Some(i), None) => PrefabSelection::Scene(i),
                    (None, Some(i)) => PrefabSelection::Subtree(NodeId(i)),
                    _ => return Err(invalid("choose a scene or a subtree".into())),
                };
                let placement = placement.map(Self::transform_matrix).transpose()?.unwrap_or(glam::Mat4::IDENTITY);
                let roots = world
                    .instantiate(data, selection, parent, placement, |binding| assets.validate_binding(binding))
                    .map_err(|e| invalid(e.to_string()))?;
                Ok(AutomationResponse::PrefabInstantiated {
                    roots: roots.into_iter().map(WorldSceneAdapter::encode_node_id).collect(),
                    scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                })
            }
            AutomationCommand::LoadPrefab {
                path,
                expected_scene_version,
            } => {
                WorldSceneAdapter::check_version(world, assets, expected_scene_version)?;
                let handle = imports.load_prefab(assets, PathBuf::from(path)).map_err(invalid)?;
                Ok(AutomationResponse::PrefabAccepted {
                    prefab_id: WorldSceneAdapter::encode_key("prefab", handle),
                    scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                })
            }
        }
    }

    fn prefab_status(assets: &AssetSystem, prefab_id: String) -> Result<PrefabStatusDto, EditorError>
    {
        let handle = WorldSceneAdapter::decode_key::<PrefabAssetHandle>("prefab", &prefab_id)?;
        let Some(record) = assets.prefab(handle) else {
            return Err(EditorError::new(EditorErrorCode::StaleObject, "unknown prefab"));
        };
        let (status, error) = match &record.load {
            LoadState::Loading => ("loading", None),
            LoadState::Ready(_) => ("ready", None),
            LoadState::Failed(error) => ("failed", Some(error.clone())),
        };
        let data = record.load.data();
        Ok(PrefabStatusDto {
            prefab_id,
            status: status.into(),
            error,
            default_scene: data.and_then(|p| p.default_scene),
            scenes: data
                .into_iter()
                .flat_map(|p| &p.scenes)
                .map(|scene| PrefabSceneDto {
                    name: scene.name.clone(),
                    roots: scene.roots.iter().map(|id| id.0).collect(),
                })
                .collect(),
            nodes: data
                .into_iter()
                .flat_map(|p| &p.nodes)
                .map(|node| PrefabNodeDto {
                    name: node.name.clone(),
                    children: node.children.iter().map(|id| id.0).collect(),
                    has_mesh: node.mesh.is_some(),
                })
                .collect(),
        })
    }

    fn transform_matrix(transform: NodeTransformDto) -> Result<glam::Mat4, EditorError>
    {
        if transform
            .location
            .iter()
            .chain(transform.rotation_degrees.iter())
            .chain(transform.scale.iter())
            .any(|value| !value.is_finite())
        {
            return Err(EditorError::new(EditorErrorCode::InvalidRequest, "transform values must be finite"));
        }
        let rotation = glam::Quat::from_euler(
            glam::EulerRot::XYZ,
            transform.rotation_degrees[0].to_radians(),
            transform.rotation_degrees[1].to_radians(),
            transform.rotation_degrees[2].to_radians(),
        );
        let trs = TransformTrs {
            translation: transform.location.into(),
            rotation,
            scale: transform.scale.into(),
        };
        Ok(trs.to_matrix())
    }

    pub(crate) fn shutdown(&mut self)
    {
        self.endpoint.shutdown();
    }
}
