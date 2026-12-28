use ash::vk;

use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;
use truvis_world::GameWorld;

const INITIAL_ANALYTIC_LIGHT_CAPACITY: usize = 512;

#[derive(Clone, Copy, Default)]
pub(crate) struct AnalyticLightBinding {
    pub(crate) point_lights: vk::DeviceAddress,
    pub(crate) spot_lights: vk::DeviceAddress,
    pub(crate) area_lights: vk::DeviceAddress,
    pub(crate) point_light_count: u32,
    pub(crate) spot_light_count: u32,
    pub(crate) area_light_count: u32,
    pub(crate) version: u32,
}

struct AnalyticLightBuffers<T> {
    device: GfxStructuredBuffer<T>,
    stage: GfxStructuredBuffer<T>,
}

impl<T> AnalyticLightBuffers<T> {
    fn new(gfx: &Gfx, capacity: usize, name: &str) -> Self {
        Self {
            device: GfxStructuredBuffer::new_ssbo(gfx, capacity, name),
            stage: GfxStructuredBuffer::new_stage_buffer(gfx, capacity, format!("{name}-stage")),
        }
    }

    fn destroy_mut(&mut self, gfx: &Gfx, reason: DestroyReason) {
        self.device.destroy_mut(gfx, reason);
        self.stage.destroy_mut(gfx, reason);
    }
}

impl<T: bytemuck::Pod> AnalyticLightBuffers<T> {
    fn ensure_capacity(&mut self, gfx: &Gfx, required: usize, name: &str) {
        if required <= self.stage.mapped_slice_ref().len() {
            return;
        }
        let capacity = required.checked_next_power_of_two().expect("analytic light capacity overflow");
        let next = Self::new(gfx, capacity, name);
        let mut old = std::mem::replace(self, next);
        old.destroy_mut(gfx, DestroyReason::ImmediateRelease);
    }

    fn upload(&mut self, gfx: &Gfx, cmd: &GfxCommandBuffer, barrier_mask: GfxBarrierMask, data: &[T]) {
        if data.is_empty() {
            return;
        }
        self.stage.mapped_slice()[..data.len()].copy_from_slice(data);
        let copy_size = u64::try_from(std::mem::size_of_val(data)).expect("analytic upload size exceeds u64");
        self.stage.flush(gfx, 0, copy_size);
        cmd.cmd_copy_buffer(
            &self.stage,
            &self.device,
            &[vk::BufferCopy {
                size: copy_size,
                ..Default::default()
            }],
        );
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::default().mask(barrier_mask).buffer(self.device.vk_buffer(), 0, vk::WHOLE_SIZE)],
        );
    }
}

struct AnalyticLightFrameBuffers {
    point: AnalyticLightBuffers<gpu::engine::light::PointLight>,
    spot: AnalyticLightBuffers<gpu::engine::light::SpotLight>,
    area: AnalyticLightBuffers<gpu::engine::light::AreaLight>,
}

impl AnalyticLightFrameBuffers {
    fn new(gfx: &Gfx, frame_label: FrameLabel) -> Self {
        Self {
            point: AnalyticLightBuffers::new(gfx, INITIAL_ANALYTIC_LIGHT_CAPACITY, &format!("point light-{frame_label}")),
            spot: AnalyticLightBuffers::new(gfx, INITIAL_ANALYTIC_LIGHT_CAPACITY, &format!("spot light-{frame_label}")),
            area: AnalyticLightBuffers::new(gfx, INITIAL_ANALYTIC_LIGHT_CAPACITY, &format!("area light-{frame_label}")),
        }
    }

    fn destroy_mut(&mut self, gfx: &Gfx, reason: DestroyReason) {
        self.point.destroy_mut(gfx, reason);
        self.spot.destroy_mut(gfx, reason);
        self.area.destroy_mut(gfx, reason);
    }

    fn binding(
        &self,
        point_light_count: u32,
        spot_light_count: u32,
        area_light_count: u32,
        version: u32,
    ) -> AnalyticLightBinding {
        AnalyticLightBinding {
            point_lights: self.point.device.device_address(),
            spot_lights: self.spot.device.device_address(),
            area_lights: self.area.device.device_address(),
            point_light_count,
            spot_light_count,
            area_light_count,
            version,
        }
    }
}

/// runtime 私有的 analytic light GPU buffer owner；在此把纯 CPU `truvis_world` 光源转换为 GPU ABI。
pub(crate) struct AnalyticLightTable {
    frames: [AnalyticLightFrameBuffers; FrameLabel::COUNT],
    fif_dirty: [bool; FrameLabel::COUNT],
    pending_commits: [bool; FrameLabel::COUNT],
    point_light_count: u32,
    spot_light_count: u32,
    area_light_count: u32,
    version: u32,
    point_lights: Vec<gpu::engine::light::PointLight>,
    spot_lights: Vec<gpu::engine::light::SpotLight>,
    area_lights: Vec<gpu::engine::light::AreaLight>,
}

impl AnalyticLightTable {
    pub(crate) fn new(gfx: &Gfx) -> Self {
        Self {
            frames: FrameLabel::ALL.map(|label| AnalyticLightFrameBuffers::new(gfx, label)),
            fif_dirty: [false; FrameLabel::COUNT],
            pending_commits: [false; FrameLabel::COUNT],
            point_light_count: 0,
            spot_light_count: 0,
            area_light_count: 0,
            version: 0,
            point_lights: Vec::new(),
            spot_lights: Vec::new(),
            area_lights: Vec::new(),
        }
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.fif_dirty = [true; FrameLabel::COUNT];
    }

    pub(crate) fn sync_scene(&mut self, scene: &GameWorld) {
        if self.version != scene.light_revision() {
            self.point_lights = scene
                .point_light_map()
                .values()
                .map(|light| gpu::engine::light::PointLight {
                    pos: light.pos.into(),
                    color: light.color.into(),
                    _pos_padding: Default::default(),
                    _color_padding: Default::default(),
                })
                .collect();
            self.spot_lights = scene
                .spot_light_map()
                .values()
                .map(|light| gpu::engine::light::SpotLight {
                    pos: light.pos.into(),
                    inner_angle: light.inner_angle,
                    color: light.color.into(),
                    outer_angle: light.outer_angle,
                    dir: light.dir.into(),
                    _dir_padding: Default::default(),
                })
                .collect();
            self.area_lights = scene
                .area_light_map()
                .values()
                .map(|light| gpu::engine::light::AreaLight {
                    center: light.center.into(),
                    half_u: light.half_u.into(),
                    half_v: light.half_v.into(),
                    radiance: light.radiance.into(),
                    _center_padding: Default::default(),
                    _half_u_padding: Default::default(),
                    _half_v_padding: Default::default(),
                    _radiance_padding: Default::default(),
                })
                .collect();
            self.point_light_count =
                u32::try_from(self.point_lights.len()).expect("analytic point light count exceeds u32 range");
            self.spot_light_count =
                u32::try_from(self.spot_lights.len()).expect("analytic spot light count exceeds u32 range");
            self.area_light_count =
                u32::try_from(self.area_lights.len()).expect("analytic area light count exceeds u32 range");
            self.version = scene.light_revision();
            self.mark_dirty();
        }
    }

    pub(crate) fn update_and_upload(
        &mut self,
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        frame_label: FrameLabel,
    ) -> AnalyticLightBinding {
        let frame_index = *frame_label;
        if self.fif_dirty[frame_index] {
            self.upload_current_frame(gfx, cmd, barrier_mask, frame_index);
            self.pending_commits[frame_index] = true;
        }

        self.frames[frame_index].binding(
            self.point_light_count,
            self.spot_light_count,
            self.area_light_count,
            self.version,
        )
    }

    pub(crate) fn commit_submitted_frame(&mut self, frame_label: FrameLabel) {
        let index = *frame_label;
        if self.pending_commits[index] {
            self.fif_dirty[index] = false;
            self.pending_commits[index] = false;
        }
    }

    pub(crate) fn destroy_mut(&mut self, gfx: &Gfx) {
        for frame in &mut self.frames {
            frame.destroy_mut(gfx, DestroyReason::Shutdown);
        }
    }

    fn upload_current_frame(
        &mut self,
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        frame_index: usize,
    ) {
        let frame = &mut self.frames[frame_index];
        let label = FrameLabel::ALL[frame_index];
        frame.point.ensure_capacity(gfx, self.point_lights.len(), &format!("point light-{label}"));
        frame.spot.ensure_capacity(gfx, self.spot_lights.len(), &format!("spot light-{label}"));
        frame.area.ensure_capacity(gfx, self.area_lights.len(), &format!("area light-{label}"));

        frame.point.upload(gfx, cmd, barrier_mask, &self.point_lights);
        frame.spot.upload(gfx, cmd, barrier_mask, &self.spot_lights);
        frame.area.upload(gfx, cmd, barrier_mask, &self.area_lights);
    }
}
