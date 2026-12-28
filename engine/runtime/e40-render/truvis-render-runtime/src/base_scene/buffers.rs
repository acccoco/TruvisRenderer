use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;

use crate::scene_contract::RenderSceneAccumSignature;

/// 构建 render-side scene 所需的 per-FIF buffer 集。
pub(super) struct SceneBuffers {
    pub(super) scene_buffer: GfxStructuredBuffer<gpu::engine::scene::GpuScene>,
    pub(super) geometry_buffer: GfxStructuredBuffer<gpu::engine::geometry::Geometry>,
    pub(super) geometry_stage_buffer: GfxStructuredBuffer<gpu::engine::geometry::Geometry>,
    pub(super) instance_buffer: GfxStructuredBuffer<gpu::engine::scene::Instance>,
    pub(super) instance_stage_buffer: GfxStructuredBuffer<gpu::engine::scene::Instance>,
    pub(super) material_slot_table: GfxStructuredBuffer<u32>,
    pub(super) material_slot_stage: GfxStructuredBuffer<u32>,
    pub(super) geometry_indirect_buffer: GfxStructuredBuffer<u32>,
    pub(super) geometry_indirect_stage_buffer: GfxStructuredBuffer<u32>,
    pub(super) accum_signature: RenderSceneAccumSignature,
    needs_full_upload: bool,
}

impl SceneBuffers {
    pub(super) fn new(gfx: &Gfx, frame_label: FrameLabel) -> Self {
        let max_geometry_cnt = 1024 * 8;
        let max_instance_cnt = 1024;

        let scene_buffer = GfxStructuredBuffer::new_ubo(gfx, 1, format!("scene buffer-{frame_label}"));
        let (geometry_buffer, geometry_stage_buffer) =
            Self::new_pair(gfx, max_geometry_cnt, &format!("geometry-{frame_label}"));
        let (instance_buffer, instance_stage_buffer) =
            Self::new_pair(gfx, max_instance_cnt, &format!("instance-{frame_label}"));
        let (material_slot_table, material_slot_stage) =
            Self::new_pair(gfx, max_instance_cnt * 8, &format!("material-slot-table-{frame_label}"));
        let (geometry_indirect_buffer, geometry_indirect_stage_buffer) =
            Self::new_pair(gfx, max_instance_cnt * 8, &format!("geometry-indirect-{frame_label}"));

        Self {
            scene_buffer,
            geometry_buffer,
            geometry_stage_buffer,
            instance_buffer,
            instance_stage_buffer,
            material_slot_table,
            material_slot_stage,
            geometry_indirect_buffer,
            geometry_indirect_stage_buffer,
            accum_signature: RenderSceneAccumSignature::default(),
            needs_full_upload: false,
        }
    }

    fn new_pair<T>(gfx: &Gfx, capacity: usize, name: &str) -> (GfxStructuredBuffer<T>, GfxStructuredBuffer<T>) {
        let device = GfxStructuredBuffer::new_ssbo(gfx, capacity, name);
        let stage = GfxStructuredBuffer::new_stage_buffer(gfx, capacity, format!("{name}-stage"));
        (device, stage)
    }

    fn destroy_pair<T>(
        device: &mut GfxStructuredBuffer<T>,
        stage: &mut GfxStructuredBuffer<T>,
        gfx: &Gfx,
        reason: DestroyReason,
    ) {
        device.destroy_mut(gfx, reason);
        stage.destroy_mut(gfx, reason);
    }

    pub(super) fn ensure_capacity(
        &mut self,
        gfx: &Gfx,
        frame_label: FrameLabel,
        data: &super::render_data::RenderData<'_>,
    ) -> bool {
        let (geometry_count, instance_count, indirect_count) = data.buffer_counts();

        Self::grow_pair(
            &mut self.geometry_buffer,
            &mut self.geometry_stage_buffer,
            geometry_count,
            &format!("geometry-{frame_label}"),
            gfx,
            &mut self.needs_full_upload,
        );
        Self::grow_pair(
            &mut self.instance_buffer,
            &mut self.instance_stage_buffer,
            instance_count,
            &format!("instance-{frame_label}"),
            gfx,
            &mut self.needs_full_upload,
        );
        Self::grow_pair(
            &mut self.material_slot_table,
            &mut self.material_slot_stage,
            indirect_count,
            &format!("material-indirect-{frame_label}"),
            gfx,
            &mut self.needs_full_upload,
        );
        Self::grow_pair(
            &mut self.geometry_indirect_buffer,
            &mut self.geometry_indirect_stage_buffer,
            indirect_count,
            &format!("geometry-indirect-{frame_label}"),
            gfx,
            &mut self.needs_full_upload,
        );
        self.needs_full_upload
    }

    pub(super) fn commit_full_upload(&mut self) {
        self.needs_full_upload = false;
    }

    fn grow_pair<T: bytemuck::Pod>(
        device: &mut GfxStructuredBuffer<T>,
        stage: &mut GfxStructuredBuffer<T>,
        required: usize,
        name: &str,
        gfx: &Gfx,
        needs_full_upload: &mut bool,
    ) {
        if required <= stage.mapped_slice_ref().len() {
            return;
        }
        let capacity = required.checked_next_power_of_two().expect("scene buffer capacity overflow");
        log::info!("Scene buffer {name} growing to {capacity} elements");
        let (next_device, next_stage) = Self::new_pair(gfx, capacity, name);
        let mut old_device = std::mem::replace(device, next_device);
        let mut old_stage = std::mem::replace(stage, next_stage);
        *needs_full_upload = true;
        Self::destroy_pair(&mut old_device, &mut old_stage, gfx, DestroyReason::ImmediateRelease);
    }

    pub(super) fn destroy_mut(&mut self, gfx: &Gfx) {
        self.scene_buffer.destroy_mut(gfx, DestroyReason::Shutdown);
        Self::destroy_pair(&mut self.geometry_buffer, &mut self.geometry_stage_buffer, gfx, DestroyReason::Shutdown);
        Self::destroy_pair(&mut self.instance_buffer, &mut self.instance_stage_buffer, gfx, DestroyReason::Shutdown);
        Self::destroy_pair(
            &mut self.material_slot_table,
            &mut self.material_slot_stage,
            gfx,
            DestroyReason::Shutdown,
        );
        Self::destroy_pair(
            &mut self.geometry_indirect_buffer,
            &mut self.geometry_indirect_stage_buffer,
            gfx,
            DestroyReason::Shutdown,
        );
    }
}
