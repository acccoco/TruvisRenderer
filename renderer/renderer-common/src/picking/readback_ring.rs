use std::mem::size_of;

use ash::vk;

use renderer_kit::picking::{CompletedPick, PickHit, PickQuery, PickQueryId, PickResult};
use truvis_gfx::commands::barrier::GfxBufferBarrier;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::GfxResourceCtx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::picking::{
    INVALID_INDEX, PickQueryGpu, RawPickHit,
};
use truvis_world::GameWorld;

/// 单帧最大并发拾取查询数（左键点选 + Pivot + DragPan + WheelZoom 最多 4 条，留 2 倍余量）。
pub const MAX_PICK_QUERIES_PER_FRAME: usize = 8;

struct PendingPickBatch {
    frame_id: u64,
    query_ids: Vec<PickQueryId>,
}

struct PickReadbackSlot {
    query_buffer: GfxStructuredBuffer<PickQueryGpu>,
    raw_hit_buffer: GfxStructuredBuffer<RawPickHit>,
    readback_buffer: GfxStructuredBuffer<RawPickHit>,
    pending: Option<PendingPickBatch>,
}

impl PickReadbackSlot {
    fn new(resource_ctx: GfxResourceCtx<'_>, label: FrameLabel, debug_prefix: &str) -> Self {
        Self {
            query_buffer: GfxStructuredBuffer::new(
                resource_ctx,
                format!("{debug_prefix}-queries-{label}"),
                MAX_PICK_QUERIES_PER_FRAME,
                vk::BufferUsageFlags::STORAGE_BUFFER,
                true,
            ),
            raw_hit_buffer: GfxStructuredBuffer::new(
                resource_ctx,
                format!("{debug_prefix}-raw-hits-{label}"),
                MAX_PICK_QUERIES_PER_FRAME,
                vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC,
                false,
            ),
            readback_buffer: GfxStructuredBuffer::new_readback_buffer(
                resource_ctx,
                MAX_PICK_QUERIES_PER_FRAME,
                format!("{debug_prefix}-readback-{label}"),
            ),
            pending: None,
        }
    }

    fn destroy(&mut self, resource_ctx: GfxResourceCtx<'_>) {
        self.query_buffer.destroy_mut(resource_ctx, DestroyReason::Shutdown);
        self.raw_hit_buffer.destroy_mut(resource_ctx, DestroyReason::Shutdown);
        self.readback_buffer.destroy_mut(resource_ctx, DestroyReason::Shutdown);
        self.pending = None;
    }
}

/// 按 FIF 轮转的零阻塞异步拾取回读环。
///
/// 查询在 `prepare_world` 上传到当前 FIF 槽位，在 RenderGraph 内完成计算并拷贝到
/// host-cached readback buffer，随后在 `completed_frame_id >= submitted_frame_id` 时零阻塞读回。
pub struct PickReadbackRing {
    slots: [PickReadbackSlot; FrameLabel::COUNT],
    queued_queries: Vec<PickQuery>,
    queued_frame_id: u64,
    active_batch: Option<(FrameLabel, u32)>,
    immediate_misses: Vec<CompletedPick>,
    destroyed: bool,
}

impl PickReadbackRing {
    pub fn new(resource_ctx: GfxResourceCtx<'_>, debug_prefix: &str) -> Self {
        Self {
            slots: FrameLabel::ALL.map(|label| PickReadbackSlot::new(resource_ctx, label, debug_prefix)),
            queued_queries: Vec::new(),
            queued_frame_id: 0,
            active_batch: None,
            immediate_misses: Vec::new(),
            destroyed: false,
        }
    }

    /// 在 `update` 阶段暂存本帧待执行的拾取请求。
    pub fn queue_queries(&mut self, frame_id: u64, queries: &[PickQuery]) {
        self.queued_frame_id = frame_id;
        self.queued_queries.clear();
        let take_count = queries.len().min(MAX_PICK_QUERIES_PER_FRAME);
        if queries.len() > MAX_PICK_QUERIES_PER_FRAME {
            log::warn!(
                "PickReadbackRing: truncating {} queries to slot capacity {}",
                queries.len(),
                MAX_PICK_QUERIES_PER_FRAME
            );
            for dropped in &queries[MAX_PICK_QUERIES_PER_FRAME..] {
                self.immediate_misses.push(CompletedPick {
                    id: dropped.id,
                    result: PickResult::Miss,
                });
            }
        }
        self.queued_queries.extend_from_slice(&queries[..take_count]);
    }

    /// 在 `prepare_world` 阶段将本帧查询写入当前 FIF 槽位（调用方已越过 FIF timeline wait）。
    pub fn upload_pending(&mut self, resource_ctx: GfxResourceCtx<'_>, frame_label: FrameLabel) {
        self.active_batch = None;
        if self.queued_queries.is_empty() {
            return;
        }
        let slot = &mut self.slots[*frame_label];
        if let Some(stale) = slot.pending.take() {
            // 该槽位已跨过 FIF 安全点，正常应已在 harvest() 回收；兜底以 Miss 交付避免悬挂。
            for id in stale.query_ids {
                self.immediate_misses.push(CompletedPick {
                    id,
                    result: PickResult::Miss,
                });
            }
        }

        let count = self.queued_queries.len();
        let dst = &mut slot.query_buffer.mapped_slice()[..count];
        let mut query_ids = Vec::with_capacity(count);
        for (out, query) in dst.iter_mut().zip(self.queued_queries.iter()) {
            *out = PickQueryGpu {
                origin_ws: query.ray.origin_ws.into(),
                t_min: query.ray.t_min,
                direction_ws: query.ray.direction_ws.into(),
                t_max: query.ray.t_max,
                uv_norm: glam::vec2(query.uv_norm[0], query.uv_norm[1]).into(),
                _padding_0: 0.0,
                _padding_1: 0.0,
            };
            query_ids.push(query.id);
        }
        slot.query_buffer.flush(resource_ctx, 0, (count * size_of::<PickQueryGpu>()) as vk::DeviceSize);
        slot.pending = Some(PendingPickBatch {
            frame_id: self.queued_frame_id,
            query_ids,
        });
        self.active_batch = Some((frame_label, count as u32));
        self.queued_queries.clear();
    }

    #[inline]
    pub fn active_batch(&self) -> Option<(FrameLabel, u32)> {
        self.active_batch
    }

    #[inline]
    pub fn query_buffer(&self, frame_label: FrameLabel) -> vk::Buffer {
        self.slots[*frame_label].query_buffer.vk_buffer()
    }

    #[inline]
    pub fn raw_hit_buffer(&self, frame_label: FrameLabel) -> vk::Buffer {
        self.slots[*frame_label].raw_hit_buffer.vk_buffer()
    }

    /// 在 compute pick dispatch 之前确保 CPU 写入的 query buffer 对 shader 读取可见。
    pub fn record_pre_dispatch_barrier(&self, cmd: &GfxCommandBuffer, frame_label: FrameLabel, query_count: u32) {
        let slot = &self.slots[*frame_label];
        let query_bytes = (query_count as usize * size_of::<PickQueryGpu>()) as vk::DeviceSize;
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::new()
                .buffer(slot.query_buffer.vk_buffer(), 0, query_bytes)
                .src_mask(vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_WRITE)
                .dst_mask(vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_READ)],
        );
    }

    /// 在 compute pick dispatch 之后录制结果回读拷贝与 host 可见性屏障。
    pub fn record_copy_to_readback(&self, cmd: &GfxCommandBuffer, frame_label: FrameLabel, query_count: u32) {
        let slot = &self.slots[*frame_label];
        let copy_bytes = (query_count as usize * size_of::<RawPickHit>()) as vk::DeviceSize;
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::new()
                .buffer(slot.raw_hit_buffer.vk_buffer(), 0, copy_bytes)
                .src_mask(vk::PipelineStageFlags2::COMPUTE_SHADER, vk::AccessFlags2::SHADER_WRITE)
                .dst_mask(vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_READ)],
        );
        cmd.cmd_copy_buffer(
            &slot.raw_hit_buffer,
            &slot.readback_buffer,
            &[vk::BufferCopy {
                size: copy_bytes,
                ..Default::default()
            }],
        );
        cmd.buffer_memory_barrier(
            vk::DependencyFlags::empty(),
            &[GfxBufferBarrier::new()
                .buffer(slot.readback_buffer.vk_buffer(), 0, copy_bytes)
                .src_mask(vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE)
                .dst_mask(vk::PipelineStageFlags2::HOST, vk::AccessFlags2::HOST_READ)],
        );
    }

    /// 若本帧未实际调度拾取 pass（如无 TLAS 清屏），立即将当前批次转成 Miss 交付。
    pub fn finish_submitted(&mut self, pass_executed: bool) {
        let Some((frame_label, _)) = self.active_batch.take() else {
            return;
        };
        if pass_executed {
            return;
        }
        if let Some(batch) = self.slots[*frame_label].pending.take() {
            for id in batch.query_ids {
                self.immediate_misses.push(CompletedPick {
                    id,
                    result: PickResult::Miss,
                });
            }
        }
    }

    /// 零阻塞回收所有已完成 GPU 帧的拾取结果，并按 `GameWorld` + `BaseSceneView` 校验句柄有效性。
    pub fn harvest(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick> {
        let mut results = std::mem::take(&mut self.immediate_misses);
        for slot in &mut self.slots {
            let Some(pending) = slot.pending.as_ref() else {
                continue;
            };
            if pending.frame_id > completed_frame_id {
                continue;
            }
            let pending = slot.pending.take().unwrap();
            let count = pending.query_ids.len();
            let read_bytes = (count * size_of::<RawPickHit>()) as vk::DeviceSize;
            slot.readback_buffer.invalidate(resource_ctx, 0, read_bytes);
            let raw_hits = &slot.readback_buffer.mapped_slice_ref()[..count];

            for (id, raw) in pending.query_ids.into_iter().zip(raw_hits.iter()) {
                let result = Self::resolve_raw_hit(raw, world, base_scene);
                results.push(CompletedPick { id, result });
            }
        }
        results
    }

    fn resolve_raw_hit(raw: &RawPickHit, world: &GameWorld, base_scene: &BaseSceneView<'_>) -> PickResult {
        if raw.hit == 0 {
            return PickResult::Miss;
        }
        let Some(record) = base_scene.instance_record(raw.instance_slot) else {
            return PickResult::Miss;
        };
        // 校验异步间隔帧内对象是否已被删除或替换网格。
        let Some(binding) = world.mesh_binding(record.node) else {
            return PickResult::Miss;
        };
        if binding.mesh != record.mesh {
            return PickResult::Miss;
        }
        let Some(&material) = record.materials.get(raw.submesh_index as usize) else {
            return PickResult::Miss;
        };
        PickResult::Hit(PickHit {
            node: record.node,
            mesh: record.mesh,
            material,
            submesh_index: raw.submesh_index,
            primitive_index: (raw.primitive_index != INVALID_INDEX).then_some(raw.primitive_index),
            position_ws: glam::vec3(raw.position_ws.x, raw.position_ws.y, raw.position_ws.z),
            normal_ws: glam::vec3(raw.normal_ws.x, raw.normal_ws.y, raw.normal_ws.z),
            uv: (raw.has_uv != 0).then(|| glam::vec2(raw.uv.x, raw.uv.y)),
            hit_t: raw.hit_t,
        })
    }

    pub fn destroy(&mut self, resource_ctx: GfxResourceCtx<'_>) {
        if self.destroyed {
            return;
        }
        for slot in &mut self.slots {
            slot.destroy(resource_ctx);
        }
        self.queued_queries.clear();
        self.active_batch = None;
        self.immediate_misses.clear();
        self.destroyed = true;
    }
}

impl Drop for PickReadbackRing {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "PickReadbackRing dropped without explicit destroy");
    }
}
