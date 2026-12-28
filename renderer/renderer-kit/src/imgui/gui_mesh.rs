use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::index_buffer::GfxIndexBuffer;
use truvis_gfx::resources::special_buffers::vertex_buffer::GfxVertexBuffer;
use truvis_render_graph::FrameLabel;

use super::gui_vertex_layout::ImGuiVertexLayoutAoS;

pub(super) struct GuiMesh {
    pub(super) vertex_buffer: GfxVertexBuffer<ImGuiVertexLayoutAoS>,
    vertex_count: usize,
    pub(super) index_buffer: GfxIndexBuffer<imgui::DrawIdx>,
    index_count: usize,
    frame_label: FrameLabel,
}

impl GuiMesh {
    pub(super) fn new(gfx: &Gfx, frame_label: FrameLabel) -> Self {
        let vertex_count = 64 * 1024 / size_of::<imgui::DrawVert>();
        let index_count = 96 * 1024 / size_of::<imgui::DrawIdx>();
        Self {
            vertex_count,
            index_count,
            vertex_buffer: GfxVertexBuffer::<ImGuiVertexLayoutAoS>::new(
                gfx,
                vertex_count,
                true,
                format!("imgui-vertex-{frame_label}"),
            ),
            index_buffer: GfxIndexBuffer::<imgui::DrawIdx>::new(gfx, index_count, true, format!("imgui-index-{frame_label}")),
            frame_label,
        }
    }

    pub(super) fn grow_if_needed(&mut self, gfx: &Gfx, draw_data: &imgui::DrawData) {
        if (draw_data.total_vtx_count as usize) > self.vertex_count {
            self.vertex_count = (draw_data.total_vtx_count as usize).next_power_of_two();
            self.vertex_buffer.destroy_mut(gfx, DestroyReason::ImmediateRelease);
            self.vertex_buffer = GfxVertexBuffer::<ImGuiVertexLayoutAoS>::new(
                gfx,
                self.vertex_count,
                true,
                format!("imgui-vertex-{}", self.frame_label),
            );
        }

        if (draw_data.total_idx_count as usize) > self.index_count {
            self.index_count = (draw_data.total_idx_count as usize).next_power_of_two();
            self.index_buffer.destroy_mut(gfx, DestroyReason::ImmediateRelease);
            self.index_buffer = GfxIndexBuffer::<imgui::DrawIdx>::new(
                gfx,
                self.index_count,
                true,
                format!("imgui-index-{}", self.frame_label),
            );
        }
    }

    pub(super) fn fill_vertex_buffer(&mut self, gfx: &Gfx, draw_data: &imgui::DrawData) {
        let mut vertices = Vec::with_capacity(draw_data.total_vtx_count as usize);
        for draw_list in draw_data.draw_lists() {
            vertices.extend_from_slice(draw_list.vtx_buffer());
        }
        const {
            assert!(size_of::<imgui::DrawVert>() == 20);
            assert!(std::mem::offset_of!(imgui::DrawVert, pos) == 0);
            assert!(std::mem::offset_of!(imgui::DrawVert, uv) == 8);
            assert!(std::mem::offset_of!(imgui::DrawVert, col) == 16);
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast::<u8>(), size_of_val(vertices.as_slice())) };
        self.vertex_buffer.transfer_data_by_mmap(gfx, bytes);
    }

    pub(super) fn fill_index_buffer(&mut self, gfx: &Gfx, draw_data: &imgui::DrawData) {
        let mut indices = Vec::with_capacity(draw_data.total_idx_count as usize);
        for draw_list in draw_data.draw_lists() {
            indices.extend_from_slice(draw_list.idx_buffer());
        }
        self.index_buffer.transfer_data_by_mmap(gfx, &indices);
    }

    pub(super) fn destroy_mut(&mut self, gfx: &Gfx) {
        self.vertex_buffer.destroy_mut(gfx, DestroyReason::Shutdown);
        self.index_buffer.destroy_mut(gfx, DestroyReason::Shutdown);
    }
}
