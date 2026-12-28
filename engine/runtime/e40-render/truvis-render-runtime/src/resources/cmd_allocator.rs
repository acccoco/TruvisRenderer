use ash::vk;

use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::commands::command_pool::GfxCommandPool;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::FrameLabel;

/// 命令缓冲分配器。
///
/// 每个 FIF slot 持有独立的 TRANSIENT pool；Runtime 等待该 slot 的 timeline 完成后
/// reset pool，保留已分配的 command handles 供重新录制。
pub struct CmdAllocator {
    graphics_command_pools: [GfxCommandPool; FrameLabel::COUNT],
    allocated_command_buffers: [Vec<GfxCommandBuffer>; FrameLabel::COUNT],
    destroyed: bool,
}

impl CmdAllocator {
    pub fn new(gfx: &Gfx) -> Self {
        let _span = tracy_client::span!("CmdAllocator::new");

        let graphics_command_pools = FrameLabel::ALL.map(|label| {
            GfxCommandPool::new(
                gfx,
                gfx.gfx_queue_family(),
                vk::CommandPoolCreateFlags::TRANSIENT,
                &format!("render_context_graphics_command_pool_{label}"),
            )
        });
        let allocated_command_buffers = FrameLabel::ALL.map(|_| Vec::new());

        Self {
            graphics_command_pools,
            allocated_command_buffers,
            destroyed: false,
        }
    }

    pub fn destroy(mut self, gfx: &Gfx) {
        if self.destroyed {
            return;
        }
        for frame_label in 0..FrameLabel::COUNT {
            let commands = std::mem::take(&mut self.allocated_command_buffers[frame_label]);
            if !commands.is_empty() {
                self.graphics_command_pools[frame_label].free_command_buffers(gfx, commands);
            }
            self.graphics_command_pools[frame_label].destroy(gfx);
        }
        self.destroyed = true;
    }

    /// 分配属于指定 FIF slot 的 command 别名；可在该 slot 后续安全复用时重新录制。
    pub fn alloc_command_buffer(&mut self, gfx: &Gfx, frame_label: FrameLabel, debug_name: &str) -> GfxCommandBuffer {
        let name = format!("[{frame_label}]{debug_name}");
        let cmd = GfxCommandBuffer::new(gfx, &self.graphics_command_pools[*frame_label], &name);
        self.allocated_command_buffers[*frame_label].push(cmd.clone());
        cmd
    }

    /// 调用前必须等待该 FIF slot 的 GPU 使用完成；保留 handle，只重置录制状态。
    pub fn reset_frame_commands(&mut self, gfx: &Gfx, frame_label: FrameLabel) {
        let _span = tracy_client::span!("reset_frame_commands");
        self.graphics_command_pools[*frame_label].reset_command_pool(gfx);
    }
}

impl Drop for CmdAllocator {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "CmdAllocator dropped without explicit destroy");
    }
}
