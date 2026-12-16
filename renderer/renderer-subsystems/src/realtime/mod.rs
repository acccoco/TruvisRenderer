//! Realtime 渲染子系统及其专属 ReSTIR、SHARC 状态。

mod gbuffer;
mod graph;
mod history;
mod resources;
mod settings;

use renderer_kit::subsystem::SubsystemLifecycle;
use renderer_passes::{
    post_process::{image_clear::ImageClearPass, resolve::ResolvePass},
    ray_tracing::realtime::RealtimeRtPass,
};
use truvis_gfx::{commands::command_buffer::GfxCommandBuffer, resources::lifecycle::DestroyReason};
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::{RenderRuntimeInitCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx};

use crate::realtime::{
    gbuffer::GBuffer,
    resources::{
        DlssRrInputTargets, DlssSrInputTargets, MainViewTargets, RestirDiTargets, RtWorkingTargets, SharcTargets,
    },
};

pub use graph::RtPresentGraphTargets;
pub use history::RealtimeFrameCommit;
pub use settings::{RealtimeRenderSettings, RtRestirDiMode, RtSharcMode};

#[derive(Default)]
pub struct RealtimeRenderSubsystem
{
    resources: Option<RealtimeRenderResources>,
    /// RT app 自有的可调参数。
    ///
    /// 生命周期跟随 `RealtimeRenderSubsystem`，由 Truvis / Cornell 等 RT app 在 ImGui update 阶段修改，
    /// 再在构建 render graph 时显式传给相关 pass。
    settings: RealtimeRenderSettings,
    /// 最近一次成功提交的帧。重建资源时同步清除，避免引用旧资源的历史。
    last_frame: Option<RealtimeFrameCommit>,
}

struct RealtimeRenderResources
{
    image_clear_pass: ImageClearPass,
    realtime_rt_pass: RealtimeRtPass,
    resolve_pass: ResolvePass,
    gbuffer: GBuffer,
    /// RT 私有工作图像。它们的格式/用途由 realtime 渲染子系统决定，因此不再放在 engine runtime state。
    rt_targets: RtWorkingTargets,
    /// Primary ReSTIR DI reservoir 与 surface-key history。
    restir_di_targets: RestirDiTargets,
    /// SHARC world-space radiance cache 的持久 buffer（不随 resize / FIF 轮转）。
    sharc_targets: SharcTargets,
    /// DLSS SR 需要的低分辨率 depth/motion-vector 输入。
    ///
    /// 即使 SR 关闭也会由 raygen 写入，便于 ImGui debug viewer 验证深度和 motion vector。
    dlss_sr_inputs: DlssSrInputTargets,
    /// DLSS RR 额外需要的低分辨率输入。
    dlss_rr_inputs: DlssRrInputTargets,
    /// 主视图离屏目标。compute graph 写入 color，present graph 再 resolve 到 swapchain。
    main_view_targets: MainViewTargets,
    compute_cmds: [GfxCommandBuffer; FrameLabel::COUNT],
    present_cmds: [GfxCommandBuffer; FrameLabel::COUNT],
}

impl RealtimeRenderResources
{
    fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self
    {
        // SHARC 缓存 buffer 必须先于 RT pass 创建：pass 在 `new` 时把这些持久 buffer 一次性写入
        // 自己的 SHARC regular descriptor set。SharcTargets 不随 resize 重建，因此 set 始终有效。
        let sharc_targets = SharcTargets::new(ctx.resource_ctx, ctx.immediate_ctx);
        let realtime_rt_pass = RealtimeRtPass::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.device_info_ctx,
            ctx.shader_binding_system.global_descriptor_sets(),
            sharc_targets.hash_entries_buffer(),
            sharc_targets.accumulation_buffer(),
            sharc_targets.resolved_buffer(),
            sharc_targets.resolve_hash_entries_buffer(),
            sharc_targets.resolve_history_buffer(),
        );
        let image_clear_pass = ImageClearPass::new(ctx.device_ctx, ctx.shader_binding_system.global_descriptor_sets());
        let resolve_pass = ResolvePass::new(
            ctx.device_ctx,
            ctx.shader_binding_system.global_descriptor_sets(),
            ctx.present.swapchain_image_info().image_format,
        );
        // runtime 在子系统 init 前已经根据 swapchain extent 和当前 DLSS options 解析好
        // `FrameRenderState`。这里不能再把 render extent 覆盖为 native extent，否则
        // SR/RR 的低分辨率 RT/GBuffer/DLSS 输入会和 Streamline options 失配。
        debug_assert_eq!(ctx.frame_state.output_extent, ctx.swapchain_image_info.image_extent);
        let target_frame_state = *ctx.frame_state;

        let rt_targets = RtWorkingTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );
        let restir_di_targets = RestirDiTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );
        let main_view_targets = MainViewTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );
        let dlss_sr_inputs = DlssSrInputTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );
        let dlss_rr_inputs = DlssRrInputTargets::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            &target_frame_state,
            ctx.frame_timing.frame_id(),
        );

        let gbuffer = GBuffer::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            target_frame_state.render_extent,
            ctx.frame_timing.frame_id(),
        );

        let compute_cmds = FrameLabel::ALL.map(|frame_label| {
            ctx.cmd_allocator.alloc_command_buffer(ctx.device_ctx, frame_label, "rt-compute-subgraph")
        });
        let present_cmds = FrameLabel::ALL.map(|frame_label| {
            ctx.cmd_allocator.alloc_command_buffer(ctx.device_ctx, frame_label, "rt-present-subgraph")
        });

        Self {
            image_clear_pass,
            realtime_rt_pass,
            resolve_pass,
            gbuffer,
            rt_targets,
            restir_di_targets,
            sharc_targets,
            dlss_sr_inputs,
            dlss_rr_inputs,
            main_view_targets,
            compute_cmds,
            present_cmds,
        }
    }

    fn destroy(mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>)
    {
        // 调用方已越过 GPU idle；pass/target 的释放诊断不能跳过本 owner 的后续成员。

        self.image_clear_pass.destroy(ctx.device_ctx);

        self.realtime_rt_pass.destroy(ctx.resource_ctx, ctx.device_ctx);

        self.resolve_pass.destroy(ctx.device_ctx);

        self.gbuffer.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );

        self.rt_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );

        self.restir_di_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );

        self.sharc_targets.destroy(ctx.resource_ctx, DestroyReason::Shutdown);

        self.dlss_sr_inputs.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );

        self.dlss_rr_inputs.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );

        self.main_view_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );
    }
}

impl SubsystemLifecycle for RealtimeRenderSubsystem
{
    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>)
    {
        self.resources = Some(RealtimeRenderResources::new(ctx));
        self.last_frame = None;
    }

    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>)
    {
        if let Some(resources) = self.resources.as_mut() {
            resources.resolve_pass.rebuild_for_format(
                ctx.device_ctx,
                ctx.shader_binding_system.global_descriptor_sets(),
                ctx.present.swapchain_image_info().image_format,
            );
            // resize ctx 已越过 GPU idle；内部/输出尺寸均以 Runtime 当前 frame state 为准。
            let target_frame_state = *ctx.frame_state;
            resources.rt_targets.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            );
            resources.restir_di_targets.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            );
            resources.dlss_sr_inputs.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            );
            resources.dlss_rr_inputs.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            );
            resources.main_view_targets.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                &target_frame_state,
                ctx.frame_timing.frame_id(),
            );
            resources.gbuffer.rebuild(
                ctx.resource_ctx,
                ctx.device_ctx,
                ctx.immediate_ctx,
                &mut *ctx.gfx_resource_registry,
                target_frame_state.render_extent,
                ctx.frame_timing.frame_id(),
            );
        }
    }

    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>)
    {
        if let Some(resources) = self.resources.take() {
            resources.destroy(ctx);
        }
    }
}

impl RealtimeRenderSubsystem
{
    /// 只在对应 queue submit 正常返回后确认；无 TLAS 的已提交清屏切断历史连续性。
    pub fn finish_rendered_frame(&mut self, commit: RealtimeFrameCommit)
    {
        self.last_frame = Some(commit);
    }

    pub fn settings(&self) -> &RealtimeRenderSettings
    {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut RealtimeRenderSettings
    {
        &mut self.settings
    }

    pub fn compute_cmd(&self, frame_label: FrameLabel) -> &GfxCommandBuffer
    {
        &self.resources().compute_cmds[*frame_label]
    }

    pub fn present_cmd(&self, frame_label: FrameLabel) -> &GfxCommandBuffer
    {
        &self.resources().present_cmds[*frame_label]
    }

    fn resources(&self) -> &RealtimeRenderResources
    {
        self.resources.as_ref().expect("RealtimeRenderSubsystem not initialized")
    }
}

impl Drop for RealtimeRenderSubsystem
{
    fn drop(&mut self)
    {
        log::info!("RealtimeRenderSubsystem drop");
    }
}
