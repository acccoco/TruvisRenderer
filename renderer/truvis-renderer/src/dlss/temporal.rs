use ash::vk;
use truvis_render_runtime::RenderView;
use truvis_render_runtime::state::frame_state::FrameRenderState;

/// DLSS SR 每帧 evaluate 需要的 common constants（row-major 矩阵语义）。
#[derive(Clone, Copy, Debug)]
pub(super) struct DlssSrFrameConstants {
    pub camera_view_to_clip: [f32; 16],
    pub clip_to_camera_view: [f32; 16],
    pub world_to_camera_view: [f32; 16],
    pub camera_view_to_world: [f32; 16],
    pub clip_to_prev_clip: [f32; 16],
    pub prev_clip_to_clip: [f32; 16],
    pub sampling_jitter_offset: [f32; 2],
    pub jitter_offset: [f32; 2],
    pub mvec_scale: [f32; 2],
    pub camera_pos: [f32; 3],
    pub camera_up: [f32; 3],
    pub camera_right: [f32; 3],
    pub camera_fwd: [f32; 3],
    pub camera_near: f32,
    pub camera_far: f32,
    pub camera_fov: f32,
    pub camera_aspect_ratio: f32,
    pub motion_vectors_invalid_value: f32,
    pub depth_inverted: bool,
    pub camera_motion_included: bool,
    pub motion_vectors_3d: bool,
    pub reset: bool,
}

impl DlssSrFrameConstants {
    fn new(motion_vectors_invalid_value: f32) -> Self {
        Self {
            camera_view_to_clip: Self::row_major(glam::Mat4::IDENTITY),
            clip_to_camera_view: Self::row_major(glam::Mat4::IDENTITY),
            world_to_camera_view: Self::row_major(glam::Mat4::IDENTITY),
            camera_view_to_world: Self::row_major(glam::Mat4::IDENTITY),
            clip_to_prev_clip: Self::row_major(glam::Mat4::IDENTITY),
            prev_clip_to_clip: Self::row_major(glam::Mat4::IDENTITY),
            sampling_jitter_offset: [0.0, 0.0],
            jitter_offset: [0.0, 0.0],
            mvec_scale: [1.0, 1.0],
            camera_pos: [0.0, 0.0, 0.0],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_fwd: [0.0, 0.0, -1.0],
            camera_near: 0.01,
            camera_far: 1000.0,
            camera_fov: 60.0_f32.to_radians(),
            camera_aspect_ratio: 1.0,
            motion_vectors_invalid_value,
            depth_inverted: false,
            camera_motion_included: false,
            motion_vectors_3d: false,
            reset: true,
        }
    }

    fn row_major(matrix: glam::Mat4) -> [f32; 16] {
        let cols = matrix.to_cols_array_2d();
        [
            cols[0][0], cols[1][0], cols[2][0], cols[3][0], cols[0][1], cols[1][1], cols[2][1], cols[3][1], cols[0][2],
            cols[1][2], cols[2][2], cols[3][2], cols[0][3], cols[1][3], cols[2][3], cols[3][3],
        ]
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct DlssJitterSequence {
    index: u32,
}

impl DlssJitterSequence {
    fn reset(&mut self) {
        self.index = 0;
    }

    fn next_offset(&mut self, dlss_active: bool) -> [f32; 2] {
        if !dlss_active {
            return [0.0, 0.0];
        }
        self.index = self.index.wrapping_add(1).max(1);
        [Self::halton(self.index, 2) - 0.5, Self::halton(self.index, 3) - 0.5]
    }

    fn halton(mut index: u32, base: u32) -> f32 {
        debug_assert!(base > 1);
        let mut fraction = 1.0;
        let mut result = 0.0;
        while index > 0 {
            fraction /= base as f32;
            result += fraction * (index % base) as f32;
            index /= base;
        }
        result
    }
}

#[derive(Clone, Copy)]
struct DlssCommonConstantsBuilder<'a> {
    render_view: &'a RenderView,
    previous_view: RenderView,
    frame_state: &'a FrameRenderState,
    jitter_offset: [f32; 2],
    motion_vectors_invalid_value: f32,
    reset: bool,
}

impl<'a> DlssCommonConstantsBuilder<'a> {
    fn build(self) -> DlssSrFrameConstants {
        let current_clip_from_world = self.render_view.projection * self.render_view.view;
        let previous_clip_from_world = self.previous_view.projection * self.previous_view.view;
        let clip_to_prev_clip = previous_clip_from_world * self.render_view.inv_view * self.render_view.inv_projection;
        let prev_clip_to_clip =
            current_clip_from_world * self.previous_view.inv_view * self.previous_view.inv_projection;

        DlssSrFrameConstants {
            camera_view_to_clip: DlssSrFrameConstants::row_major(self.render_view.projection),
            clip_to_camera_view: DlssSrFrameConstants::row_major(self.render_view.inv_projection),
            world_to_camera_view: DlssSrFrameConstants::row_major(self.render_view.view),
            camera_view_to_world: DlssSrFrameConstants::row_major(self.render_view.inv_view),
            clip_to_prev_clip: DlssSrFrameConstants::row_major(clip_to_prev_clip),
            prev_clip_to_clip: DlssSrFrameConstants::row_major(prev_clip_to_clip),
            sampling_jitter_offset: self.jitter_offset,
            jitter_offset: [-self.jitter_offset[0], -self.jitter_offset[1]],
            mvec_scale: [
                Self::reciprocal_extent(self.frame_state.render_extent.width),
                Self::reciprocal_extent(self.frame_state.render_extent.height),
            ],
            camera_pos: self.render_view.position_ws.to_array(),
            camera_up: Self::normalize_or(self.render_view.inv_view.y_axis.truncate(), glam::Vec3::Y).to_array(),
            camera_right: Self::normalize_or(self.render_view.inv_view.x_axis.truncate(), glam::Vec3::X).to_array(),
            camera_fwd: Self::normalize_or(self.render_view.forward_ws, -glam::Vec3::Z).to_array(),
            camera_near: Self::estimate_camera_near(self.render_view.projection),
            camera_far: 1000.0,
            camera_fov: Self::estimate_vertical_fov(self.render_view.projection),
            camera_aspect_ratio: Self::extent_aspect(self.frame_state.output_extent),
            motion_vectors_invalid_value: self.motion_vectors_invalid_value,
            depth_inverted: false,
            camera_motion_included: true,
            motion_vectors_3d: false,
            reset: self.reset,
        }
    }

    fn reciprocal_extent(value: u32) -> f32 {
        if value == 0 { 1.0 } else { 1.0 / value as f32 }
    }

    fn normalize_or(value: glam::Vec3, fallback: glam::Vec3) -> glam::Vec3 {
        value.try_normalize().unwrap_or(fallback)
    }

    fn estimate_vertical_fov(projection: glam::Mat4) -> f32 {
        let cot_half_fov = projection.y_axis.y.abs();
        if cot_half_fov > f32::EPSILON { 2.0 * (1.0 / cot_half_fov).atan() } else { 60.0_f32.to_radians() }
    }

    fn estimate_camera_near(projection: glam::Mat4) -> f32 {
        let near = -projection.w_axis.z;
        if near.is_finite() && near > 0.0 { near } else { 0.01 }
    }

    fn extent_aspect(extent: vk::Extent2D) -> f32 {
        if extent.height == 0 { 1.0 } else { extent.width as f32 / extent.height as f32 }
    }
}

/// DLSS SR 的 temporal 状态。
#[derive(Clone, Copy, Debug)]
pub(super) struct DlssSrState {
    constants: DlssSrFrameConstants,
    previous_view: Option<RenderView>,
    prepared_view: Option<RenderView>,
    prepared_jitter: DlssJitterSequence,
    jitter_sequence: DlssJitterSequence,
    reset_pending: bool,
}

impl DlssSrState {
    pub(super) fn new(motion_vectors_invalid_value: f32) -> Self {
        Self {
            constants: DlssSrFrameConstants::new(motion_vectors_invalid_value),
            previous_view: None,
            prepared_view: None,
            prepared_jitter: DlssJitterSequence::default(),
            jitter_sequence: DlssJitterSequence::default(),
            reset_pending: true,
        }
    }

    #[inline]
    pub(super) fn constants(&self) -> DlssSrFrameConstants {
        let mut constants = self.constants;
        constants.reset |= self.reset_pending;
        constants
    }

    #[inline]
    pub(super) fn motion_vector_previous_view(&self) -> Option<RenderView> {
        self.previous_view
    }

    pub(super) fn request_reset(&mut self) {
        self.reset_pending = true;
    }

    pub(super) fn reconfigure(&mut self) {
        assert!(self.prepared_view.is_none(), "cannot reconfigure after frame prepare");
        self.request_reset();
        self.jitter_sequence.reset();
    }

    pub(super) fn finish_rendered_frame(&mut self, scene_submitted: bool, evaluated: bool) {
        let view = self.prepared_view.take().expect("camera frame was not prepared");
        if scene_submitted {
            self.previous_view = Some(view);
            self.jitter_sequence = self.prepared_jitter;
        }
        if evaluated {
            self.reset_pending = false;
        } else {
            self.reset_pending |= scene_submitted;
        }
    }

    pub(super) fn update(&mut self, render_view: &RenderView, frame_state: &FrameRenderState, dlss_active: bool) {
        assert!(self.prepared_view.is_none(), "camera frame prepared twice");
        let previous_view = self.previous_view.unwrap_or(*render_view);
        let reset = self.reset_pending || self.previous_view.is_none();
        self.prepared_jitter = self.jitter_sequence;
        let jitter_offset = self.prepared_jitter.next_offset(dlss_active);
        self.constants = DlssCommonConstantsBuilder {
            render_view,
            previous_view,
            frame_state,
            jitter_offset,
            motion_vectors_invalid_value: self.constants.motion_vectors_invalid_value,
            reset,
        }
        .build();
        self.prepared_view = Some(*render_view);
    }
}
