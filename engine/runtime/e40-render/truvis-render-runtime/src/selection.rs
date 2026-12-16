//! GameWorld 语义的选择渲染接口。
//!
//! 本模块只暴露 CPU `GameWorld` 层可以理解的选择描述：`NodeHandle + submesh_index`。
//! GPU instance slot、draw cache 和 ready gate 都留在 runtime 内部解析，避免 Renderer 或 pass
//! 依赖 RenderWorld 的私有数据结构。

use truvis_asset::handle::MeshAssetHandle;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_world::guid_new_type::NodeHandle;

/// CPU `GameWorld` 语义下的单个 submesh 选择。
///
/// mesh 是选中时的绑定快照，换 Mesh 后即使新槽位序号仍有效也不能沿用旧选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldSubmeshSelection {
    pub node: NodeHandle,
    pub mesh: MeshAssetHandle,
    pub submesh_index: u32,
}

/// 选中 submesh 的只读光栅化录制接口。
///
/// 该 trait 由 runtime 私有 `RenderWorld` 实现，Renderer/pass 只能提交 `WorldSubmeshSelection`。
/// frame_label 必须来自本次 prepare 对应的当前帧上下文；此接口不查询旧 FIF 的历史快照。
/// pending、已删除、未 GPU-ready、slot 快照过期或 submesh 越界都会返回 `false` 并跳过绘制，
/// 调用方不得把 `false` 当作错误处理。
pub trait WorldSubmeshRasterView {
    fn draw_selected_submesh_raster(
        &self,
        frame_label: FrameLabel,
        cmd: &GfxCommandBuffer,
        selection: WorldSubmeshSelection,
        before_draw: &mut dyn FnMut(u32, u32),
    ) -> bool;
}
