use truvis_render_loop::input_event::KeyCode;

use crate::camera::Camera;
use crate::input_state::InputState;
use crate::picking::{PickRay, PickResult};

/// 互斥的相机交互手势状态机（替代原 7 个并列 `Option` 字段）。
enum CameraGesture {
    Idle,
    PendingPivotOrbit(PivotRayCastRequest),
    PivotOrbit {
        pivot_ws: glam::Vec3,
        anchor_screen_pos: glam::Vec2,
        distance: f32,
    },
    PendingDragPan(DragPanRayCastRequest),
    DragPan {
        anchor_ws: glam::Vec3,
        distance: f32,
    },
    PendingWheelZoom(WheelZoomRayCastRequest),
    WheelZoom {
        anchor_ws: glam::Vec3,
        anchor_screen_pos: glam::Vec2,
        idle_time_s: f32,
    },
}

pub struct CameraController {
    camera: Camera,
    gesture: CameraGesture,
}

#[derive(Clone, Copy, Debug)]
pub struct PivotRayCastRequest {
    pub ray: PickRay,
    pub uv_norm: [f32; 2],
    anchor_screen_pos: glam::Vec2,
    viewport_size: glam::Vec2,
    pending_mouse_delta: [f64; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct DragPanRayCastRequest {
    pub ray: PickRay,
    pub uv_norm: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct WheelZoomRayCastRequest {
    pub ray: PickRay,
    pub uv_norm: [f32; 2],
    anchor_screen_pos: glam::Vec2,
    viewport_size: glam::Vec2,
    fallback_anchor_ws: glam::Vec3,
    pending_wheel_delta: f32,
}

impl Default for CameraController {
    fn default() -> Self {
        Self {
            camera: Camera::default(),
            gesture: CameraGesture::Idle,
        }
    }
}

impl CameraController {
    const ROTATE_SENSITIVITY_DIVISOR: f32 = 7.0;
    const MOVE_SPEED: f32 = 3.2;
    const SCREEN_RAY_T_MAX: f32 = 1000.0;
    const WHEEL_ZOOM_IDLE_RESET_S: f32 = 0.15;
    const WHEEL_ZOOM_DISTANCE_SCALE_PER_DELTA: f32 = 0.15;
    const WHEEL_ZOOM_EXP_LIMIT: f32 = 4.0;
    const WHEEL_ZOOM_FALLBACK_DISTANCE: f32 = 3.2;

    pub fn camera(&self) -> &Camera {
        &self.camera
    }

    pub fn camera_mut(&mut self) -> &mut Camera {
        &mut self.camera
    }

    pub fn cancel_interaction(&mut self) {
        self.gesture = CameraGesture::Idle;
    }

    pub fn take_pending_pivot_raycast(&mut self) -> Option<PivotRayCastRequest> {
        if let CameraGesture::PendingPivotOrbit(req) = self.gesture {
            self.gesture = CameraGesture::Idle;
            Some(req)
        } else {
            None
        }
    }

    pub fn take_pending_drag_pan_raycast(&mut self) -> Option<DragPanRayCastRequest> {
        if let CameraGesture::PendingDragPan(req) = self.gesture {
            self.gesture = CameraGesture::Idle;
            Some(req)
        } else {
            None
        }
    }

    pub fn take_pending_wheel_zoom_raycast(&mut self) -> Option<WheelZoomRayCastRequest> {
        if let CameraGesture::PendingWheelZoom(req) = self.gesture {
            self.gesture = CameraGesture::Idle;
            Some(req)
        } else {
            None
        }
    }

    pub fn finish_pivot_raycast(&mut self, request: PivotRayCastRequest, result: Result<PickResult, String>) {
        match result {
            Ok(PickResult::Hit(hit)) => {
                let distance = (hit.position_ws - request.ray.origin_ws).length();
                if hit.position_ws.is_finite() && distance.is_finite() && distance > self.camera.near.max(0.00001) {
                    self.gesture = CameraGesture::PivotOrbit {
                        pivot_ws: hit.position_ws,
                        anchor_screen_pos: request.anchor_screen_pos,
                        distance,
                    };
                    if request.pending_mouse_delta[0] != 0.0 || request.pending_mouse_delta[1] != 0.0 {
                        self.rotate_camera(request.pending_mouse_delta);
                        if let Some(dir) =
                            self.camera.screen_ray_direction(request.anchor_screen_pos, request.viewport_size)
                        {
                            self.camera.position = hit.position_ws - dir * distance;
                        }
                    }
                } else {
                    self.gesture = CameraGesture::Idle;
                }
            }
            Ok(PickResult::Miss) => self.gesture = CameraGesture::Idle,
            Err(err) => {
                log::warn!("pivot orbit pick failed: {err}");
                self.gesture = CameraGesture::Idle;
            }
        }
    }

    pub fn finish_drag_pan_raycast(&mut self, request: DragPanRayCastRequest, result: Result<PickResult, String>) {
        match result {
            Ok(PickResult::Hit(hit)) => {
                let distance = (hit.position_ws - request.ray.origin_ws).length();
                if hit.position_ws.is_finite() && distance.is_finite() && distance > self.min_camera_distance() {
                    self.gesture = CameraGesture::DragPan {
                        anchor_ws: hit.position_ws,
                        distance,
                    };
                } else {
                    self.gesture = CameraGesture::Idle;
                }
            }
            Ok(PickResult::Miss) => self.gesture = CameraGesture::Idle,
            Err(err) => {
                log::warn!("drag pan pick failed: {err}");
                self.gesture = CameraGesture::Idle;
            }
        }
    }

    pub fn finish_wheel_zoom_raycast(&mut self, request: WheelZoomRayCastRequest, result: Result<PickResult, String>) {
        let anchor_ws = match result {
            Ok(PickResult::Hit(hit)) if hit.position_ws.is_finite() => hit.position_ws,
            Ok(PickResult::Hit(_)) | Ok(PickResult::Miss) => request.fallback_anchor_ws,
            Err(err) => {
                log::warn!("wheel zoom pick failed: {err}");
                request.fallback_anchor_ws
            }
        };

        let distance = (anchor_ws - request.ray.origin_ws).length();
        if !anchor_ws.is_finite() || !distance.is_finite() || distance <= self.min_camera_distance() {
            self.gesture = CameraGesture::Idle;
            return;
        }

        self.gesture = CameraGesture::WheelZoom {
            anchor_ws,
            anchor_screen_pos: request.anchor_screen_pos,
            idle_time_s: 0.0,
        };
        self.apply_wheel_zoom_delta(request.pending_wheel_delta, request.viewport_size);
    }

    pub fn make_screen_raycast(&self, mouse_position: [f64; 2], viewport_size: glam::Vec2) -> Option<PickRay> {
        let screen_pos = glam::vec2(mouse_position[0] as f32, mouse_position[1] as f32);
        let direction_ws = self.camera.screen_ray_direction(screen_pos, viewport_size)?;
        Some(PickRay {
            origin_ws: self.camera.position,
            direction_ws,
            t_min: 0.0,
            t_max: Self::SCREEN_RAY_T_MAX,
        })
    }

    pub fn normalized_uv(mouse_position: [f64; 2], viewport_size: glam::Vec2) -> Option<[f32; 2]> {
        if !viewport_size.is_finite() || viewport_size.min_element() <= 0.0 {
            return None;
        }
        let uv = [
            (mouse_position[0] as f32 / viewport_size.x).clamp(0.0, 1.0),
            (mouse_position[1] as f32 / viewport_size.y).clamp(0.0, 1.0),
        ];
        (uv[0].is_finite() && uv[1].is_finite()).then_some(uv)
    }

    pub fn update(&mut self, input_state: &InputState, viewport_size: glam::Vec2, delta_time: std::time::Duration) {
        self.update_impl(input_state, viewport_size, delta_time, false);
    }

    pub fn update_with_wheel_zoom(
        &mut self,
        input_state: &InputState,
        viewport_size: glam::Vec2,
        delta_time: std::time::Duration,
    ) {
        self.update_impl(input_state, viewport_size, delta_time, true);
    }

    fn update_impl(
        &mut self,
        input_state: &InputState,
        viewport_size: glam::Vec2,
        delta_time: std::time::Duration,
        raycast_camera_controls_enabled: bool,
    ) {
        let aspect_ratio = viewport_size.x / viewport_size.y;
        let mouse_position = input_state.mouse_position();
        let mouse_delta = input_state.get_mouse_delta();
        if !viewport_size.is_finite()
            || viewport_size.min_element() <= 0.0
            || !aspect_ratio.is_finite()
            || aspect_ratio <= 0.0
            || !mouse_position.into_iter().chain(mouse_delta).all(|value| (value as f32).is_finite())
        {
            self.cancel_interaction();
            return;
        }
        let delta_time_s = delta_time.as_secs_f32();
        self.camera.set_aspect_ratio(aspect_ratio);

        if raycast_camera_controls_enabled && input_state.is_middle_button_pressed() {
            self.update_middle_button_control(input_state, viewport_size);
            return;
        }
        if matches!(
            self.gesture,
            CameraGesture::PendingPivotOrbit(_)
                | CameraGesture::PivotOrbit { .. }
                | CameraGesture::PendingDragPan(_)
                | CameraGesture::DragPan { .. }
        ) {
            self.gesture = CameraGesture::Idle;
        }

        let manual_camera_changed = self.update_manual_camera(input_state, delta_time_s);
        if raycast_camera_controls_enabled {
            if manual_camera_changed {
                self.gesture = CameraGesture::Idle;
            }
            self.update_wheel_zoom(input_state, viewport_size, delta_time_s);
        } else {
            self.gesture = CameraGesture::Idle;
        }
    }

    fn update_manual_camera(&mut self, input_state: &InputState, delta_time_s: f32) -> bool {
        let mut changed = false;

        if input_state.is_right_button_pressed() {
            let mouse_delta = input_state.get_mouse_delta();
            if mouse_delta[0] != 0.0 || mouse_delta[1] != 0.0 {
                self.rotate_camera(mouse_delta);
                changed = true;
            }
        }

        if input_state.is_key_pressed(KeyCode::KeyW) {
            self.camera.move_forward(delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }
        if input_state.is_key_pressed(KeyCode::KeyS) {
            self.camera.move_forward(-delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }
        if input_state.is_key_pressed(KeyCode::KeyA) {
            self.camera.move_right(-delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }
        if input_state.is_key_pressed(KeyCode::KeyD) {
            self.camera.move_right(delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }
        if input_state.is_key_pressed(KeyCode::KeyE) {
            self.camera.move_up(delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }
        if input_state.is_key_pressed(KeyCode::KeyQ) {
            self.camera.move_up(-delta_time_s * Self::MOVE_SPEED);
            changed = true;
        }

        changed
    }

    fn update_middle_button_control(&mut self, input_state: &InputState, viewport_size: glam::Vec2) {
        let wants_pan = input_state.is_shift_pressed();
        if wants_pan {
            match &self.gesture {
                CameraGesture::PendingDragPan(_) | CameraGesture::DragPan { .. } => {}
                _ => {
                    self.gesture = self
                        .make_drag_pan_raycast(input_state.mouse_position(), viewport_size)
                        .map_or(CameraGesture::Idle, CameraGesture::PendingDragPan);
                }
            }
            if let CameraGesture::DragPan { anchor_ws, distance } = self.gesture {
                let mouse_position = input_state.mouse_position();
                let screen_pos = glam::vec2(mouse_position[0] as f32, mouse_position[1] as f32);
                if let Some(direction_ws) = self.camera.screen_ray_direction(screen_pos, viewport_size) {
                    self.camera.position = anchor_ws - direction_ws * distance;
                } else {
                    self.gesture = CameraGesture::Idle;
                }
            }
        } else {
            match &self.gesture {
                CameraGesture::PendingPivotOrbit(_) | CameraGesture::PivotOrbit { .. } => {}
                _ => {
                    self.gesture = self
                        .make_pivot_raycast(input_state.mouse_position(), viewport_size)
                        .map_or(CameraGesture::Idle, CameraGesture::PendingPivotOrbit);
                }
            }
            match &mut self.gesture {
                CameraGesture::PivotOrbit {
                    pivot_ws,
                    anchor_screen_pos,
                    distance,
                } => {
                    let pivot_ws = *pivot_ws;
                    let anchor_screen_pos = *anchor_screen_pos;
                    let distance = *distance;
                    self.rotate_camera(input_state.get_mouse_delta());
                    if let Some(direction_ws) = self.camera.screen_ray_direction(anchor_screen_pos, viewport_size) {
                        self.camera.position = pivot_ws - direction_ws * distance;
                    } else {
                        self.gesture = CameraGesture::Idle;
                    }
                }
                CameraGesture::PendingPivotOrbit(req) => {
                    let delta = input_state.get_mouse_delta();
                    req.pending_mouse_delta[0] += delta[0];
                    req.pending_mouse_delta[1] += delta[1];
                }
                _ => {}
            }
        }
    }

    fn update_wheel_zoom(&mut self, input_state: &InputState, viewport_size: glam::Vec2, delta_time_s: f32) {
        let wheel_delta = input_state.mouse_wheel_delta() as f32;
        if !wheel_delta.is_finite() {
            self.gesture = CameraGesture::Idle;
            return;
        }

        if wheel_delta.abs() <= f32::EPSILON {
            if let CameraGesture::WheelZoom { idle_time_s, .. } = &mut self.gesture {
                *idle_time_s += delta_time_s.max(0.0);
                if *idle_time_s >= Self::WHEEL_ZOOM_IDLE_RESET_S {
                    self.gesture = CameraGesture::Idle;
                }
            }
            return;
        }

        if let CameraGesture::PendingWheelZoom(req) = &mut self.gesture {
            req.pending_wheel_delta += wheel_delta;
            return;
        }

        if matches!(self.gesture, CameraGesture::WheelZoom { .. })
            && self.apply_wheel_zoom_delta(wheel_delta, viewport_size)
        {
            return;
        }

        self.gesture = self
            .make_wheel_zoom_raycast(input_state.mouse_position(), viewport_size, wheel_delta)
            .map_or(CameraGesture::Idle, CameraGesture::PendingWheelZoom);
    }

    fn apply_wheel_zoom_delta(&mut self, wheel_delta: f32, viewport_size: glam::Vec2) -> bool {
        if wheel_delta.abs() <= f32::EPSILON {
            return true;
        }

        let CameraGesture::WheelZoom {
            anchor_ws,
            anchor_screen_pos,
            ..
        } = self.gesture
        else {
            return false;
        };
        let current_distance = (anchor_ws - self.camera.position).length();
        if !current_distance.is_finite() || current_distance <= self.min_camera_distance() {
            self.gesture = CameraGesture::Idle;
            return false;
        }

        let Some(direction_ws) = self.camera.screen_ray_direction(anchor_screen_pos, viewport_size) else {
            self.gesture = CameraGesture::Idle;
            return false;
        };

        let zoom_exp = (-wheel_delta * Self::WHEEL_ZOOM_DISTANCE_SCALE_PER_DELTA)
            .clamp(-Self::WHEEL_ZOOM_EXP_LIMIT, Self::WHEEL_ZOOM_EXP_LIMIT);
        let new_distance =
            (current_distance * zoom_exp.exp()).clamp(self.min_camera_distance(), Self::SCREEN_RAY_T_MAX);
        self.camera.position = anchor_ws - direction_ws * new_distance;

        if let CameraGesture::WheelZoom { idle_time_s, .. } = &mut self.gesture {
            *idle_time_s = 0.0;
        }
        true
    }

    fn make_pivot_raycast(&self, mouse_position: [f64; 2], viewport_size: glam::Vec2) -> Option<PivotRayCastRequest> {
        let anchor_screen_pos = glam::vec2(mouse_position[0] as f32, mouse_position[1] as f32);
        let ray = self.make_screen_raycast(mouse_position, viewport_size)?;
        let uv_norm = Self::normalized_uv(mouse_position, viewport_size)?;
        Some(PivotRayCastRequest {
            ray,
            uv_norm,
            anchor_screen_pos,
            viewport_size,
            pending_mouse_delta: [0.0, 0.0],
        })
    }

    fn make_drag_pan_raycast(
        &self,
        mouse_position: [f64; 2],
        viewport_size: glam::Vec2,
    ) -> Option<DragPanRayCastRequest> {
        let ray = self.make_screen_raycast(mouse_position, viewport_size)?;
        let uv_norm = Self::normalized_uv(mouse_position, viewport_size)?;
        Some(DragPanRayCastRequest { ray, uv_norm })
    }

    fn make_wheel_zoom_raycast(
        &self,
        mouse_position: [f64; 2],
        viewport_size: glam::Vec2,
        pending_wheel_delta: f32,
    ) -> Option<WheelZoomRayCastRequest> {
        let anchor_screen_pos = glam::vec2(mouse_position[0] as f32, mouse_position[1] as f32);
        let direction_ws = self.camera.screen_ray_direction(anchor_screen_pos, viewport_size)?;
        let uv_norm = Self::normalized_uv(mouse_position, viewport_size)?;
        let ray = PickRay {
            origin_ws: self.camera.position,
            direction_ws,
            t_min: 0.0,
            t_max: Self::SCREEN_RAY_T_MAX,
        };
        let fallback_anchor_ws = self.camera.position + direction_ws * Self::WHEEL_ZOOM_FALLBACK_DISTANCE;
        Some(WheelZoomRayCastRequest {
            ray,
            uv_norm,
            anchor_screen_pos,
            viewport_size,
            fallback_anchor_ws,
            pending_wheel_delta,
        })
    }

    fn min_camera_distance(&self) -> f32 {
        self.camera.near.max(0.00001) * 2.0
    }

    fn rotate_camera(&mut self, mouse_delta: [f64; 2]) {
        self.camera.rotate_yaw(-mouse_delta[0] as f32 / Self::ROTATE_SENSITIVITY_DIVISOR);
        self.camera.rotate_pitch(-mouse_delta[1] as f32 / Self::ROTATE_SENSITIVITY_DIVISOR);
    }
}
