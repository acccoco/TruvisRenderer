use ash::vk;

use truvis_gfx::gfx::{GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::lifecycle::DestroyReason;

/// SHARC world-space radiance cache 的持久 GPU buffer 集合（不随 FIF / resize 轮转）。
pub struct SharcTargets {
    hash_entries: GfxBuffer,
    accumulation: GfxBuffer,
    resolved: GfxBuffer,
    resolve_hash_entries: GfxBuffer,
    resolve_history: GfxBuffer,
    capacity: u32,
    destroyed: bool,
}

impl SharcTargets {
    pub const CAPACITY: u32 = 1 << 22;
    const HASH_ENTRY_SIZE: vk::DeviceSize = 8;
    const VOXEL_DATA_SIZE: vk::DeviceSize = 16;

    pub fn new(resource_ctx: GfxResourceCtx<'_>, immediate_ctx: GfxImmediateCtx<'_>) -> Self {
        let capacity = Self::CAPACITY;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
        let descriptions = [
            (Self::HASH_ENTRY_SIZE, "sharc-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-accumulation"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolved"),
            (Self::HASH_ENTRY_SIZE, "sharc-resolve-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolve-history"),
        ];
        let [
            hash_entries,
            accumulation,
            resolved,
            resolve_hash_entries,
            resolve_history,
        ] = descriptions.map(|(element_size, name)| {
            GfxBuffer::new(resource_ctx, capacity as vk::DeviceSize * element_size, usage, None, false, name)
        });
        let mut targets = Self {
            hash_entries,
            accumulation,
            resolved,
            resolve_hash_entries,
            resolve_history,
            capacity,
            destroyed: false,
        };
        targets.clear_all(immediate_ctx);
        targets
    }

    pub fn clear_all(&mut self, immediate_ctx: GfxImmediateCtx<'_>) {
        immediate_ctx.one_time_exec(
            |cmd| {
                cmd.cmd_fill_buffer(self.hash_entries.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(self.accumulation.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(self.resolved.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
            },
            "sharc-clear-buffers",
        );
    }

    pub fn destroy(&mut self, resource_ctx: GfxResourceCtx<'_>, reason: DestroyReason) {
        if self.destroyed {
            return;
        }
        for buffer in [
            &mut self.hash_entries,
            &mut self.accumulation,
            &mut self.resolved,
            &mut self.resolve_hash_entries,
            &mut self.resolve_history,
        ] {
            buffer.destroy_mut(resource_ctx, reason);
        }
        self.destroyed = true;
    }

    #[inline]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    #[inline]
    pub fn hash_entries_buffer(&self) -> vk::Buffer {
        self.hash_entries.vk_buffer()
    }

    #[inline]
    pub fn accumulation_buffer(&self) -> vk::Buffer {
        self.accumulation.vk_buffer()
    }

    #[inline]
    pub fn resolved_buffer(&self) -> vk::Buffer {
        self.resolved.vk_buffer()
    }

    pub fn resolve_hash_entries_buffer(&self) -> vk::Buffer {
        self.resolve_hash_entries.vk_buffer()
    }

    pub fn resolve_history_buffer(&self) -> vk::Buffer {
        self.resolve_history.vk_buffer()
    }
}

impl Drop for SharcTargets {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "SharcTargets dropped without explicit destroy");
    }
}
