//! 视口交互状态机：相机控制、Transform Gizmo、灯光图标、权威选中状态与异步拾取请求追踪。

use std::collections::HashMap;
use std::time::Duration;

use renderer_common::effects::selection_outline::OutlineTarget;
use renderer_kit::camera_controller::{
    CameraController, DragPanRayCastRequest, PivotRayCastRequest, WheelZoomRayCastRequest,
};
use renderer_kit::input_state::InputManager;
use renderer_kit::picking::{CompletedPick, PickQuery, PickQueryId, PickRay, PickResult, WorldSubmeshSelection};
use truvis_render_foundation::render_view::RenderView;
use truvis_render_loop::input_event::InputEvent;
use truvis_world::{GameWorld, LightTarget, NodeHandle, SceneEditError};

use crate::overlay::light::LightOverlay;
use crate::transform_gizmo::TransformGizmo;
use crate::view_accum::ViewAccumState;
use crate::{SceneSelection, SelectionChange};

/// 拖动期间锁定 CPU 对象；gizmo 自身不认识 scene handle。
#[derive(Clone, Copy)]
enum GizmoTarget {
    Node(NodeHandle),
    Light(LightTarget),
}

impl GizmoTarget {
    fn from_selection(selection: SceneSelection) -> Self {
        match selection {
            SceneSelection::Submesh(value) => Self::Node(value.node),
            SceneSelection::Node(node) => Self::Node(node),
            SceneSelection::Light(value) => Self::Light(value),
        }
    }

    fn transform(self, world: &GameWorld) -> Option<glam::Mat4> {
        match self {
            Self::Node(handle) => world.node(handle).map(|node| node.world_transform),
            Self::Light(target) => world.light_position(target).map(glam::Mat4::from_translation),
        }
    }

    fn apply(self, world: &mut GameWorld, transform: glam::Mat4) -> Result<(), SceneEditError> {
        match self {
            Self::Node(handle) => world.set_world_transform(handle, transform),
            Self::Light(target) => world.update_light_position(target, transform.w_axis.truncate()),
        }
    }
}

enum PendingPickKind {
    Pivot(PivotRayCastRequest),
    DragPan(DragPanRayCastRequest),
    WheelZoom(WheelZoomRayCastRequest),
    ClickSelect { screen_pos: glam::Vec2 },
}

/// 异步拾取查询关联表与 Picking 调试面板诊断状态。
#[derive(Default)]
pub(crate) struct PickTracker {
    next_query_id: u64,
    in_flight: HashMap<PickQueryId, PendingPickKind>,
    pending_click: Option<(PickRay, [f32; 2], glam::Vec2)>,
    total_time_s: f32,
    last_screen_pos: Option<glam::Vec2>,
    last_result: Option<PickResult>,
    last_error: Option<String>,
    last_cast_time_s: Option<f32>,
}

impl PickTracker {
    fn alloc_id(&mut self) -> PickQueryId {
        let id = PickQueryId(self.next_query_id);
        self.next_query_id = self.next_query_id.wrapping_add(1);
        id
    }

    pub(crate) fn update_time(&mut self, delta_time_s: f32) {
        self.total_time_s += delta_time_s.max(0.0);
    }

    pub(crate) fn clear_pending(&mut self) {
        self.pending_click = None;
        self.in_flight.clear();
    }

    fn request_click(&mut self, screen_pos: glam::Vec2, ray: Option<PickRay>, uv_norm: Option<[f32; 2]>) {
        self.last_screen_pos = Some(screen_pos);
        match (ray, uv_norm) {
            (Some(ray), Some(uv_norm)) => {
                self.pending_click = Some((ray, uv_norm, screen_pos));
                self.last_error = None;
            }
            _ => {
                self.pending_click = None;
                self.last_result = None;
                self.last_error = Some("click position is outside the viewport".to_owned());
                self.last_cast_time_s = None;
            }
        }
    }

    pub(crate) fn has_pending_click(&self) -> bool {
        self.pending_click.is_some()
            || self.in_flight.values().any(|kind| matches!(kind, PendingPickKind::ClickSelect { .. }))
    }

    pub(crate) fn last_screen_pos(&self) -> Option<glam::Vec2> {
        self.last_screen_pos
    }

    pub(crate) fn last_cast_time_s(&self) -> Option<f32> {
        self.last_cast_time_s
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub(crate) fn last_result(&self) -> Option<&PickResult> {
        self.last_result.as_ref()
    }
}

/// 跨渲染模式共享的视口交互状态。
pub(crate) struct ViewportInteraction {
    pub(crate) camera_controller: CameraController,
    pub(crate) input: InputManager,
    pub(crate) transform_gizmo: TransformGizmo,
    pub(crate) light_overlay: LightOverlay,
    pub(crate) pick_tracker: PickTracker,
    pub(crate) view_accum: ViewAccumState,
    frame_view: RenderView,
    output_extent: ash::vk::Extent2D,
    selection: Option<SceneSelection>,
    active_gizmo_target: Option<GizmoTarget>,
    focused: bool,
}

impl Default for ViewportInteraction {
    fn default() -> Self {
        let camera_controller = CameraController::default();
        let frame_view = camera_controller.camera().render_view();
        Self {
            camera_controller,
            input: InputManager::default(),
            transform_gizmo: TransformGizmo::default(),
            light_overlay: LightOverlay::default(),
            pick_tracker: PickTracker::default(),
            view_accum: ViewAccumState::default(),
            frame_view,
            output_extent: ash::vk::Extent2D::default(),
            selection: None,
            active_gizmo_target: None,
            focused: true,
        }
    }
}

impl ViewportInteraction {
    #[inline]
    pub(crate) fn frame_view(&self) -> RenderView {
        self.frame_view
    }

    #[inline]
    pub(crate) fn selection(&self) -> Option<SceneSelection> {
        self.selection
    }

    #[inline]
    pub(crate) fn outline_target(&self) -> Option<OutlineTarget> {
        match self.selection? {
            SceneSelection::Submesh(sel) => Some(OutlineTarget::Submesh(sel)),
            SceneSelection::Node(node) => Some(OutlineTarget::Node(node)),
            SceneSelection::Light(_) => None,
        }
    }

    pub(crate) fn set_output_extent(&mut self, extent: ash::vk::Extent2D) {
        if extent != self.output_extent {
            self.output_extent = extent;
            self.cancel();
            self.light_overlay.clear();
        }
    }

    pub(crate) fn on_mode_switched(&mut self) {
        self.pick_tracker.clear_pending();
        self.camera_controller.cancel_interaction();
        self.view_accum.reset();
    }

    pub(crate) fn cancel(&mut self) {
        self.active_gizmo_target = None;
        self.transform_gizmo.cancel_drag();
        self.input.reset();
        self.camera_controller.cancel_interaction();
        self.pick_tracker.clear_pending();
    }

    pub(crate) fn process_input(&mut self, events: &[InputEvent], mut imgui_capture: impl FnMut(&InputEvent) -> bool) {
        self.input.begin_frame();
        for event in events {
            if let InputEvent::Focused(focused) = event {
                self.focused = *focused;
                if !focused {
                    self.cancel();
                }
            }
            if matches!(event, InputEvent::Resized { .. }) {
                self.cancel();
            }
            let captured = imgui_capture(event);
            if !captured || self.active_gizmo_target.is_some() {
                self.input.process_event(event);
            }
        }
    }

    /// 将已完成 GPU 帧的异步拾取结果应用到相机控制器与权威选中状态。
    /// 若选中状态变化，返回 `Some(change)` 以便宿主通知 `RendererClient`。
    pub(crate) fn apply_completed_picks(
        &mut self,
        completed: Vec<CompletedPick>,
    ) -> Vec<Option<SelectionChange>> {
        let mut selection_events = Vec::new();
        for pick in completed {
            let Some(kind) = self.pick_tracker.in_flight.remove(&pick.id) else {
                continue;
            };
            match kind {
                PendingPickKind::Pivot(req) => {
                    self.camera_controller.finish_pivot_raycast(req, Ok(pick.result));
                }
                PendingPickKind::DragPan(req) => {
                    self.camera_controller.finish_drag_pan_raycast(req, Ok(pick.result));
                }
                PendingPickKind::WheelZoom(req) => {
                    self.camera_controller.finish_wheel_zoom_raycast(req, Ok(pick.result));
                }
                PendingPickKind::ClickSelect { screen_pos } => {
                    let change = match &pick.result {
                        PickResult::Hit(hit) => Some(SelectionChange::Submesh {
                            selection: WorldSubmeshSelection {
                                node: hit.node,
                                mesh: hit.mesh,
                                submesh_index: hit.submesh_index,
                            },
                            material: hit.material,
                        }),
                        PickResult::Miss => None,
                    };
                    self.pick_tracker.last_result = Some(pick.result);
                    self.pick_tracker.last_error = None;
                    self.pick_tracker.last_screen_pos = Some(screen_pos);
                    self.pick_tracker.last_cast_time_s = Some(self.pick_tracker.total_time_s);
                    if self.apply_selection(change) {
                        selection_events.push(change);
                    }
                }
            }
        }
        selection_events
    }

    /// 返回 true 表示权威 selection 实际发生变化。
    pub(crate) fn apply_selection(&mut self, change: Option<SelectionChange>) -> bool {
        let selection = change.map(|change| match change {
            SelectionChange::Submesh { selection, .. } => SceneSelection::Submesh(selection),
            SelectionChange::Light(target) => SceneSelection::Light(target),
            SelectionChange::Node(node) => SceneSelection::Node(node),
        });
        self.pick_tracker.pending_click = None;
        if self.selection == selection {
            return false;
        }
        self.selection = selection;
        self.active_gizmo_target = None;
        self.transform_gizmo.cancel_drag();
        true
    }

    pub(crate) fn clear_stale_selection(&mut self, world: &GameWorld) -> bool {
        if self.selection.is_some_and(|s| !s.is_valid(world)) {
            self.cancel();
            return self.apply_selection(None);
        }
        false
    }

    /// 更新相机、Gizmo、灯光图标与点击拾取请求；返回本帧直接触发的 selection 变更。
    pub(crate) fn update(
        &mut self,
        world: &mut GameWorld,
        viewport_extent: ash::vk::Extent2D,
        delta: Duration,
        imgui_captures_mouse: bool,
    ) -> Vec<Option<SelectionChange>> {
        let mut selection_events = Vec::new();
        self.pick_tracker.update_time(delta.as_secs_f32());
        let viewport_size = glam::vec2(viewport_extent.width as f32, viewport_extent.height as f32);
        if viewport_size.min_element() <= 0.0 {
            self.cancel();
            self.light_overlay.clear();
            return selection_events;
        }

        self.camera_controller.camera_mut().set_aspect_ratio(viewport_size.x / viewport_size.y);
        let navigating = self.input.state().is_navigating();
        if self.active_gizmo_target.is_none() && self.focused {
            self.camera_controller.update_with_wheel_zoom(self.input.state(), viewport_size, delta);
        }

        let target = self.active_gizmo_target.or_else(|| self.selection.map(GizmoTarget::from_selection));
        let transform = target.and_then(|t| t.transform(world));
        let pointer_available = self.focused && !navigating && !imgui_captures_mouse;
        let gizmo_update = if self.active_gizmo_target.is_some() || pointer_available {
            self.transform_gizmo.update(transform, self.camera_controller.camera(), self.input.state(), viewport_size)
        } else {
            Default::default()
        };
        if gizmo_update.drag_started {
            self.active_gizmo_target = target;
        }
        if let (Some(target), Some(transform)) = (self.active_gizmo_target, gizmo_update.transform) {
            if let Err(error) = target.apply(world, transform) {
                log::warn!("transform gizmo update failed: {error}");
                self.cancel();
            }
        }
        if gizmo_update.drag_finished {
            self.active_gizmo_target = None;
        }

        let camera = self.camera_controller.camera();
        self.light_overlay.project(world, camera, viewport_size);
        let mouse = self.input.state().mouse_position();
        let screen_pos = glam::vec2(mouse[0] as f32, mouse[1] as f32);
        if pointer_available && !gizmo_update.consumed && self.input.state().is_left_button_just_pressed() {
            let press_pos = self.input.state().left_button_press_position;
            let press_screen = glam::vec2(press_pos[0] as f32, press_pos[1] as f32);
            if let Some(light_target) = self.light_overlay.hit_test(press_screen) {
                let change = Some(SelectionChange::Light(light_target));
                if self.apply_selection(change) {
                    selection_events.push(change);
                }
            } else {
                let ray = self.camera_controller.make_screen_raycast(press_pos, viewport_size);
                let uv_norm = CameraController::normalized_uv(press_pos, viewport_size);
                if ray.is_none() && self.apply_selection(None) {
                    selection_events.push(None);
                }
                self.pick_tracker.request_click(press_screen, ray, uv_norm);
            }
        }

        let camera = self.camera_controller.camera();
        let target = self.active_gizmo_target.or_else(|| self.selection.map(GizmoTarget::from_selection));
        self.transform_gizmo.refresh_frame(target.and_then(|t| t.transform(world)), camera, viewport_size);
        let gizmo_hover = self.transform_gizmo.update_hover(pointer_available.then_some(screen_pos));
        self.light_overlay.refresh_snapshot(
            world,
            camera,
            self.selection.and_then(SceneSelection::light),
            (pointer_available && !gizmo_hover).then_some(screen_pos),
        );
        self.frame_view = camera.render_view();
        self.view_accum.update(self.frame_view.accum_signature());
        selection_events
    }

    /// 收集本帧产生的全部待发送 GPU 拾取查询并登记关联表。
    pub(crate) fn drain_pending_queries(&mut self) -> Vec<PickQuery> {
        let mut queries = Vec::new();
        if let Some(req) = self.camera_controller.take_pending_pivot_raycast() {
            let id = self.pick_tracker.alloc_id();
            queries.push(PickQuery {
                id,
                uv_norm: req.uv_norm,
                ray: req.ray,
            });
            self.pick_tracker.in_flight.insert(id, PendingPickKind::Pivot(req));
        }
        if let Some(req) = self.camera_controller.take_pending_drag_pan_raycast() {
            let id = self.pick_tracker.alloc_id();
            queries.push(PickQuery {
                id,
                uv_norm: req.uv_norm,
                ray: req.ray,
            });
            self.pick_tracker.in_flight.insert(id, PendingPickKind::DragPan(req));
        }
        if let Some(req) = self.camera_controller.take_pending_wheel_zoom_raycast() {
            let id = self.pick_tracker.alloc_id();
            queries.push(PickQuery {
                id,
                uv_norm: req.uv_norm,
                ray: req.ray,
            });
            self.pick_tracker.in_flight.insert(id, PendingPickKind::WheelZoom(req));
        }
        if let Some((ray, uv_norm, screen_pos)) = self.pick_tracker.pending_click.take() {
            let id = self.pick_tracker.alloc_id();
            queries.push(PickQuery { id, uv_norm, ray });
            self.pick_tracker.in_flight.insert(id, PendingPickKind::ClickSelect { screen_pos });
        }
        queries
    }
}
