//! 渲染线程和 `RenderLoop` 帧骨架使用的 Renderer 契约。

use truvis_render_runtime::{
    BaseCapabilities, RenderFrameInput, RenderRuntimeInitCtx, RenderRuntimePrepareCtx, RenderRuntimeReconfigureCtx,
    RenderRuntimeRenderCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};

use crate::input_event::InputEvent;

/// `RenderLoop` 传给 Renderer hooks 的窗口绑定初始化上下文。
pub struct RendererInitCtx<'a> {
    pub runtime: RenderRuntimeInitCtx<'a>,
    pub scale_factor: f64,
    pub window_size: [u32; 2],
}

/// swapchain 或内部尺寸变化时，`RenderLoop` 传给 Renderer hooks 的 resize 上下文。
pub struct RendererResizeCtx<'a> {
    pub runtime: RenderRuntimeResizeCtx<'a>,
    pub window_size: [u32; 2],
}

/// `RenderLoop` 传给 Renderer hooks 的 shutdown 上下文。
pub struct RendererShutdownCtx<'a> {
    pub runtime: RenderRuntimeShutdownCtx<'a>,
}

/// 由 `RenderLoop` 驱动的顶层渲染业务契约。
pub trait Renderer {
    /// 初始启动所需的底座场景能力；sample renderer 默认返回 `BaseCapabilities::NONE`。
    fn initial_base_capabilities(&self) -> BaseCapabilities {
        BaseCapabilities::NONE
    }

    /// 是否有待在帧间 GPU idle 安全点执行的模式切换/底座重配请求。
    fn has_pending_reconfigure(&self) -> bool {
        false
    }

    /// 在帧间 GPU idle 安全点执行模式切换（旧模式 shutdown -> 底座重配 -> 新模式 init）。
    fn reconfigure(&mut self, _ctx: &mut RenderRuntimeReconfigureCtx<'_>) {}

    fn init(&mut self, ctx: &mut RendererInitCtx<'_>);

    fn on_input(&mut self, events: &[InputEvent]);

    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx);

    /// 底座 `prepare_base` 完成后同步激活渲染模式自有的 `RenderWorld` 与公用高亮绘制列表。
    fn prepare_render_world(&mut self, _ctx: &mut RenderRuntimePrepareCtx<'_>) {}

    /// 返回 true 表示本帧主视图实际使用底座场景快照且 submit 已正常返回。
    fn render(&mut self, ctx: &RenderRuntimeRenderCtx) -> bool;

    fn render_frame_input(
        &mut self,
        frame_state: &truvis_render_runtime::state::frame_state::FrameRenderState,
    ) -> RenderFrameInput;

    fn on_resize(&mut self, _ctx: &mut RendererResizeCtx<'_>) {}

    fn on_scale_factor_changed(&mut self, _scale_factor: f64, _ctx: &mut RenderRuntimeResizeCtx<'_>) {}

    fn shutdown(&mut self, _ctx: &mut RendererShutdownCtx<'_>) {}
}
