use ash::vk;
use itertools::Itertools;

use truvis_gfx::gfx::Gfx;
use truvis_gfx::raytracing::acceleration::GfxAcceleration;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::FrameLabel;

use crate::base_scene::render_data::{InstanceRenderData, RenderData};

/// 每个 frame-in-flight 拥有独立 TLAS 与 revision。
pub(crate) struct SceneTlas {
    frames: [RenderTlasFrame; FrameLabel::COUNT],
    scene_revision: u64,
}

struct RenderTlasFrame {
    tlas: Option<GfxAcceleration>,
    tlas_revision: u64,
}

impl SceneTlas {
    pub(crate) fn new() -> Self {
        Self {
            frames: FrameLabel::ALL.map(|_| RenderTlasFrame {
                tlas: None,
                tlas_revision: 0,
            }),
            scene_revision: 0,
        }
    }

    pub(crate) fn mark_dirty(&mut self) {
        self.scene_revision = self.scene_revision.saturating_add(1).max(1);
    }

    pub(crate) fn destroy_mut(&mut self, gfx: &Gfx) {
        for frame in &mut self.frames {
            if let Some(tlas) = frame.tlas.take() {
                tlas.destroy(gfx, DestroyReason::Shutdown);
            }
        }
    }

    #[inline]
    pub(crate) fn tlas(&self, frame_label: FrameLabel) -> Option<&GfxAcceleration> {
        self.frames[*frame_label].tlas.as_ref()
    }

    #[inline]
    pub(crate) fn tlas_revision(&self, frame_label: FrameLabel) -> u64 {
        self.frames[*frame_label].tlas_revision
    }

    pub(crate) fn build_or_update(
        &mut self,
        gfx: &Gfx,
        scene_data: &RenderData<'_>,
        frame_id: u64,
        frame_label: FrameLabel,
    ) {
        let _span = tracy_client::span!("SceneTlas::build_or_update");
        let frame = &mut self.frames[*frame_label];
        let tlas_revision = self.scene_revision;
        if scene_data.all_instances.is_empty() {
            if let Some(tlas) = frame.tlas.take() {
                tlas.destroy(gfx, DestroyReason::ImmediateRelease);
            }
            frame.tlas_revision = tlas_revision;
            return;
        }

        if frame.tlas.is_some() && frame.tlas_revision == tlas_revision {
            return;
        }

        let instance_infos = scene_data
            .all_instances
            .iter()
            .map(|ins| {
                ins.instance_slot.validate_tlas_custom_index();
                get_as_instance_info(ins, ins.instance_slot.as_u32(), scene_data)
            })
            .collect_vec();

        if let Some(tlas) = frame.tlas.take() {
            tlas.destroy(gfx, DestroyReason::ImmediateRelease);
        }

        let tlas = GfxAcceleration::build_tlas_sync(
            gfx,
            &instance_infos,
            vk::BuildAccelerationStructureFlagsKHR::empty(),
            format!("scene2-{frame_label}-{frame_id}"),
        );

        frame.tlas = Some(tlas);
        frame.tlas_revision = tlas_revision;
    }
}

fn get_as_instance_info(
    instance: &InstanceRenderData,
    custom_idx: u32,
    scene_data: &RenderData<'_>,
) -> vk::AccelerationStructureInstanceKHR {
    let mesh = &scene_data.all_meshes[instance.mesh_index];
    let mut flags = vk::GeometryInstanceFlagsKHR::TRIANGLE_FACING_CULL_DISABLE;
    if !instance.requires_any_hit {
        flags |= vk::GeometryInstanceFlagsKHR::FORCE_OPAQUE;
    }
    vk::AccelerationStructureInstanceKHR {
        transform: rt_transform_matrix(&instance.transform),
        instance_custom_index_and_mask: vk::Packed24_8::new(custom_idx, 0xFF),
        instance_shader_binding_table_record_offset_and_flags: vk::Packed24_8::new(0, flags.as_raw() as u8),
        acceleration_structure_reference: vk::AccelerationStructureReferenceKHR {
            device_handle: mesh.blas_device_address.expect("BLAS not built for mesh"),
        },
    }
}

fn rt_transform_matrix(trans: &glam::Mat4) -> vk::TransformMatrixKHR {
    let c1 = &trans.x_axis;
    let c2 = &trans.y_axis;
    let c3 = &trans.z_axis;
    let c4 = &trans.w_axis;

    vk::TransformMatrixKHR {
        matrix: [
            c1.x, c2.x, c3.x, c4.x,
            c1.y, c2.y, c3.y, c4.y,
            c1.z, c2.z, c3.z, c4.z,
        ],
    }
}
