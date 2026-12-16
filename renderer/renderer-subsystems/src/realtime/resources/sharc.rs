use ash::vk;

use truvis_gfx::{
    gfx::{GfxImmediateCtx, GfxResourceCtx},
    resources::{buffer::GfxBuffer, lifecycle::DestroyReason},
};

/// SHARC world-space radiance cache 的持久 GPU buffer 集合。
///
/// SHARC 缓存是世界空间持久结构，**不随 FIF frame label 或 render extent 轮转**：buffer 单实例存在、
/// 跨帧累积，时间稳定性与淘汰由 SHARC 内部的 `accumulatedFrameNum` / `staleFrameNum` 控制。owner 只负责
/// 创建、整表清零（初始化 / 场景重载 reset）与销毁；Update→Snapshot→Resolve→Query 的 buffer 同步由 RT pass 用
/// buffer barrier 显式保证，不进入只跟踪 image 的 RenderGraph。
///
/// 这些 buffer 的元素布局（uint64 hash key、fp16 voxel radiance）只在 shader 侧有意义，CPU 不读写单个元素，
/// 因此用裸 `GfxBuffer` 按字节大小创建，不引入 Rust 镜像结构体。
pub struct SharcTargets
{
    /// hash entry buffer：每 entry 一个 uint64 spatial hash key（`HASH_GRID_INVALID_HASH_KEY = 0`）。
    hash_entries: GfxBuffer,
    /// accumulation buffer：每 entry 一个 `SharcAccumulationData`(uint4)，存本帧原子累积 radiance + sample 数。
    accumulation: GfxBuffer,
    /// resolved buffer：每 entry 一个 `SharcPackedData`(16B)，存跨帧累积 radiance(fp16) + 帧/stale 元数据。
    resolved: GfxBuffer,
    /// Resolve 的只读来源；每次 Update 后完整覆盖，避免跨槽读取与淘汰竞争。
    resolve_hash_entries: GfxBuffer,
    resolve_history: GfxBuffer,
    /// voxel 数量（hash map 容量）。push constant 会把它传给 shader 做取模与 resolve 边界判断。
    capacity: u32,
    destroyed: bool,
}

impl SharcTargets
{
    /// 缓存 voxel 数量。SHARC 推荐 `2^22` 作为多数场景基线；2 的幂可降低 hash 取模成本。
    pub const CAPACITY: u32 = 1 << 22;
    /// hash entry 字节数（uint64），与 shader `hashEntriesBuffer` 元素一致。
    const HASH_ENTRY_SIZE: vk::DeviceSize = 8;
    /// accumulation / resolved 元素字节数（均 16B），与 shader voxel data 元素一致。
    const VOXEL_DATA_SIZE: vk::DeviceSize = 16;

    /// STORAGE_BUFFER 供 RT/Resolve 读写，TRANSFER_DST 供 `cmd_fill_buffer` 清零；
    /// 通过独立 regular descriptor set 绑定，不需要 SHADER_DEVICE_ADDRESS。
    pub fn new(resource_ctx: GfxResourceCtx<'_>, immediate_ctx: GfxImmediateCtx<'_>) -> Self
    {
        let capacity = Self::CAPACITY;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
        let descriptions = [
            (Self::HASH_ENTRY_SIZE, "sharc-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-accumulation"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolved"),
            (Self::HASH_ENTRY_SIZE, "sharc-resolve-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolve-history"),
        ];
        let buffers = descriptions.map(|(element_size, name)| {
            GfxBuffer::new(resource_ctx, capacity as vk::DeviceSize * element_size, usage, None, false, name)
        });
        let [
            hash_entries,
            accumulation,
            resolved,
            resolve_hash_entries,
            resolve_history,
        ] = buffers;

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

    /// 初始化时整表清零；后续语义 reset 由 RT pass 在本帧命令中录制 fill 与依赖。
    /// resize 不清理世界空间 cache，因为它与 render extent 无关。
    /// 三个 cache buffer 必须全部清 0：hash key 0 表示空槽，voxel 数据 0 表示无样本。
    /// 两个快照 buffer 不必清零；每次 Resolve 前由 Snapshot 全量覆盖，包括空槽。
    pub fn clear_all(&mut self, immediate_ctx: GfxImmediateCtx<'_>)
    {
        immediate_ctx.one_time_exec(
            |cmd| {
                cmd.cmd_fill_buffer(self.hash_entries.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(self.accumulation.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(self.resolved.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
            },
            "sharc-clear-buffers",
        );
    }

    pub fn destroy(&mut self, resource_ctx: GfxResourceCtx<'_>, reason: DestroyReason)
    {
        if self.destroyed {
            return;
        }
        // 仅在调用方已等待 GPU 后进入；叶子先释放再记录日志，不能因日志跳过后续 buffer。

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
    pub fn capacity(&self) -> u32
    {
        self.capacity
    }

    #[inline]
    pub fn hash_entries_buffer(&self) -> vk::Buffer
    {
        self.hash_entries.vk_buffer()
    }

    #[inline]
    pub fn accumulation_buffer(&self) -> vk::Buffer
    {
        self.accumulation.vk_buffer()
    }

    #[inline]
    pub fn resolved_buffer(&self) -> vk::Buffer
    {
        self.resolved.vk_buffer()
    }

    pub fn resolve_hash_entries_buffer(&self) -> vk::Buffer
    {
        self.resolve_hash_entries.vk_buffer()
    }

    pub fn resolve_history_buffer(&self) -> vk::Buffer
    {
        self.resolve_history.vk_buffer()
    }
}

impl Drop for SharcTargets
{
    fn drop(&mut self)
    {
        debug_assert!(self.destroyed, "SharcTargets dropped without explicit destroy");
    }
}
