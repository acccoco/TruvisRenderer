use std::collections::{HashSet, VecDeque};
use std::mem::size_of_val;
use std::ptr;

use ash::vk;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::handle::MeshAssetHandle;
use truvis_asset::mesh::{MeshData, SubmeshData};
use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::commands::command_pool::GfxCommandPool;
use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::commands::submit_info::GfxSubmitInfo;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxQueueCtx, GfxResourceCtx};
use truvis_gfx::raytracing::acceleration::GfxAcceleration;
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::acceleration_buffer::GfxAccelerationScratchBuffer;
use truvis_gfx::resources::special_buffers::index_buffer::GfxIndex32Buffer;
use truvis_gfx::resources::special_buffers::vertex_buffer::GfxVertexBuffer;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_render_foundation::frame_label::FrameLabel;

use super::mesh_geometry::{GpuGeometry, MeshRenderData};

enum SubmittedPayload {
    Geometry {
        staging_buffers: Vec<GfxBuffer>,
        scratch_buffer: Option<GfxAccelerationScratchBuffer>,
        geometries: Vec<GpuGeometry>,
        blas: Option<GfxAcceleration>,
    },
    BlasOnly {
        scratch_buffer: GfxAccelerationScratchBuffer,
        blas: GfxAcceleration,
    },
}

/// 已提交到 graphics queue、但尚未确认完成的 mesh 上传/BLAS 构建任务。
struct SubmittedMeshUpload {
    semaphore_value: u64,
    handle: MeshAssetHandle,
    command_buffer: GfxCommandBuffer,
    payload: SubmittedPayload,
    name: String,
}

enum CompletedPayload {
    Geometry {
        geometries: Vec<GpuGeometry>,
        blas: Option<GfxAcceleration>,
    },
    BlasOnly {
        blas: GfxAcceleration,
    },
}

struct CompletedMeshUpload {
    handle: MeshAssetHandle,
    payload: CompletedPayload,
    name: String,
}

/// Mesh GPU 上传与按需 BLAS 构建队列。
///
/// 绑定 graphics queue family：光栅模式下仅上传 vertex/index buffer（零 BLAS/scratch 开销）；
/// 光追模式下同步录制 BLAS 构建，或为已驻留几何直接补建 BLAS。
struct MeshUploadQueue {
    command_pool: Option<GfxCommandPool>,
    timeline_semaphore: Option<GfxSemaphore>,
    next_timeline_value: u64,
    pending_uploads: VecDeque<SubmittedMeshUpload>,
    destroyed: bool,
}

impl MeshUploadQueue {
    fn new(device_ctx: GfxDeviceCtx<'_>, queue_ctx: GfxQueueCtx<'_>) -> Self {
        let command_pool = GfxCommandPool::new(
            device_ctx,
            queue_ctx.gfx_queue().queue_family().clone(),
            vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER,
            "AssetMeshUploadPool",
        );
        let timeline_semaphore = GfxSemaphore::new_timeline(device_ctx, 0, "AssetMeshUploadTimeline");

        Self {
            command_pool: Some(command_pool),
            timeline_semaphore: Some(timeline_semaphore),
            next_timeline_value: 1,
            pending_uploads: VecDeque::new(),
            destroyed: false,
        }
    }

    fn submit_mesh_upload(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        handle: MeshAssetHandle,
        data: &MeshData,
        build_blas: bool,
    ) {
        let _span = tracy_client::span!("MeshUploadQueue::submit_mesh_upload");
        assert!(!self.destroyed, "MeshUploadQueue used after shutdown");

        let next_value = self.next_timeline_value.checked_add(1).expect("mesh upload timeline exhausted");
        self.pending_uploads.try_reserve(1).expect("mesh upload pending capacity exhausted");
        let stage_count = data.submeshes.len().checked_mul(2).expect("mesh staging count overflow");
        let name = data.name.clone();
        let mut geometries = Vec::with_capacity(data.submeshes.len());
        let mut staging_buffers = Vec::with_capacity(stage_count);
        let command_pool = self.command_pool.as_ref().expect("MeshUploadQueue used after shutdown");
        let timeline_semaphore = self.timeline_semaphore.as_ref().expect("MeshUploadQueue used after shutdown");
        let target_value = self.next_timeline_value;

        for (submesh_index, submesh) in data.submeshes.iter().enumerate() {
            let vertex_count = submesh.positions.len();
            let index_count = submesh.indices.len();
            let submesh_name =
                if submesh.name.is_empty() { format!("{name}-submesh{submesh_index}") } else { submesh.name.clone() };

            let vertex_buffer = GfxVertexBuffer::<VertexLayoutSoA3D>::new(
                resource_ctx,
                vertex_count,
                false,
                format!("{submesh_name}-vertex"),
            );
            let index_buffer =
                GfxIndex32Buffer::new_device_local(resource_ctx, index_count, format!("{submesh_name}-index"));
            staging_buffers.push(Self::create_vertex_stage_buffer(
                resource_ctx,
                vertex_count,
                submesh,
                format!("{submesh_name}-vertex-stage"),
            ));
            staging_buffers.push(Self::create_index_stage_buffer(
                resource_ctx,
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
                resource_ctx,
                device_ctx,
                &blas_inputs,
                vk::BuildAccelerationStructureFlagsKHR::empty(),
                &name,
            ))
        } else {
            None
        };

        let command_buffer = GfxCommandBuffer::new(device_ctx, command_pool, "AssetMeshUploadCmd");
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

        // geometry 同时供光栅 vertex/index fetch、shader device-address 读取和后续可选 BLAS build。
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

        let submit_info = GfxSubmitInfo::new(std::slice::from_ref(&command_buffer)).signal(
            timeline_semaphore,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            Some(target_value),
        );
        log::trace!(
            "GpuMeshStore: prepared mesh {:?} '{}' submeshes={} build_blas={} timeline={}",
            handle,
            name,
            geometries.len(),
            build_blas,
            target_value
        );

        self.pending_uploads.push_back(SubmittedMeshUpload {
            semaphore_value: target_value,
            handle,
            command_buffer,
            payload: SubmittedPayload::Geometry {
                staging_buffers,
                scratch_buffer,
                geometries,
                blas,
            },
            name,
        });
        self.next_timeline_value = next_value;
        queue_ctx.gfx_queue().submit(vec![submit_info], None);
    }

    /// 为已经驻留在设备显存中的几何补建 BLAS，无需从 CPU 重新上传顶点/索引数据。
    fn submit_blas_only_build(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        handle: MeshAssetHandle,
        geometries: &[GpuGeometry],
        name: String,
    ) {
        let _span = tracy_client::span!("MeshUploadQueue::submit_blas_only_build");
        assert!(!self.destroyed, "MeshUploadQueue used after shutdown");

        let next_value = self.next_timeline_value.checked_add(1).expect("mesh upload timeline exhausted");
        self.pending_uploads.try_reserve(1).expect("mesh upload pending capacity exhausted");
        let command_pool = self.command_pool.as_ref().expect("MeshUploadQueue used after shutdown");
        let timeline_semaphore = self.timeline_semaphore.as_ref().expect("MeshUploadQueue used after shutdown");
        let target_value = self.next_timeline_value;

        let blas_inputs = geometries.iter().map(GpuGeometry::get_blas_geometry_info).collect::<Vec<_>>();
        let (blas, scratch_buffer) = GfxAcceleration::new_blas_for_build(
            resource_ctx,
            device_ctx,
            &blas_inputs,
            vk::BuildAccelerationStructureFlagsKHR::empty(),
            &name,
        );

        let command_buffer = GfxCommandBuffer::new(device_ctx, command_pool, "AssetMeshBlasBuildCmd");
        command_buffer.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "AssetMeshBlasBuild");
        Self::record_blas_build(&command_buffer, geometries, &blas, &scratch_buffer);
        command_buffer.end();

        let submit_info = GfxSubmitInfo::new(std::slice::from_ref(&command_buffer)).signal(
            timeline_semaphore,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            Some(target_value),
        );
        self.pending_uploads.push_back(SubmittedMeshUpload {
            semaphore_value: target_value,
            handle,
            command_buffer,
            payload: SubmittedPayload::BlasOnly { scratch_buffer, blas },
            name,
        });
        self.next_timeline_value = next_value;
        queue_ctx.gfx_queue().submit(vec![submit_info], None);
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

    fn update(&mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) -> Vec<CompletedMeshUpload> {
        let _span = tracy_client::span!("MeshUploadQueue::update");
        let device = device_ctx.device();
        let timeline_semaphore = self.timeline_semaphore.as_ref().expect("MeshUploadQueue used after shutdown");
        let current_value = unsafe { device.get_semaphore_counter_value(timeline_semaphore.handle()) }
            .expect("failed to query mesh upload timeline");
        self.collect_completed(resource_ctx, device_ctx, current_value, DestroyReason::DeferredCleanup)
    }

    fn wait_all(&mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) -> Vec<CompletedMeshUpload> {
        let last_value = self.pending_uploads.back().map_or(0, |upload| upload.semaphore_value);
        if last_value != 0 {
            const WAIT_SEMAPHORE_TIMEOUT_NS: u64 = 30 * 1000 * 1000 * 1000;
            let timeline_semaphore = self.timeline_semaphore.as_ref().expect("MeshUploadQueue timeline missing");
            timeline_semaphore.wait_timeline(device_ctx, last_value, WAIT_SEMAPHORE_TIMEOUT_NS);
        }
        self.collect_completed(resource_ctx, device_ctx, last_value, DestroyReason::ImmediateRelease)
    }

    fn collect_completed(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        current_value: u64,
        reason: DestroyReason,
    ) -> Vec<CompletedMeshUpload> {
        let mut completed = Vec::new();
        let command_pool = self.command_pool.as_ref().expect("MeshUploadQueue command pool missing");
        while self.pending_uploads.front().is_some_and(|upload| current_value >= upload.semaphore_value) {
            let upload = self.pending_uploads.pop_front().unwrap();
            command_pool.free_command_buffers(device_ctx, vec![upload.command_buffer]);
            match upload.payload {
                SubmittedPayload::Geometry {
                    staging_buffers,
                    scratch_buffer,
                    geometries,
                    blas,
                } => {
                    completed.push(CompletedMeshUpload {
                        handle: upload.handle,
                        payload: CompletedPayload::Geometry { geometries, blas },
                        name: upload.name,
                    });
                    for staging_buffer in staging_buffers {
                        staging_buffer.destroy(resource_ctx, reason);
                    }
                    if let Some(scratch_buffer) = scratch_buffer {
                        scratch_buffer.destroy(resource_ctx, reason);
                    }
                }
                SubmittedPayload::BlasOnly { scratch_buffer, blas } => {
                    completed.push(CompletedMeshUpload {
                        handle: upload.handle,
                        payload: CompletedPayload::BlasOnly { blas },
                        name: upload.name,
                    });
                    scratch_buffer.destroy(resource_ctx, reason);
                }
            }
        }
        completed
    }

    fn shutdown(&mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        if self.destroyed {
            return;
        }
        let completed = self.wait_all(resource_ctx, device_ctx);
        let timeline_semaphore = self.timeline_semaphore.take().expect("MeshUploadQueue timeline missing");
        let mut command_pool = self.command_pool.take().expect("MeshUploadQueue command pool missing");
        for upload in completed {
            match upload.payload {
                CompletedPayload::Geometry { geometries, blas } => {
                    GpuMesh::destroy_resources(geometries, blas, resource_ctx, device_ctx, DestroyReason::Shutdown);
                }
                CompletedPayload::BlasOnly { blas } => {
                    blas.destroy(resource_ctx, device_ctx, DestroyReason::Shutdown);
                }
            }
        }
        timeline_semaphore.destroy(device_ctx);
        command_pool.destroy(device_ctx);
        self.destroyed = true;
    }

    fn create_vertex_stage_buffer(
        resource_ctx: GfxResourceCtx<'_>,
        vertex_count: usize,
        data: &SubmeshData,
        debug_name: impl AsRef<str>,
    ) -> GfxBuffer {
        let total_size = VertexLayoutSoA3D::buffer_size(vertex_count) as vk::DeviceSize;
        let stage_buffer = GfxBuffer::new_stage_buffer(resource_ctx, total_size, debug_name);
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
        stage_buffer.flush(resource_ctx, 0, total_size);
        stage_buffer
    }

    fn create_index_stage_buffer(
        resource_ctx: GfxResourceCtx<'_>,
        indices: &[u32],
        debug_name: impl AsRef<str>,
    ) -> GfxBuffer {
        let mut stage_buffer =
            GfxBuffer::new_stage_buffer(resource_ctx, size_of_val(indices) as vk::DeviceSize, debug_name);
        stage_buffer.transfer_data_by_mmap(resource_ctx, indices);
        stage_buffer
    }
}

impl Drop for MeshUploadQueue {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "MeshUploadQueue dropped without explicit shutdown");
    }
}

struct GpuMeshBlas {
    blas: GfxAcceleration,
    device_address: vk::DeviceAddress,
}

/// resolver 可见的 GPU-ready mesh 缓存。
///
/// 几何 buffer 常驻以供光栅化与高亮描边直接复用；`blas` 仅在激活模式声明 `tlas = true` 时按需构建。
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
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        reason: DestroyReason,
    ) {
        for geometry in geometries {
            geometry.destroy(resource_ctx, reason);
        }
        if let Some(blas) = blas {
            blas.destroy(resource_ctx, device_ctx, reason);
        }
    }

    fn destroy(self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>, reason: DestroyReason) {
        Self::destroy_resources(
            self.geometries,
            self.blas.map(|entry| entry.blas),
            resource_ctx,
            device_ctx,
            reason,
        );
    }
}

/// 渲染侧 mesh 资产上传与按需 BLAS 缓存。
pub struct GpuMeshStore {
    meshes: SecondaryMap<MeshAssetHandle, GpuMesh>,
    pending_geometry: HashSet<MeshAssetHandle>,
    pending_blas: HashSet<MeshAssetHandle>,
    retired_resources: Vec<RetiredMesh>,
    upload_queue: MeshUploadQueue,
    current_frame_id: u64,
}

impl GpuMeshStore {
    pub(crate) fn begin_frame(&mut self, current_frame_id: u64) {
        self.current_frame_id = current_frame_id;
    }

    pub fn new(device_ctx: GfxDeviceCtx<'_>, queue_ctx: GfxQueueCtx<'_>, current_frame_id: u64) -> Self {
        Self {
            meshes: SecondaryMap::new(),
            pending_geometry: HashSet::new(),
            pending_blas: HashSet::new(),
            retired_resources: Vec::new(),
            upload_queue: MeshUploadQueue::new(device_ctx, queue_ctx),
            current_frame_id,
        }
    }

    pub(super) fn submit_mesh(
        &mut self,
        handle: MeshAssetHandle,
        data: &MeshData,
        build_blas: bool,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
    ) {
        if let Some(mesh) = self.meshes.get(handle) {
            // 几何已驻留但当前模式需要 BLAS：直接引用设备地址补建 BLAS，零 CPU 顶点重传。
            if build_blas && mesh.blas.is_none() && !self.pending_blas.contains(&handle) {
                self.upload_queue.submit_blas_only_build(
                    resource_ctx,
                    device_ctx,
                    queue_ctx,
                    handle,
                    &mesh.geometries,
                    data.name.clone(),
                );
                self.pending_blas.insert(handle);
            }
            return;
        }
        if self.pending_geometry.contains(&handle) {
            return;
        }
        self.upload_queue.submit_mesh_upload(resource_ctx, device_ctx, queue_ctx, handle, data, build_blas);
        self.pending_geometry.insert(handle);
        if build_blas {
            self.pending_blas.insert(handle);
        }
    }

    /// 在 GPU idle 安全点（如从光追切回光栅时）释放全部 BLAS，保留常驻几何 buffer。
    pub(super) fn release_all_blas(
        &mut self,
        assets: &SlotMap<MeshAssetHandle, super::MeshRecord>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
    ) {
        let completed = self.upload_queue.wait_all(resource_ctx, device_ctx);
        for finished in completed {
            self.apply_completed(finished, assets, resource_ctx, device_ctx);
        }
        self.pending_blas.clear();
        let mut released_count = 0usize;
        for (_, mesh) in self.meshes.iter_mut() {
            if let Some(entry) = mesh.blas.take() {
                entry.blas.destroy(resource_ctx, device_ctx, DestroyReason::ImmediateRelease);
                released_count += 1;
            }
        }
        if released_count > 0 {
            log::info!("GpuMeshStore: released {released_count} mesh BLAS objects (geometry kept resident)");
        }
    }

    pub(super) fn poll(
        &mut self,
        assets: &SlotMap<MeshAssetHandle, super::MeshRecord>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
    ) {
        self.reclaim_retired_resources(resource_ctx, device_ctx);
        for finished in self.upload_queue.update(resource_ctx, device_ctx) {
            self.apply_completed(finished, assets, resource_ctx, device_ctx);
        }
    }

    fn apply_completed(
        &mut self,
        finished: CompletedMeshUpload,
        assets: &SlotMap<MeshAssetHandle, super::MeshRecord>,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
    ) {
        let handle = finished.handle;
        match finished.payload {
            CompletedPayload::Geometry { geometries, blas } => {
                self.pending_geometry.remove(&handle);
                if blas.is_some() {
                    self.pending_blas.remove(&handle);
                }
                let duplicate = self.meshes.contains_key(handle);
                if !assets.contains_key(handle) || duplicate {
                    if duplicate {
                        log::error!("GpuMeshStore: reject duplicate upload for immutable mesh {:?}", handle);
                    }
                    GpuMesh::destroy_resources(
                        geometries,
                        blas,
                        resource_ctx,
                        device_ctx,
                        DestroyReason::DeferredCleanup,
                    );
                    return;
                }
                let blas_entry = blas.map(|blas| {
                    let device_address = blas.device_address(device_ctx);
                    GpuMeshBlas { blas, device_address }
                });
                log::trace!(
                    "GpuMeshStore: mesh {:?} '{}' is GPU ready (blas={})",
                    handle,
                    finished.name,
                    blas_entry.is_some()
                );
                self.meshes.insert(
                    handle,
                    GpuMesh {
                        geometries,
                        blas: blas_entry,
                    },
                );
            }
            CompletedPayload::BlasOnly { blas } => {
                self.pending_blas.remove(&handle);
                let Some(mesh) = assets.contains_key(handle).then(|| self.meshes.get_mut(handle)).flatten() else {
                    blas.destroy(resource_ctx, device_ctx, DestroyReason::DeferredCleanup);
                    return;
                };
                if mesh.blas.is_some() {
                    blas.destroy(resource_ctx, device_ctx, DestroyReason::DeferredCleanup);
                    return;
                }
                let device_address = blas.device_address(device_ctx);
                log::trace!("GpuMeshStore: built BLAS for resident mesh {:?} addr={:#x}", handle, device_address);
                mesh.blas = Some(GpuMeshBlas { blas, device_address });
            }
        }
    }

    pub fn remove_meshes(&mut self, handles: &[MeshAssetHandle]) {
        for &handle in handles {
            let Some(mesh) = self.meshes.remove(handle) else {
                continue;
            };
            self.retired_resources.push(RetiredMesh {
                handle,
                mesh,
                retired_frame_id: self.current_frame_id,
            });
        }
    }

    pub(super) fn remove_stale_meshes(&mut self, assets: &SlotMap<MeshAssetHandle, super::MeshRecord>) -> bool {
        let stale_handles =
            self.meshes.keys().filter(|handle| !assets.contains_key(*handle)).collect::<Vec<_>>();
        if stale_handles.is_empty() {
            return false;
        }
        self.remove_meshes(&stale_handles);
        true
    }

    fn reclaim_retired_resources(&mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        let current_frame_id = self.current_frame_id;
        let fif_count = FrameLabel::COUNT as u64;
        let mut index = 0;
        while index < self.retired_resources.len() {
            if current_frame_id.saturating_sub(self.retired_resources[index].retired_frame_id) < fif_count {
                index += 1;
                continue;
            }
            let retired = self.retired_resources.swap_remove(index);
            retired.mesh.destroy(resource_ctx, device_ctx, DestroyReason::DeferredCleanup);
            log::debug!("GpuMeshStore: reclaimed mesh {:?} after FIF window", retired.handle);
        }
    }

    pub fn destroy(mut self, resource_ctx: GfxResourceCtx<'_>, device_ctx: GfxDeviceCtx<'_>) {
        self.upload_queue.shutdown(resource_ctx, device_ctx);
        for (_, mesh) in self.meshes.drain() {
            mesh.destroy(resource_ctx, device_ctx, DestroyReason::Shutdown);
        }
        for retired in self.retired_resources.drain(..) {
            retired.mesh.destroy(resource_ctx, device_ctx, DestroyReason::Shutdown);
        }
    }
}

impl GpuMeshStore {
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
}
