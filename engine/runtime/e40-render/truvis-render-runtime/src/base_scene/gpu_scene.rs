use std::collections::HashSet;

use ash::vk;
use indexmap::IndexSet;
use slotmap::SecondaryMap;

use truvis_asset::handle::MaterialAssetHandle;
use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::RenderSceneAccumSignature;
use truvis_shader_binding::gpu;
use truvis_world::{GameWorld, NodeHandle};

use super::analytic_light_table::{AnalyticLightBinding, AnalyticLightTable};
use super::buffers::SceneBuffers;
use super::environment_binding::EnvironmentBinding;
use super::render_data::RenderData;
use super::render_instance_table::{BaseInstanceRecord, RenderInstanceTable};
use super::scene_tlas::SceneTlas;
use crate::assets::AssetSystem;

/// 底座可选的 GpuScene 服务（仅当激活模式声明 `gpu_scene = true` 时存在）。
///
/// 负责维护稳定 `InstanceSlot`、`AnalyticLightTable` 及 per-FIF `SceneBuffers`。
/// TLAS 构建与 Sky Alias 分布由 `BaseSceneServices` 按各自能力独立启停并在此协作写入根表。
pub(crate) struct GpuSceneService {
    observed_materials: SecondaryMap<MaterialAssetHandle, u64>,
    pending_history_invalidated: bool,
    instance_table: RenderInstanceTable,
    analytic_light_table: AnalyticLightTable,
    scene_buffers: [SceneBuffers; FrameLabel::COUNT],
    appearance_revision: u64,
    scene_revision: u64,
    last_light_revision: u32,
    uploaded_scene_revisions: [u64; FrameLabel::COUNT],
    pending_scene_revisions: [Option<u64>; FrameLabel::COUNT],
}

pub(crate) struct GpuScenePrepareArgs<'a> {
    pub(crate) resource_ctx: GfxResourceCtx<'a>,
    pub(crate) device_ctx: GfxDeviceCtx<'a>,
    pub(crate) immediate_ctx: GfxImmediateCtx<'a>,
    pub(crate) cmd: &'a GfxCommandBuffer,
    pub(crate) barrier_mask: GfxBarrierMask,
    pub(crate) frame_id: u64,
    pub(crate) frame_label: FrameLabel,
    pub(crate) scene: &'a GameWorld,
    pub(crate) assets: &'a AssetSystem,
    pub(crate) instance_changes: &'a IndexSet<NodeHandle>,
    pub(crate) environment_binding: EnvironmentBinding,
    pub(crate) sky_changed: bool,
    pub(crate) require_blas: bool,
    pub(crate) track_motion_history: bool,
}

impl GpuSceneService {
    pub(crate) fn new(resource_ctx: GfxResourceCtx<'_>, current_frame_id: u64) -> Self {
        Self {
            observed_materials: SecondaryMap::new(),
            pending_history_invalidated: false,
            instance_table: RenderInstanceTable::new(current_frame_id),
            analytic_light_table: AnalyticLightTable::new(resource_ctx),
            scene_buffers: FrameLabel::ALL.map(|label| SceneBuffers::new(resource_ctx, label)),
            appearance_revision: 0,
            scene_revision: 0,
            last_light_revision: 0,
            uploaded_scene_revisions: [0; FrameLabel::COUNT],
            pending_scene_revisions: [None; FrameLabel::COUNT],
        }
    }

    pub(crate) fn begin_frame(&mut self, current_frame_id: u64) {
        self.instance_table.begin_frame(current_frame_id);
    }

    pub(crate) fn finish_rendered_frame(&mut self, scene_submitted: bool) {
        self.instance_table.finish_rendered_frame(scene_submitted);
    }

    pub(crate) fn instance_record(&self, instance_slot: u32) -> Option<&BaseInstanceRecord> {
        self.instance_table.instance_record(instance_slot)
    }

    pub(crate) fn instance_slot_of(&self, node: NodeHandle) -> Option<u32> {
        self.instance_table.instance_slot_of(node)
    }

    #[inline]
    pub(crate) fn scene_buffer(&self, frame_label: FrameLabel) -> &GfxStructuredBuffer<gpu::engine::scene::GpuScene> {
        &self.scene_buffers[*frame_label].scene_buffer
    }

    #[inline]
    pub(crate) fn accum_signature(&self, frame_label: FrameLabel) -> RenderSceneAccumSignature {
        self.scene_buffers[*frame_label].accum_signature
    }

    pub(crate) fn prepare(
        &mut self,
        args: GpuScenePrepareArgs<'_>,
        mut tlas: Option<&mut SceneTlas>,
    ) -> bool {
        self.pending_history_invalidated |= args.sky_changed;
        self.instance_table.queue_changes(args.instance_changes.iter().copied());

        let (scene_render_data, instance_result) =
            self.instance_table.prepare_render_data(args.scene, args.assets, args.require_blas);
        let used_materials: HashSet<_> = scene_render_data
            .all_instances
            .iter()
            .flat_map(|instance| instance.material_handles.iter().copied())
            .collect();
        self.observed_materials.retain(|handle, _| used_materials.contains(&handle));
        let mut material_appearance_changed = false;
        for material in used_materials {
            let revision = args.assets.material_render_revision(material).expect("visible material must be registered");
            if let Some(previous) = self.observed_materials.insert(material, revision) {
                material_appearance_changed |= previous != revision;
            }
        }
        let scene_changed = instance_result.structure_changed || instance_result.material_binding_changed;
        if scene_changed {
            self.scene_revision = self.scene_revision.saturating_add(1).max(1);
        }
        let appearance_changed = instance_result.structure_changed
            || instance_result.transform_changed
            || instance_result.material_binding_changed
            || material_appearance_changed;
        if appearance_changed {
            self.appearance_revision = self.appearance_revision.saturating_add(1).max(1);
        }
        if let Some(tlas) = tlas.as_deref_mut() {
            if instance_result.structure_changed
                || instance_result.transform_changed
                || instance_result.requires_any_hit_changed
            {
                tlas.mark_dirty();
            }
        }

        self.pending_history_invalidated |=
            scene_changed || material_appearance_changed || self.last_light_revision != args.scene.light_revision();

        self.analytic_light_table.sync_scene(args.scene);
        let analytic_light_binding = self.analytic_light_table.update_and_upload(
            args.resource_ctx,
            args.cmd,
            args.barrier_mask,
            args.frame_label,
        );
        self.last_light_revision = args.scene.light_revision();

        let material_buffer_device_address = args.assets.material_buffer_device_address(args.frame_label);
        let frame_index = *args.frame_label;
        let buffers_need_upload =
            self.scene_buffers[frame_index].ensure_capacity(args.resource_ctx, args.frame_label, &scene_render_data);
        let scene_needs_upload = buffers_need_upload || self.uploaded_scene_revisions[frame_index] != self.scene_revision;
        if scene_needs_upload {
            Self::upload_mesh_buffer(
                &mut self.scene_buffers[frame_index],
                args.resource_ctx,
                args.cmd,
                args.barrier_mask,
                &scene_render_data,
            );
            Self::upload_instance_buffer(
                &mut self.scene_buffers[frame_index],
                args.resource_ctx,
                args.cmd,
                args.barrier_mask,
                &scene_render_data,
            );
        }

        let buffers = &mut self.scene_buffers[frame_index];
        let upload = self.instance_table.prepare_transform_uploads(
            args.frame_label,
            scene_needs_upload,
            args.track_motion_history,
            buffers.instance_stage_buffer.mapped_slice(),
        );
        Self::flush_copy_regions_and_barrier(
            args.resource_ctx,
            args.cmd,
            &mut buffers.instance_stage_buffer,
            &mut buffers.instance_buffer,
            args.barrier_mask,
            &upload.regions,
        );
        self.instance_table.record_transform_uploads(upload);

        let current_tlas_revision = if let Some(tlas) = tlas {
            tlas.build_or_update(
                args.resource_ctx,
                args.device_ctx,
                args.immediate_ctx,
                &scene_render_data,
                args.frame_id,
                args.frame_label,
            );
            tlas.tlas_revision(args.frame_label)
        } else {
            0
        };

        Self::upload_scene_buffer(
            &mut self.scene_buffers[frame_index],
            args.cmd,
            args.barrier_mask,
            material_buffer_device_address,
            current_tlas_revision,
            args.environment_binding,
            analytic_light_binding,
            self.appearance_revision,
        );
        if scene_needs_upload {
            self.pending_scene_revisions[frame_index] = Some(self.scene_revision);
        }

        let sky = args.scene.sky_state();
        self.scene_buffers[frame_index].sky_brightness = if sky.enabled { sky.brightness } else { 0.0 };
        self.scene_buffers[frame_index].accum_signature.sky_revision = sky.revision;
        self.pending_history_invalidated
    }

    pub(crate) fn commit_uploaded_frame(&mut self, frame_label: FrameLabel) {
        self.instance_table.commit_uploaded_frame(frame_label);
        self.analytic_light_table.commit_submitted_frame(frame_label);
        let index = *frame_label;
        if let Some(revision) = self.pending_scene_revisions[index].take() {
            self.uploaded_scene_revisions[index] = revision;
            self.scene_buffers[index].commit_full_upload();
        }
        self.pending_history_invalidated = false;
    }

    pub(crate) fn destroy(mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        self.analytic_light_table.destroy_mut(resource_ctx);
        for buffers in &mut self.scene_buffers {
            buffers.destroy_mut(resource_ctx, device_ctx);
        }
    }

    fn upload_scene_buffer(
        crt_gpu_buffers: &mut SceneBuffers,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        material_buffer_device_address: vk::DeviceAddress,
        tlas_revision: u64,
        environment_binding: EnvironmentBinding,
        analytic_light_binding: AnalyticLightBinding,
        appearance_revision: u64,
    ) {
        let gpu_scene_data = gpu::engine::scene::GpuScene {
            all_instances: crt_gpu_buffers.instance_buffer.device_address(),
            all_mats: material_buffer_device_address,
            all_geometries: crt_gpu_buffers.geometry_buffer.device_address(),
            instance_material_map: crt_gpu_buffers.material_slot_table.device_address(),
            instance_geometry_map: crt_gpu_buffers.geometry_indirect_buffer.device_address(),
            point_lights: analytic_light_binding.point_lights,
            spot_lights: analytic_light_binding.spot_lights,
            area_lights: analytic_light_binding.area_lights,
            point_light_count: analytic_light_binding.point_light_count,
            spot_light_count: analytic_light_binding.spot_light_count,
            area_light_count: analytic_light_binding.area_light_count,
            analytic_light_version: analytic_light_binding.version,
            sky: environment_binding.sky.srv_handle.0,
            sky_sampler_type: environment_binding.sky.sampler,
            sky_distribution: environment_binding.sky.distribution_device_address,
            sky_distribution_width: environment_binding.sky.distribution_width,
            sky_distribution_height: environment_binding.sky.distribution_height,
            sky_distribution_enabled: environment_binding.sky.distribution_enabled,
            sky_distribution_version: environment_binding.sky.distribution_version,
        };

        cmd.cmd_update_buffer(crt_gpu_buffers.scene_buffer.vk_buffer(), 0, BytesConvert::bytes_of(&gpu_scene_data));
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::default().mask(barrier_mask).buffer(
                crt_gpu_buffers.scene_buffer.vk_buffer(),
                0,
                vk::WHOLE_SIZE,
            )],
        );

        crt_gpu_buffers.accum_signature = RenderSceneAccumSignature {
            tlas_revision,
            analytic_light_version: analytic_light_binding.version,
            sky_distribution_version: environment_binding.sky.distribution_version,
            sky_revision: 0,
            appearance_revision,
        };
    }

    fn upload_mesh_buffer(
        crt_gpu_buffers: &mut SceneBuffers,
        resource_ctx: GfxResourceCtx<'_>,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        scene_data: &RenderData<'_>,
    ) {
        let geometry_buffer_slices = crt_gpu_buffers.geometry_stage_buffer.mapped_slice();
        let mut crt_geometry_idx = 0;
        for mesh in scene_data.all_meshes.iter() {
            assert!(
                geometry_buffer_slices.len() >= crt_geometry_idx + mesh.geometries.len(),
                "geometry cnt can not be larger than buffer"
            );
            for (submesh_idx, geometry) in mesh.geometries.iter().enumerate() {
                geometry_buffer_slices[crt_geometry_idx + submesh_idx] = gpu::engine::geometry::Geometry {
                    position_buffer: geometry.vertex_buffer.pos_address(),
                    normal_buffer: geometry.vertex_buffer.normal_address(),
                    tangent_buffer: geometry.vertex_buffer.tangent_address(),
                    uv_buffer: geometry.vertex_buffer.uv_address(),
                    index_buffer: geometry.index_buffer.device_address(),
                };
            }
            crt_geometry_idx += mesh.geometries.len();
        }
        Self::flush_copy_and_barrier(
            resource_ctx,
            cmd,
            &mut crt_gpu_buffers.geometry_stage_buffer,
            &mut crt_gpu_buffers.geometry_buffer,
            barrier_mask,
            crt_geometry_idx,
        );
    }

    fn upload_instance_buffer(
        crt_gpu_buffers: &mut SceneBuffers,
        resource_ctx: GfxResourceCtx<'_>,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        scene_data: &RenderData<'_>,
    ) {
        let instance_buffer_slices = crt_gpu_buffers.instance_stage_buffer.mapped_slice();
        let material_slot_table_slices = crt_gpu_buffers.material_slot_stage.mapped_slice();
        let geometry_indirect_buffer_slices = crt_gpu_buffers.geometry_indirect_stage_buffer.mapped_slice();

        let mut crt_geometry_indirect_idx = 0;
        let mut crt_material_indirect_idx = 0;
        for instance in scene_data.all_instances.iter() {
            let instance_slot = instance.instance_slot.as_usize();
            assert!(instance_buffer_slices.len() > instance_slot, "instance slot can not be larger than buffer");

            let mesh = &scene_data.all_meshes[instance.mesh_index];
            let submesh_cnt = instance.material_slots.len();
            assert_eq!(mesh.geometries.len(), submesh_cnt, "instance material slots must align with mesh geometries");
            assert!(
                geometry_indirect_buffer_slices.len() >= crt_geometry_indirect_idx + submesh_cnt,
                "instance geometry cnt can not be larger than buffer"
            );
            assert!(
                material_slot_table_slices.len() >= crt_material_indirect_idx + submesh_cnt,
                "instance material cnt can not be larger than buffer"
            );

            let record = &mut instance_buffer_slices[instance_slot];
            record.geometry_indirect_idx =
                u32::try_from(crt_geometry_indirect_idx).expect("geometry indirect offset exceeds u32");
            record.geometry_count = u32::try_from(submesh_cnt).expect("instance submesh count exceeds u32");
            record.material_indirect_idx =
                u32::try_from(crt_material_indirect_idx).expect("material indirect offset exceeds u32");
            record.material_count = u32::try_from(submesh_cnt).expect("instance submesh count exceeds u32");

            let mesh_startup_index = scene_data.mesh_geometry_start_indices[instance.mesh_index];
            for submesh_idx in 0..submesh_cnt {
                let geometry_idx = mesh_startup_index + submesh_idx;
                geometry_indirect_buffer_slices[crt_geometry_indirect_idx + submesh_idx] =
                    u32::try_from(geometry_idx).expect("geometry index exceeds u32");
            }
            crt_geometry_indirect_idx += submesh_cnt;

            for material_slot in instance.material_slots.iter() {
                material_slot_table_slices[crt_material_indirect_idx] = *material_slot;
                crt_material_indirect_idx += 1;
            }
        }

        Self::flush_copy_and_barrier(
            resource_ctx,
            cmd,
            &mut crt_gpu_buffers.geometry_indirect_stage_buffer,
            &mut crt_gpu_buffers.geometry_indirect_buffer,
            barrier_mask,
            crt_geometry_indirect_idx,
        );
        Self::flush_copy_and_barrier(
            resource_ctx,
            cmd,
            &mut crt_gpu_buffers.material_slot_stage,
            &mut crt_gpu_buffers.material_slot_table,
            barrier_mask,
            crt_material_indirect_idx,
        );
    }

    fn flush_copy_and_barrier<T: bytemuck::Pod>(
        resource_ctx: GfxResourceCtx<'_>,
        cmd: &GfxCommandBuffer,
        stage_buffer: &mut GfxStructuredBuffer<T>,
        dst: &mut GfxStructuredBuffer<T>,
        barrier_mask: GfxBarrierMask,
        element_count: usize,
    ) {
        if element_count == 0 {
            return;
        }
        let buffer_size =
            u64::try_from(element_count.checked_mul(std::mem::size_of::<T>()).expect("scene upload size overflow"))
                .expect("scene upload size exceeds u64");
        assert!(buffer_size <= stage_buffer.size() && buffer_size <= dst.size(), "scene upload exceeds buffer capacity");
        Self::flush_copy_regions_and_barrier(
            resource_ctx,
            cmd,
            stage_buffer,
            dst,
            barrier_mask,
            &[vk::BufferCopy {
                size: buffer_size,
                ..Default::default()
            }],
        );
    }

    fn flush_copy_regions_and_barrier(
        resource_ctx: GfxResourceCtx<'_>,
        cmd: &GfxCommandBuffer,
        stage_buffer: &mut GfxBuffer,
        dst: &mut GfxBuffer,
        barrier_mask: GfxBarrierMask,
        regions: &[vk::BufferCopy],
    ) {
        if regions.is_empty() {
            return;
        }
        for region in regions {
            stage_buffer.flush(resource_ctx, region.src_offset, region.size);
        }
        cmd.cmd_copy_buffer(stage_buffer, dst, regions);
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::default().mask(barrier_mask).buffer(dst.vk_buffer(), 0, vk::WHOLE_SIZE)],
        );
    }
}
