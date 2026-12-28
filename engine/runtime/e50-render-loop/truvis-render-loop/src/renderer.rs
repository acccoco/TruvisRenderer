//! 渲染线程和 `RenderLoop` 帧骨架使用的 Renderer 契约。

use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{
    BaseCapabilities, GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderInitCtx, RenderPrepareCtx,
    RenderReconfigureCtx, RenderUpdateCtx,
};

use crate::input_event::InputEvent;

/// 由 `RenderLoop` 驱动的顶层渲染业务契约。
pub trait Renderer {
    /// 是否在创建 Vulkan `Gfx` 时初始化 Streamline runtime（sample renderer 默认关闭）。
    fn requires_streamline(&self) -> bool {
        false
    }

    /// 初始启动所需的底座场景能力；sample renderer 默认返回 `BaseCapabilities::NONE`。
    fn initial_base_capabilities(&self) -> BaseCapabilities {
        BaseCapabilities::NONE
    }

    /// 是否有待在帧间 GPU idle 安全点执行的模式切换/底座重配请求。
    fn has_pending_reconfigure(&self) -> bool {
        false
    }

    /// 在帧间 GPU idle 安全点执行模式切换（旧模式销毁 -> 底座重配 -> 新模式创建）。
    fn reconfigure(&mut self, _ctx: &mut RenderReconfigureCtx<'_>) {}

    fn init(&mut self, ctx: &mut RenderInitCtx<'_>);

    fn on_input(&mut self, events: &[InputEvent]);

    fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>);

    fn render_frame_input(&mut self, frame_state: FrameRenderState) -> RenderFrameInput;

    /// 底座 `prepare_base` 完成后同步激活渲染模式自有的绘制数据。
    fn prepare_render_world(&mut self, _ctx: &RenderPrepareCtx<'_>) {}

    /// 返回 true 表示本帧主视图实际使用底座场景快照且 submit 已正常返回。
    fn render(&mut self, frame: &RenderFrameCtx<'_>) -> bool;

    fn on_resize(&mut self, _ctx: &mut GpuResourceCtx<'_>) {}

    fn on_scale_factor_changed(&mut self, _scale_factor: f64, _ctx: &mut GpuResourceCtx<'_>) {}

    fn shutdown(&mut self, _ctx: &mut GpuResourceCtx<'_>) {}
}
