//! 跨渲染模式唯一公用的显示后处理、Resolve、选中高亮、Viewport Overlay、ImGui 与主/呈现提交编排。

use renderer_common::effects::selection_outline::SelectionOutlineSubsystem;
use renderer_common::post_process::resolve::{ResolveDebugImage, ResolvePass, ResolveRgPass};
use renderer_common::{RenderMode, SharedPostProcessSubsystem};
use renderer_imgui::ImGuiSubsystem;
use renderer_kit::debug_image::{DebugImageOption, DebugImageSelection};
use renderer_kit::subsystem::{SubsystemLifecycle, SubsystemRenderCtx};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgSemaphoreInfo};
use truvis_render_runtime::{
    RenderRuntimeInitCtx, RenderRuntimeRenderCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx,
};

use crate::interaction::ViewportInteraction;
use crate::overlay::viewport::ViewportOverlaySubsystem;

pub(crate) const SHARED_SDR_DEBUG_OPTION: DebugImageOption =
    DebugImageOption::new("shared-sdr-target", "Shared SDR Output");

pub(crate) struct SharedPresentation {
    pub(crate) post_process: SharedPostProcessSubsystem,
    resolve_pass: Option<ResolvePass>,
    pub(crate) selection_outline: SelectionOutlineSubsystem,
    pub(crate) viewport_overlay: ViewportOverlaySubsystem,
    pub(crate) imgui: ImGuiSubsystem,
    pub(crate) ui_scale: f32,
    pub(crate) debug_image_selection: DebugImageSelection,
    main_cmds: Vec<GfxCommandBuffer>,
    present_cmds: Vec<GfxCommandBuffer>,
}

impl Default for SharedPresentation {
    fn default() -> Self {
        Self {
            post_process: SharedPostProcessSubsystem::default(),
            resolve_pass: None,
            selection_outline: SelectionOutlineSubsystem::default(),
            viewport_overlay: ViewportOverlaySubsystem::default(),
            imgui: ImGuiSubsystem::default(),
            ui_scale: 1.0,
            debug_image_selection: DebugImageSelection::default(),
            main_cmds: Vec::new(),
            present_cmds: Vec::new(),
        }
    }
}

impl SharedPresentation {
    pub(crate) fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>, scale_factor: f64, window_size: [u32; 2]) {
        self.ui_scale = scale_factor as f32;
        self.imgui.set_hidpi_factor(scale_factor);
        self.imgui.set_display_size(window_size);

        self.main_cmds = FrameLabel::ALL
            .iter()
            .map(|&label| ctx.cmd_allocator.alloc_command_buffer(ctx.device_ctx, label, "shared-main-graph"))
            .collect();
        self.present_cmds = FrameLabel::ALL
            .iter()
            .map(|&label| ctx.cmd_allocator.alloc_command_buffer(ctx.device_ctx, label, "shared-present-graph"))
            .collect();

        self.post_process.init(ctx);
        self.resolve_pass = Some(ResolvePass::new(
            ctx.device_ctx,
            ctx.shader_binding_system.global_descriptor_sets(),
            ctx.present.swapchain_image_info().image_format,
        ));
        self.selection_outline.init(ctx);
        self.viewport_overlay.init(ctx);
        self.imgui.init(ctx);
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        self.post_process.on_resize(ctx);
        if let Some(resolve) = self.resolve_pass.as_mut() {
            resolve.rebuild_for_format(
                ctx.device_ctx,
                ctx.shader_binding_system.global_descriptor_sets(),
                ctx.present.swapchain_image_info().image_format,
            );
        }
        self.selection_outline.on_resize(ctx);
        self.viewport_overlay.on_resize(ctx);
        self.imgui.on_resize(ctx);
    }

    pub(crate) fn on_scale_factor_changed(&mut self, scale_factor: f64, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        self.imgui.rebuild_fonts(scale_factor, ctx);
        self.ui_scale = scale_factor as f32;
    }

    pub(crate) fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.main_cmds.clear();
        self.present_cmds.clear();
        self.imgui.shutdown(ctx);
        self.viewport_overlay.shutdown(ctx);
        self.selection_outline.shutdown(ctx);
        if let Some(resolve) = self.resolve_pass.take() {
            resolve.destroy(ctx.device_ctx);
        }
        self.post_process.shutdown(ctx);
    }

    /// 构建并提交 `[main_submit, present_submit]` 双图批次；返回本帧主视图是否消费了有效场景输出。
    pub(crate) fn render_frame(
        &mut self,
        mode: &mut dyn RenderMode,
        interaction: &ViewportInteraction,
        ctx: &RenderRuntimeRenderCtx<'_>,
    ) -> bool {
        let subsystem_ctx = SubsystemRenderCtx::from_runtime(ctx);
        let frame_label = ctx.record_ctx.frame_timing.frame_label();
        let frame_id = ctx.record_ctx.frame_timing.frame_id();
        let frame_view = interaction.frame_view();

        mode.prepare_frame(ctx, &frame_view);
        self.imgui.prepare_render_data(&subsystem_ctx);
        self.viewport_overlay.prepare_render(
            ctx,
            &frame_view,
            &interaction.light_overlay,
            &interaction.transform_gizmo,
            interaction.selection().and_then(crate::SceneSelection::light),
        );

        let selected_debug_image_id = self.debug_image_selection.selected_id().map(str::to_owned);
        let (main_submit, scene_submitted, sdr_commit) = {
            let mut graph = RenderGraphBuilder::new();
            let hdr_output = mode.contribute_main_passes(&mut graph, &subsystem_ctx);
            let uses_scene = hdr_output.is_some();
            let sdr_commit = self.post_process.contribute_passes(&mut graph, &subsystem_ctx, hdr_output);
            let compiled = graph.compile();
            let cmd = &self.main_cmds[*frame_label];
            cmd.begin(ash::vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "shared-main-graph");
            mode.before_main_graph_execute();
            compiled.execute(cmd, ctx.record_ctx.gfx_resource_registry);
            cmd.end();
            (compiled.build_submit_info(std::slice::from_ref(cmd)), uses_scene, sdr_commit)
        };

        let present_submit = {
            let mut graph = RenderGraphBuilder::new();
            graph.signal_semaphore(RgSemaphoreInfo::timeline(
                ctx.timeline.handle(),
                ash::vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                frame_id,
            ));

            let sdr_target_info = self.post_process.sdr_target(frame_label);
            let sdr_image = graph.import_image(
                "shared-sdr-target",
                sdr_target_info.image,
                Some(sdr_target_info.view),
                sdr_target_info.format,
                truvis_render_graph::render_graph::RgImageState::SHADER_READ_FRAGMENT,
                None,
            );
            let present_target = ctx.present.import_current_target(&mut graph, frame_label);
            let present_image = present_target.image;
            let swapchain_extent = present_target.image_info.image_extent;

            let debug_image = selected_debug_image_id.as_deref().and_then(|id| {
                if id == SHARED_SDR_DEBUG_OPTION.id {
                    return Some(ResolveDebugImage {
                        image: sdr_image,
                        source_extent: sdr_target_info.extent,
                    });
                }
                let src = mode.resolve_debug_image(frame_label, id)?;
                let image = graph.import_image(id, src.target.image, Some(src.target.view), src.target.format, src.state, None);
                graph.export_image(image, src.state, None);
                Some(ResolveDebugImage {
                    image,
                    source_extent: src.target.extent,
                })
            });

            graph.add_pass(
                "resolve",
                ResolveRgPass {
                    resolve_pass: self.resolve_pass.as_ref().expect("ResolvePass initialized"),
                    record_ctx: ctx.record_ctx,
                    render_target: sdr_image,
                    debug_image,
                    swapchain_image: present_image,
                    swapchain_extent,
                },
            );
            self.selection_outline
                .contribute_passes(&mut graph, ctx.record_ctx, present_image, swapchain_extent);
            self.viewport_overlay.contribute_passes(&mut graph, ctx, present_image);
            self.imgui.contribute_passes(&mut graph, &subsystem_ctx, present_image, swapchain_extent);

            let compiled = graph.compile();
            let cmd = &self.present_cmds[*frame_label];
            cmd.begin(ash::vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "shared-present-graph");
            compiled.execute(cmd, ctx.record_ctx.gfx_resource_registry);
            cmd.end();
            compiled.build_submit_info(std::slice::from_ref(cmd))
        };

        ctx.queue_ctx.gfx_queue().submit(vec![main_submit, present_submit], None);
        self.post_process.finish_rendered_frame(sdr_commit);
        mode.on_frame_submitted(scene_submitted);
        scene_submitted
    }
}
