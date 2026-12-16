use std::time::{Duration, Instant};

use truvis_editor_bridge::{
    EditorRendererEndpoint, EditorRequestEnvelope,
    protocol::{
        EditorCommand, EditorError, EditorErrorCode, EditorNotification, EditorQuery, EditorRequest, EditorResponse,
        SceneVersion, SelectionDto,
    },
};
use truvis_render_runtime::assets::AssetSystem;
use truvis_renderer::{SceneSelection, SelectionChange};
use truvis_world::{GameWorld, LightPatch, SceneEditError};

use super::scene_adapter::WorldSceneAdapter;

/// Editor 请求在单帧 update 中的处理预算。
///
/// 消息数与 wall-clock 时间使用双重上限，避免复杂 Query 在请求洪峰下无限拉长 Render 帧。
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorControllerConfig
{
    max_requests_per_frame: usize,
    max_time_per_frame: Duration,
}

impl Default for EditorControllerConfig
{
    fn default() -> Self
    {
        Self {
            max_requests_per_frame: 32,
            max_time_per_frame: Duration::from_micros(500),
        }
    }
}

/// `TruvisAppClient` 内的 Editor 协议适配器。
///
/// Controller 只在 RenderThread 的 Renderer update 阶段借用 `GameWorld`，把协议 DTO 转换成现有
/// GameWorld 查询或 mutation。它不保存 selection、scene/material cache，也不拥有 Desktop IPC 生命周期。
pub(crate) struct EditorController
{
    endpoint: EditorRendererEndpoint,
    config: EditorControllerConfig,
}

impl EditorController
{
    pub(crate) fn new(endpoint: EditorRendererEndpoint, config: EditorControllerConfig) -> Self
    {
        Self { endpoint, config }
    }

    /// 按单帧预算处理 Query / Command。
    pub(crate) fn process_requests(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        selection: Option<SceneSelection>,
    ) -> Option<SelectionChange>
    {
        let mut change = None;
        let started_at = Instant::now();
        for _ in 0..self.config.max_requests_per_frame {
            if started_at.elapsed() >= self.config.max_time_per_frame {
                break;
            }
            let envelope = match self.endpoint.try_receive_request() {
                Ok(envelope) => envelope,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
            };
            self.process_request(world, assets, selection, envelope, &mut change);
        }
        change
    }

    fn process_request(
        &self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        selection: Option<SceneSelection>,
        envelope: EditorRequestEnvelope,
        change: &mut Option<SelectionChange>,
    )
    {
        let EditorRequestEnvelope { request, reply } = envelope;
        let (response, changed_version) = match request {
            EditorRequest::Query(query) => (Self::handle_query(world, assets, selection, query), None),
            EditorRequest::Command(command) => {
                let before = WorldSceneAdapter::scene_version(world, assets);
                let response = Self::handle_command(world, assets, command, change);
                let after = WorldSceneAdapter::scene_version(world, assets);
                (response, (before != after).then_some(after))
            }
        };

        // WebView 可能已经关闭。已完成的修改仍然需要通知其他订阅者。
        let _ = reply.send(response.unwrap_or_else(EditorResponse::Error));
        if let Some(version) = changed_version {
            self.notify_scene_version_changed(version);
        }
    }

    fn edit_error(error: SceneEditError) -> EditorError
    {
        let code = if matches!(error, SceneEditError::StaleHandle { .. }) {
            EditorErrorCode::StaleObject
        } else {
            EditorErrorCode::InvalidRequest
        };
        EditorError::new(code, error.to_string())
    }

    fn handle_query(
        world: &GameWorld,
        assets: &AssetSystem,
        selection: Option<SceneSelection>,
        query: EditorQuery,
    ) -> Result<EditorResponse, EditorError>
    {
        Ok(match query {
            EditorQuery::GetSceneVersion => {
                EditorResponse::SceneVersion(SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)))
            }
            EditorQuery::GetLightDetails { light_id } => {
                EditorResponse::LightDetails(WorldSceneAdapter::light_dto(world, assets, light_id)?)
            }
            EditorQuery::GetEnvironment => {
                EditorResponse::Environment(WorldSceneAdapter::environment_dto(world, assets))
            }
            EditorQuery::GetSelection => EditorResponse::Selection(WorldSceneAdapter::selection_dto(world, selection)),
            EditorQuery::GetSceneObjects {
                offset,
                limit,
                expected_scene_version,
            } => EditorResponse::SceneObjects(WorldSceneAdapter::scene_objects_page(
                world,
                assets,
                offset,
                limit,
                expected_scene_version,
            )?),
            EditorQuery::GetNodeDetails { node_id } => {
                EditorResponse::NodeDetails(WorldSceneAdapter::node_details(world, assets, node_id)?)
            }
            EditorQuery::GetMaterial { material_id } => {
                EditorResponse::Material(WorldSceneAdapter::material(assets, &material_id)?)
            }
        })
    }

    fn handle_command(
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        command: EditorCommand,
        change: &mut Option<SelectionChange>,
    ) -> Result<EditorResponse, EditorError>
    {
        Ok(match command {
            EditorCommand::SelectNode { node_id } => {
                let id = WorldSceneAdapter::decode_node_id(&node_id)?;
                if world.node(id).is_none() {
                    return Err(EditorError::new(EditorErrorCode::StaleObject, "node no longer exists"));
                }
                *change = Some(SelectionChange::Node(id));
                EditorResponse::Selection(Some(SelectionDto::Node { node_id }))
            }
            EditorCommand::UpdateLight { light_id, patch } => {
                let target = WorldSceneAdapter::decode_light_id(&light_id)?;
                let patch = LightPatch {
                    position: patch.position.map(Into::into),
                    radiance: patch.radiance.map(Into::into),
                    direction: patch.direction.map(Into::into),
                    inner_angle: patch.inner_angle_degrees.map(f32::to_radians),
                    outer_angle: patch.outer_angle_degrees.map(f32::to_radians),
                    rotation_degrees: patch.rotation_degrees.map(Into::into),
                    width: patch.width,
                    height: patch.height,
                };
                world.update_light(target, patch).map_err(Self::edit_error)?;
                EditorResponse::LightApplied(WorldSceneAdapter::light_dto(world, assets, light_id)?)
            }
            EditorCommand::UpdateEnvironment { patch } => {
                world.update_sky_parameters(patch.enabled, patch.brightness).map_err(Self::edit_error)?;
                EditorResponse::EnvironmentApplied(WorldSceneAdapter::environment_dto(world, assets))
            }
            EditorCommand::UpdateMaterial { material_id, patch } => {
                let material = WorldSceneAdapter::update_material(assets, &material_id, patch)?;
                EditorResponse::CommandApplied {
                    scene_version: SceneVersion::from_u64(WorldSceneAdapter::scene_version(world, assets)),
                    material,
                }
            }
        })
    }

    /// 广播场景或共享资产版本变化。
    ///
    /// 本方法只复用现有失效通知，不携带本地文件路径或新的领域 DTO。notification
    /// outbox 是 best-effort；发送失败时 Web 仍会通过既有一秒 polling 收敛。
    pub(crate) fn notify_scene_version_changed(&self, scene_version: u64)
    {
        let _ = self
            .endpoint
            .try_send_notification(EditorNotification::SceneVersionChanged(SceneVersion::from_u64(scene_version)));
    }

    pub(crate) fn notify_selection_changed(&self, selection: Option<SelectionChange>)
    {
        let selection = selection.map(|change| match change {
            SelectionChange::Node(id) => SelectionDto::Node {
                node_id: WorldSceneAdapter::encode_node_id(id),
            },
            SelectionChange::Submesh { selection, material } => {
                WorldSceneAdapter::selection_dto_from_handles(selection.node, selection.submesh_index, material)
            }
            SelectionChange::Light(target) => WorldSceneAdapter::light_selection_dto(target),
        });
        let _ = self.endpoint.try_send_notification(EditorNotification::SelectionChanged(selection));
    }

    pub(crate) fn shutdown(&mut self)
    {
        self.endpoint.shutdown();
    }
}
