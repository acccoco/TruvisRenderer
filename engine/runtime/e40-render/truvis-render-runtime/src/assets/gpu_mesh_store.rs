use std::collections::HashSet;
use std::mem::size_of_val;
use std::ptr;

use ash::vk;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::MeshRecord;
use truvis_asset::handle::MeshAssetHandle;
use truvis_asset::mesh::{MeshData, SubmeshData};
use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::raytracing::acceleration::GfxAcceleration;
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::acceleration_buffer::GfxAccelerationScratchBuffer;
use truvis_gfx::resources::special_buffers::index_buffer::GfxIndex32Buffer;
use truvis_gfx::resources::special_buffers::vertex_buffer::GfxVertexBuffer;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_render_graph::FrameLabel;

use super::mesh_geometry::{GpuGeometry, MeshRenderData};
use crate::resources::upload_queue::TimelineUploadQueue;

enum SubmittedMeshUpload {
    Geometry {
        handle: MeshAssetHandle,
        name: String,
        staging_buffers: Vec<GfxBuffer>,
        scratch_buffer: Option<GfxAccelerationScratchBuffer>,
        geometries: Vec<GpuGeometry>,
        blas: Option<GfxAcceleration>,
    },
    BlasOnly {
        handle: MeshAssetHandle,
        scratch_buffer: GfxAccelerationScratchBuffer,
        blas: GfxAcceleration,
    },
}

struct GpuMeshBlas {
    blas: GfxAcceleration,
    device_address: vk::DeviceAddress,
}

struct GpuMesh {
    geometries: Vec<GpuGeometry>,
    blas: Option<GpuMeshBlas>,
}

struct RetiredMesh {
    handle: MeshAssetHandle,
    mesh: GpuMesh,
    retired_frame_id: u64,
}

impl GpuMesh {
    fn destroy_resources(
        geometries: Vec<GpuGeometry>,
        blas: Option<GfxAcceleration>,
        gfx: &Gfx,
        reason: DestroyReason,
    ) {
        for geometry in geometries {
            geometry.destroy(gfx, reason);
        }
        if let Some(blas) = blas {
            blas.destroy(gfx, reason);
        }
    }

    fn destroy(self, gfx: &Gfx, reason: DestroyReason) {
        Self::destroy_resources(self.geometries, self.blas.map(|entry| entry.blas), gfx, reason);
    }
}

/// 渲染侧 mesh 资产上传与按需 BLAS 缓存（复用 `TimelineUploadQueue`）。
pub struct GpuMeshStore {
    meshes: SecondaryMap<MeshAssetHandle, GpuMesh>,
    pending_geometry: HashSet<MeshAssetHandle>,
    pending_blas: HashSet<MeshAssetHandle>,
    retired_resources: Vec<RetiredMesh>,
    upload_queue: TimelineUploadQueue<SubmittedMeshUpload>,
}

impl GpuMeshStore {
    pub fn new(gfx: &Gfx) -> Self {
        Self {
            meshes: SecondaryMap::new(),
            pending_geometry: HashSet::new(),
            pending_blas: HashSet::new(),
            retired_resources: Vec::new(),
            upload_queue: TimelineUploadQueue::new(gfx, gfx.gfx_queue().queue_family().clone(), "AssetMeshUpload"),
        }
    }

    pub(super) fn submit_mesh(
        &mut self,
        handle: MeshAssetHandle,
        data: &MeshData,
        build_blas: bool,
        gfx: &Gfx,
    ) {
        if let Some(mesh) = self.meshes.get(handle) {
            if build_blas && mesh.blas.is_none() && !self.pending_blas.contains(&handle) {
                Self::submit_blas_only_build(&mut self.upload_queue, gfx, handle, &mesh.geometries, data.name.clone());
                self.pending_blas.insert(handle);
            }
            return;
        }
        if self.pending_geometry.contains(&handle) {
            return;
        }
        self.submit_mesh_upload(gfx, handle, data, build_blas);
        self.pending_geometry.insert(handle);
        if build_blas {
            self.pending_blas.insert(handle);
        }
    }

    fn submit_mesh_upload(&mut self, gfx: &Gfx, handle: MeshAssetHandle, data: &MeshData, build_blas: bool) {
        let _span = tracy_client::span!("GpuMeshStore::submit_mesh_upload");
        let target_value = self.upload_queue.prepare_submission().expect("mesh upload timeline exhausted");
        let stage_count = data.submeshes.len().checked_mul(2).expect("mesh staging count overflow");
        let name = data.name.clone();
        let mut geometries = Vec::with_capacity(data.submeshes.len());
        let mut staging_buffers = Vec::with_capacity(stage_count);

        for (submesh_index, submesh) in data.submeshes.iter().enumerate() {
            let vertex_count = submesh.positions.len();
            let index_count = submesh.indices.len();
            let submesh_name =
                if submesh.name.is_empty() { format!("{name}-submesh{submesh_index}") } else { submesh.name.clone() };

            let vertex_buffer =
                GfxVertexBuffer::<VertexLayoutSoA3D>::new(gfx, vertex_count, false, format!("{submesh_name}-vertex"));
            let index_buffer = GfxIndex32Buffer::new_device_local(gfx, index_count, format!("{submesh_name}-index"));
            staging_buffers.push(Self::create_vertex_stage_buffer(
                gfx,
                vertex_count,
                submesh,
                format!("{submesh_name}-vertex-stage"),
            ));
            staging_buffers.push(Self::create_index_stage_buffer(
                gfx,
                &submesh.indices,
                format!("{submesh_name}-index-stage"),
            ));

            geometries.push(GpuGeometry {
                vertex_buffer,
                index_buffer,
            });
        }

        let blas_pair = if build_blas {
            let blas_inputs = geometries.iter().map(GpuGeometry::get_blas_geometry_info).collect::<Vec<_>>();
            Some(GfxAcceleration::new_blas_for_build(
                gfx,
                &blas_inputs,
                vk::BuildAccelerationStructureFlagsKHR::empty(),
                &name,
            ))
        } else {
            None
        };

        let command_buffer = self.upload_queue.alloc_command_buffer(gfx, "AssetMeshUploadCmd");
        command_buffer.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "AssetMeshUpload");
        for (geometry, stage_pair) in geometries.iter().zip(staging_buffers.chunks_exact(2)) {
            let vertex_stage_buffer = &stage_pair[0];
            let index_stage_buffer = &stage_pair[1];
            command_buffer.cmd_copy_buffer(
                vertex_stage_buffer,
                &geometry.vertex_buffer,
                &[vk::BufferCopy {
                    size: vertex_stage_buffer.size(),
                    ..Default::default()
                }],
            );
            command_buffer.cmd_copy_buffer(
                index_stage_buffer,
                &geometry.index_buffer,
                &[vk::BufferCopy {
                    size: index_stage_buffer.size(),
                    ..Default::default()
                }],
            );
        }

        let transfer_to_read_mask = GfxBarrierMask {
            src_stage: vk::PipelineStageFlags2::TRANSFER,
            src_access: vk::AccessFlags2::TRANSFER_WRITE,
            dst_stage: vk::PipelineStageFlags2::ALL_COMMANDS,
            dst_access: vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR
                | vk::AccessFlags2::SHADER_READ
                | vk::AccessFlags2::VERTEX_ATTRIBUTE_READ
                | vk::AccessFlags2::INDEX_READ,
        };
        let mut barriers = Vec::with_capacity(stage_count);
        for geometry in &geometries {
            barriers.push(GfxBufferBarrier::default().mask(transfer_to_read_mask).buffer(
                geometry.vertex_buffer.vk_buffer(),
                0,
                vk::WHOLE_SIZE,
            ));
            barriers.push(GfxBufferBarrier::default().mask(transfer_to_read_mask).buffer(
                geometry.index_buffer.vk_buffer(),
                0,
                vk::WHOLE_SIZE,
            ));
        }
        command_buffer.buffer_memory_barrier(vk::DependencyFlags::empty(), &barriers);

        let (blas, scratch_buffer) = if let Some((blas, scratch_buffer)) = blas_pair {
            Self::record_blas_build(&command_buffer, &geometries, &blas, &scratch_buffer);
            (Some(blas), Some(scratch_buffer))
        } else {
            (None, None)
        };
        command_buffer.end();

        self.upload_queue.submit(
            gfx.gfx_queue(),
            target_value,
            command_buffer,
            SubmittedMeshUpload::Geometry {
                handle,
                name,
                staging_buffers,
                scratch_buffer,
                geometries,
                blas,
            },
        );
    }

    fn submit_blas_only_build(
        upload_queue: &mut TimelineUploadQueue<SubmittedMeshUpload>,
        gfx: &Gfx,
        handle: MeshAssetHandle,
        geometries: &[GpuGeometry],
        name: String,
    ) {
        let _span = tracy_client::span!("GpuMeshStore::submit_blas_only_build");
        let target_value = upload_queue.prepare_submission().expect("mesh upload timeline exhausted");

        let blas_inputs = geometries.iter().map(GpuGeometry::get_blas_geometry_info).collect::<Vec<_>>();
        let (blas, scratch_buffer) = GfxAcceleration::new_blas_for_build(
            gfx,
            &blas_inputs,
            vk::BuildAccelerationStructureFlagsKHR::empty(),
            &name,
        );

        let command_buffer = upload_queue.alloc_command_buffer(gfx, "AssetMeshBlasBuildCmd");
        command_buffer.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "AssetMeshBlasBuild");
        Self::record_blas_build(&command_buffer, geometries, &blas, &scratch_buffer);
        command_buffer.end();

        upload_queue.submit(
            gfx.gfx_queue(),
            target_value,
            command_buffer,
            SubmittedMeshUpload::BlasOnly {
                handle,
                scratch_buffer,
                blas,
            },
        );
    }

    fn record_blas_build(
        command_buffer: &GfxCommandBuffer,
        geometries: &[GpuGeometry],
        blas: &GfxAcceleration,
        scratch_buffer: &GfxAccelerationScratchBuffer,
    ) {
        let blas_inputs = geometries.iter().map(GpuGeometry::get_blas_geometry_info).collect::<Vec<_>>();
        let blas_geometries = blas_inputs.iter().map(|blas_input| blas_input.geometry).collect::<Vec<_>>();
        let range_infos = blas_inputs.iter().map(|blas_input| blas_input.range).collect::<Vec<_>>();
        let build_geometry_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
            .flags(vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .geometries(&blas_geometries)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .dst_acceleration_structure(blas.handle())
            .scratch_data(vk::DeviceOrHostAddressKHR {
                device_address: scratch_buffer.device_address(),
            });
        command_buffer.build_acceleration_structure(&build_geometry_info, &range_infos);
        command_buffer.memory_barrier(&[vk::MemoryBarrier2 {
            src_stage_mask: vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR,
            src_access_mask: vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR,
            dst_stage_mask: vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR
                | vk::PipelineStageFlags2::RAY_TRACING_SHADER_KHR
                | vk::PipelineStageFlags2::COMPUTE_SHADER,
            dst_access_mask: vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR | vk::AccessFlags2::SHADER_READ,
            ..Default::default()
        }]);
    }

    pub(super) fn release_all_blas(&mut self, assets: &SlotMap<MeshAssetHandle, MeshRecord>, gfx: &Gfx) {
        for finished in self.upload_queue.wait_all(gfx) {
            self.apply_completed(finished, assets, gfx, DestroyReason::ImmediateRelease);
        }
        self.pending_blas.clear();
        let mut released_count = 0usize;
        for (_, mesh) in self.meshes.iter_mut() {
            if let Some(entry) = mesh.blas.take() {
                entry.blas.destroy(gfx, DestroyReason::ImmediateRelease);
                released_count += 1;
            }
        }
        if released_count > 0 {
            log::info!("GpuMeshStore: released {released_count} mesh BLAS objects (geometry kept resident)");
        }
    }

    pub(super) fn poll(&mut self, assets: &SlotMap<MeshAssetHandle, MeshRecord>, gfx: &Gfx, frame_id: u64) {
        self.reclaim_retired_resources(gfx, frame_id);
        for finished in self.upload_queue.poll(gfx) {
            self.apply_completed(finished, assets, gfx, DestroyReason::DeferredCleanup);
        }
    }

    fn apply_completed(
        &mut self,
        finished: SubmittedMeshUpload,
        assets: &SlotMap<MeshAssetHandle, MeshRecord>,
        gfx: &Gfx,
        reason: DestroyReason,
    ) {
        match finished {
            SubmittedMeshUpload::Geometry {
                handle,
                name,
                staging_buffers,
                scratch_buffer,
                geometries,
                blas,
            } => {
                for staging in staging_buffers {
                    staging.destroy(gfx, reason);
                }
                if let Some(scratch) = scratch_buffer {
                    scratch.destroy(gfx, reason);
                }
                self.pending_geometry.remove(&handle);
                if blas.is_some() {
                    self.pending_blas.remove(&handle);
                }
                let duplicate = self.meshes.contains_key(handle);
                if !assets.contains_key(handle) || duplicate {
                    if duplicate {
                        log::error!("GpuMeshStore: reject duplicate upload for immutable mesh {:?}", handle);
                    }
                    GpuMesh::destroy_resources(geometries, blas, gfx, DestroyReason::DeferredCleanup);
                    return;
                }
                let blas_entry = blas.map(|blas| {
                    let device_address = blas.device_address(gfx);
                    GpuMeshBlas { blas, device_address }
                });
                log::trace!("GpuMeshStore: mesh {:?} '{}' is GPU ready (blas={})", handle, name, blas_entry.is_some());
                self.meshes.insert(
                    handle,
                    GpuMesh {
                        geometries,
                        blas: blas_entry,
                    },
                );
            }
            SubmittedMeshUpload::BlasOnly {
                handle,
                scratch_buffer,
                blas,
            } => {
                scratch_buffer.destroy(gfx, reason);
                self.pending_blas.remove(&handle);
                let Some(mesh) = assets.contains_key(handle).then(|| self.meshes.get_mut(handle)).flatten() else {
                    blas.destroy(gfx, DestroyReason::DeferredCleanup);
                    return;
                };
                if mesh.blas.is_some() {
                    blas.destroy(gfx, DestroyReason::DeferredCleanup);
                    return;
                }
                let device_address = blas.device_address(gfx);
                log::trace!("GpuMeshStore: built BLAS for resident mesh {:?} addr={:#x}", handle, device_address);
                mesh.blas = Some(GpuMeshBlas { blas, device_address });
            }
        }
    }

    pub(super) fn remove_stale_meshes(&mut self, assets: &SlotMap<MeshAssetHandle, MeshRecord>, frame_id: u64) {
        let stale_handles = self.meshes.keys().filter(|handle| !assets.contains_key(*handle)).collect::<Vec<_>>();
        for handle in stale_handles {
            if let Some(mesh) = self.meshes.remove(handle) {
                self.retired_resources.push(RetiredMesh {
                    handle,
                    mesh,
                    retired_frame_id: frame_id,
                });
            }
        }
    }

    fn reclaim_retired_resources(&mut self, gfx: &Gfx, frame_id: u64) {
        let fif_count = FrameLabel::COUNT as u64;
        let mut index = 0;
        while index < self.retired_resources.len() {
            if frame_id.saturating_sub(self.retired_resources[index].retired_frame_id) < fif_count {
                index += 1;
                continue;
            }
            let retired = self.retired_resources.swap_remove(index);
            retired.mesh.destroy(gfx, DestroyReason::DeferredCleanup);
            log::debug!("GpuMeshStore: reclaimed mesh {:?} after FIF window", retired.handle);
        }
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx) {
        self.upload_queue.shutdown(gfx, |item, reason| match item {
            SubmittedMeshUpload::Geometry {
                staging_buffers,
                scratch_buffer,
                geometries,
                blas,
                ..
            } => {
                for staging in staging_buffers {
                    staging.destroy(gfx, reason);
                }
                if let Some(scratch) = scratch_buffer {
                    scratch.destroy(gfx, reason);
                }
                GpuMesh::destroy_resources(geometries, blas, gfx, reason);
            }
            SubmittedMeshUpload::BlasOnly {
                scratch_buffer, blas, ..
            } => {
                scratch_buffer.destroy(gfx, reason);
                blas.destroy(gfx, reason);
            }
        });
        for (_, mesh) in self.meshes.drain() {
            mesh.destroy(gfx, DestroyReason::Shutdown);
        }
        for retired in self.retired_resources.drain(..) {
            retired.mesh.destroy(gfx, DestroyReason::Shutdown);
        }
    }

    pub(super) fn is_ready(&self, handle: MeshAssetHandle, require_blas: bool) -> bool {
        self.meshes.get(handle).is_some_and(|mesh| !require_blas || mesh.blas.is_some())
    }

    pub(super) fn geometries(&self, handle: MeshAssetHandle) -> Option<&[GpuGeometry]> {
        self.meshes.get(handle).map(|mesh| mesh.geometries.as_slice())
    }

    pub(super) fn resolve_mesh(&self, handle: MeshAssetHandle) -> Option<MeshRenderData<'_>> {
        let mesh = self.meshes.get(handle)?;
        Some(MeshRenderData {
            geometries: mesh.geometries.as_slice(),
            blas_device_address: mesh.blas.as_ref().map(|entry| entry.device_address),
        })
    }

    fn create_vertex_stage_buffer(
        gfx: &Gfx,
        vertex_count: usize,
        data: &SubmeshData,
        debug_name: impl AsRef<str>,
    ) -> GfxBuffer {
        let total_size = VertexLayoutSoA3D::buffer_size(vertex_count) as vk::DeviceSize;
        let stage_buffer = GfxBuffer::new_stage_buffer(gfx, total_size, debug_name);
        unsafe {
            ptr::copy_nonoverlapping(
                data.positions.as_ptr() as *const u8,
                stage_buffer.mapped_ptr().add(VertexLayoutSoA3D::pos_offset(vertex_count) as usize),
                size_of_val(data.positions.as_slice()),
            );
            ptr::copy_nonoverlapping(
                data.normals.as_ptr() as *const u8,
                stage_buffer.mapped_ptr().add(VertexLayoutSoA3D::normal_offset(vertex_count) as usize),
                size_of_val(data.normals.as_slice()),
            );
            ptr::copy_nonoverlapping(
                data.tangents.as_ptr() as *const u8,
                stage_buffer.mapped_ptr().add(VertexLayoutSoA3D::tangent_offset(vertex_count) as usize),
                size_of_val(data.tangents.as_slice()),
            );
            ptr::copy_nonoverlapping(
                data.tex_coords.as_ptr() as *const u8,
                stage_buffer.mapped_ptr().add(VertexLayoutSoA3D::uv_offset(vertex_count) as usize),
                size_of_val(data.tex_coords.as_slice()),
            );
        }
        stage_buffer.flush(gfx, 0, total_size);
        stage_buffer
    }

    fn create_index_stage_buffer(gfx: &Gfx, indices: &[u32], debug_name: impl AsRef<str>) -> GfxBuffer {
        let mut stage_buffer = GfxBuffer::new_stage_buffer(gfx, size_of_val(indices) as vk::DeviceSize, debug_name);
        stage_buffer.transfer_data_by_mmap(gfx, indices);
        stage_buffer
    }
}
