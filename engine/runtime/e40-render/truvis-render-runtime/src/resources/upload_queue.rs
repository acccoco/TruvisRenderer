//! 共享的 timeline 异步 GPU 上传队列封装。
//!
//! 纹理/天空分布（transfer queue）与网格/BLAS（graphics queue）复用同一套
//! command pool + timeline semaphore + FIFO pending 生命周期管理。

use std::collections::VecDeque;

use ash::vk;

use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::commands::command_pool::GfxCommandPool;
use truvis_gfx::commands::command_queue::{GfxCommandQueue, GfxQueueFamily};
use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::commands::submit_info::GfxSubmitInfo;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;

struct PendingEntry<T> {
    semaphore_value: u64,
    command_buffer: GfxCommandBuffer,
    payload: T,
}

/// 绑定到单一 Vulkan queue family 的 timeline 异步上传队列。
pub(crate) struct TimelineUploadQueue<T> {
    command_pool: Option<GfxCommandPool>,
    timeline_semaphore: Option<GfxSemaphore>,
    next_timeline_value: u64,
    completed_timeline_value: u64,
    pending: VecDeque<PendingEntry<T>>,
    destroyed: bool,
}

impl<T> TimelineUploadQueue<T> {
    pub(crate) fn new(gfx: &Gfx, queue_family: GfxQueueFamily, debug_prefix: &str) -> Self {
        let command_pool = GfxCommandPool::new(
            gfx,
            queue_family,
            vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER,
            &format!("{debug_prefix}Pool"),
        );
        let timeline_semaphore = GfxSemaphore::new_timeline(gfx, 0, &format!("{debug_prefix}Timeline"));

        Self {
            command_pool: Some(command_pool),
            timeline_semaphore: Some(timeline_semaphore),
            next_timeline_value: 1,
            completed_timeline_value: 0,
            pending: VecDeque::new(),
            destroyed: false,
        }
    }

    /// 预留 pending 容量并检查 timeline 溢出；先于 native 分配执行。
    pub(crate) fn prepare_submission(&mut self) -> anyhow::Result<u64> {
        anyhow::ensure!(!self.destroyed, "upload queue used after shutdown");
        let target_value = self.next_timeline_value;
        let _next_value = target_value
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("upload timeline exhausted"))?;
        self.pending.try_reserve(1)?;
        Ok(target_value)
    }

    /// 分配并开始录制一个新的 one-time command buffer。
    pub(crate) fn alloc_command_buffer(&self, gfx: &Gfx, debug_name: &str) -> GfxCommandBuffer {
        let pool = self.command_pool.as_ref().expect("upload queue command pool missing");
        GfxCommandBuffer::new(gfx, pool, debug_name)
    }

    /// 提交已录制完毕的命令缓冲并绑定 timeline signal。
    pub(crate) fn submit(
        &mut self,
        queue: &GfxCommandQueue,
        target_value: u64,
        command_buffer: GfxCommandBuffer,
        payload: T,
    ) {
        let timeline_semaphore = self.timeline_semaphore.as_ref().expect("upload queue timeline missing");
        let submit_info = GfxSubmitInfo::new(std::slice::from_ref(&command_buffer)).signal(
            timeline_semaphore,
            vk::PipelineStageFlags2::ALL_COMMANDS,
            Some(target_value),
        );
        self.pending.push_back(PendingEntry {
            semaphore_value: target_value,
            command_buffer,
            payload,
        });
        self.next_timeline_value = target_value + 1;
        queue.submit(vec![submit_info], None);
    }

    /// 非阻塞轮询已完成条目，回收 command buffer 并把 payload 交给调用方处理。
    pub(crate) fn poll(&mut self, gfx: &Gfx) -> Vec<T> {
        let timeline_semaphore = self.timeline_semaphore.as_ref().expect("upload queue used after shutdown");
        let current_value = unsafe { gfx.gfx_device().get_semaphore_counter_value(timeline_semaphore.handle()) }
            .expect("failed to query upload timeline");
        self.collect_completed(gfx, current_value)
    }

    /// 等待所有在飞提交完成并取回全部 payload。
    pub(crate) fn wait_all(&mut self, gfx: &Gfx) -> Vec<T> {
        let last_value = self.pending.back().map_or(0, |entry| entry.semaphore_value);
        if last_value != 0 {
            const WAIT_SEMAPHORE_TIMEOUT_NS: u64 = 30 * 1000 * 1000 * 1000;
            let timeline_semaphore = self.timeline_semaphore.as_ref().expect("upload queue timeline missing");
            timeline_semaphore.wait_timeline(gfx, last_value, WAIT_SEMAPHORE_TIMEOUT_NS);
        }
        self.collect_completed(gfx, last_value)
    }

    /// 返回最近已确认完成、供跨队列消费等待的 timeline 依赖。
    pub(crate) fn completed_wait(&self) -> Option<(vk::Semaphore, u64)> {
        assert!(!self.destroyed, "upload queue cannot provide a graphics dependency");
        (self.completed_timeline_value != 0).then(|| {
            (
                self.timeline_semaphore.as_ref().expect("upload queue timeline missing").handle(),
                self.completed_timeline_value,
            )
        })
    }

    /// 等待全部在飞工作结束，交由调用方销毁 payload 内 GPU 资源后释放 pool 与 semaphore。
    pub(crate) fn shutdown(&mut self, gfx: &Gfx, mut destroy_payload: impl FnMut(T, DestroyReason)) {
        if self.destroyed {
            return;
        }
        let completed = self.wait_all(gfx);
        for payload in completed {
            destroy_payload(payload, DestroyReason::Shutdown);
        }
        let timeline_semaphore = self.timeline_semaphore.take().expect("upload queue timeline missing");
        let mut command_pool = self.command_pool.take().expect("upload queue command pool missing");
        timeline_semaphore.destroy(gfx);
        command_pool.destroy(gfx);
        self.destroyed = true;
    }

    fn collect_completed(&mut self, gfx: &Gfx, current_value: u64) -> Vec<T> {
        let mut completed = Vec::new();
        let command_pool = self.command_pool.as_ref().expect("upload queue command pool missing");
        while self.pending.front().is_some_and(|entry| current_value >= entry.semaphore_value) {
            let entry = self.pending.pop_front().unwrap();
            self.completed_timeline_value = entry.semaphore_value;
            command_pool.free_command_buffers(gfx, vec![entry.command_buffer]);
            completed.push(entry.payload);
        }
        completed
    }
}

impl<T> Drop for TimelineUploadQueue<T> {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "TimelineUploadQueue dropped without explicit shutdown");
    }
}
