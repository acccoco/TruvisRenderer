//! Renderer 内部静态组合的子系统生命周期与窄化渲染上下文。
//!
//! 子系统始终由具体 `Renderer` 持有并显式编排，不经过注册表、动态分发或
//! `RenderLoop` 批量调度。该 trait 只约束需要显式管理 GPU 资源的生命周期；
//! 输入处理、UI 构建和 RenderGraph pass 贡献等具体能力继续留在各自类型上。

use truvis_gfx::gfx::{GfxQueueCtx, GfxResourceCtx};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::present::swapchain_presenter::PresentView;
use truvis_render_runtime::{
    RenderPassRecordCtx, RenderRuntimeInitCtx, RenderRuntimeRenderCtx, RenderRuntimeResizeCtx,
    RenderRuntimeShutdownCtx,
};

/// 需要显式初始化和释放资源的 Renderer 内部子系统生命周期。
///
/// 生命周期顺序由拥有者 `Renderer` 决定。`init` 和 `shutdown` 必须成对实现，
/// `on_resize` 只供真正拥有窗口或渲染尺寸相关资源的类型按需覆盖。
pub trait SubsystemLifecycle {
    /// 创建子系统持有的长期 CPU/GPU 资源。
    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>);

    /// 响应 swapchain 或渲染尺寸变化。
    fn on_resize(&mut self, _ctx: &mut RenderRuntimeResizeCtx<'_>) {}

    /// 在 runtime root owner 销毁之前显式释放子系统持有的 GPU 资源。
    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>);
}

/// Renderer 传给具体渲染子系统的录制上下文；CPU scene 只读，GPU 资源能力并非只读。
pub struct SubsystemRenderCtx<'a> {
    pub resource_ctx: GfxResourceCtx<'a>,
    pub queue_ctx: GfxQueueCtx<'a>,
    pub record_ctx: RenderPassRecordCtx<'a>,
    pub render_scene: BaseSceneView<'a>,
    pub present: PresentView<'a>,
}

impl<'a> SubsystemRenderCtx<'a> {
    /// 只转发子系统的实际消费者所需能力；队列提交与 timeline 信号编排仍由 Renderer 持有。
    pub fn from_runtime(ctx: &RenderRuntimeRenderCtx<'a>) -> Self {
        Self {
            resource_ctx: ctx.resource_ctx,
            queue_ctx: ctx.queue_ctx,
            record_ctx: ctx.record_ctx,
            render_scene: ctx.render_scene,
            present: ctx.present,
        }
    }
}
