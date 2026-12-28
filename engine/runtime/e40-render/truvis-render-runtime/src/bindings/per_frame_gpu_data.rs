use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;

/// 每个 FIF slot 一份的 `PerFrameData` UBO owner。
pub struct PerFrameGpuData {
    buffers: [GfxStructuredBuffer<gpu::engine::frame::PerFrameData>; FrameLabel::COUNT],
}

impl PerFrameGpuData {
    pub fn new(gfx: &Gfx) -> Self {
        Self {
            buffers: FrameLabel::ALL
                .map(|label| GfxStructuredBuffer::new_ubo(gfx, 1, format!("per-frame-data-buffer-{label}"))),
        }
    }

    pub fn destroy(mut self, gfx: &Gfx) {
        for buffer in &mut self.buffers {
            buffer.destroy_mut(gfx, DestroyReason::Shutdown);
        }
    }

    #[inline]
    pub fn buffer(&self, frame_label: FrameLabel) -> &GfxStructuredBuffer<gpu::engine::frame::PerFrameData> {
        &self.buffers[*frame_label]
    }

    #[inline]
    pub fn write(&self, frame_label: FrameLabel, cmd: &GfxCommandBuffer, data: gpu::engine::frame::PerFrameData) {
        cmd.cmd_update_buffer(self.buffer(frame_label).vk_buffer(), 0, BytesConvert::bytes_of(&data));
    }
}
