//! 跨渲染模式唯一公用的显示后处理、Resolve、选中高亮、Viewport Overlay、ImGui 与提交编排。

use renderer_kit::ImGuiRenderer;
use renderer_kit::debug_image::{DebugImageOption, DebugImageSelection};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState, RgSemaphoreInfo};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx};

use crate::effects::selection_outline::SelectionOutline;
use crate::effects::viewport_overlay::ViewportOverlay;
use crate::interaction::ViewportInteraction;
use crate::modes::ActiveRenderMode;
use crate::post_process::SharedPostProcess;
use crate::post_process::resolve::{ResolveDebugImage, ResolvePass, ResolveRgPass};
use crate::settings::TruvisRendererSettings;

pub(crate) const SHARED_SDR_DEBUG_OPTION: DebugImageOption =
    DebugImageOption::new("shared-sdr-target", "Shared SDR Output");

/// 构造即就绪的共享呈现层（零内部 `Option`）。
pub(crate) struct SharedPresentation {
    pub(crate) post_process: SharedPostProcess,
    resolve_pass: ResolvePass,
    pub(crate) selection_outline: SelectionOutline,
    viewport_overlay: ViewportOverlay,
    pub(crate) imgui: ImGuiRenderer,
    pub(crate) ui_scale: f32,
    pub(crate) debug_image_selection: DebugImageSelection,
    main_cmds: Vec<GfxCommandBuffer>,
    present_cmds: Vec<GfxCommandBuffer>,
}

impl SharedPresentation {
    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>, scale_factor: f64, window_size: [u32; 2]) -> Self {
        let format = ctx.present.swapchain_image_info().image_format;
        let main_cmds = FrameLabel::ALL
            .iter()
            .map(|&label| ctx.cmd_allocator.alloc_command_buffer(ctx.gfx, label, "shared-main-graph"))
            .collect();
        let present_cmds = FrameLabel::ALL
            .iter()
            .map(|&label| ctx.cmd_allocator.alloc_command_buffer(ctx.gfx, label, "shared-present-graph"))
            .collect();

        let post_process = SharedPostProcess::new(ctx);
        let resolve_pass = ResolvePass::new(ctx.gfx, ctx.bindings.global_descriptor_sets(), format);
        let selection_outline = SelectionOutline::new(ctx);
        let viewport_overlay = ViewportOverlay::new(ctx.gfx, format);
        let imgui = ImGuiRenderer::new(
            ctx.gfx,
            ctx.images,
            ctx.bindings.global_descriptor_sets(),
            format,
            window_size,
            scale_factor,
        );

        Self {
            post_process,
            resolve_pass,
            selection_outline,
            viewport_overlay,
            imgui,
            ui_scale: scale_factor as f32,
            debug_image_selection: DebugImageSelection::default(),
            main_cmds,
            present_cmds,
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let format = ctx.present.swapchain_image_info().image_format;
        self.post_process.on_resize(ctx);
        self.resolve_pass.rebuild_for_format(ctx.gfx, ctx.bindings.global_descriptor_sets(), format);
        self.selection_outline.on_resize(ctx);
        self.viewport_overlay.on_resize(ctx.gfx, format);
        self.imgui.on_resize(ctx);
    }

    pub(crate) fn on_scale_factor_changed(&mut self, scale_factor: f64, ctx: &mut GpuResourceCtx<'_>) {
        self.imgui.rebuild_fonts(scale_factor, ctx);
        self.ui_scale = scale_factor as f32;
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.main_cmds.clear();
        self.present_cmds.clear();
        self.imgui.destroy(gfx, images);
        self.viewport_overlay.destroy(gfx);
        self.selection_outline.destroy(gfx, images);
        self.resolve_pass.destroy(gfx);
        self.post_process.destroy(gfx, images);
    }

    /// 构建并提交 `[main_submit, present_submit]` 双图批次；返回本帧主视图是否消费了有效场景输出。
    pub(crate) fn render_frame(
        &mut self,
        mode: &mut ActiveRenderMode,
        interaction: &ViewportInteraction,
        settings: &TruvisRendererSettings,
        frame: &RenderFrameCtx<'_>,
    ) -> bool {
        let frame_label = frame.frame_timing.frame_label();
        let frame_id = frame.frame_timing.frame_id();
        let frame_view = interaction.frame_view();

        mode.prepare_frame(frame, &frame_view, settings);
        self.imgui.prepare_render_data(frame);
        self.viewport_overlay.prepare_render(
            frame,
            &frame_view,
            &interaction.light_overlay,
            &interaction.transform_gizmo,
            interaction.selection().and_then(crate::SceneSelection::light),
        );

        let selected_debug_image_id = self.debug_image_selection.selected_id().map(str::to_owned);
        let (main_submit, scene_submitted, mode_commit, sdr_commit) = {
            let mut graph = RenderGraphBuilder::new();
            let mode_out = mode.contribute_main_passes(&mut graph, frame, settings);
            let uses_scene = mode_out.hdr.is_some();
            let sdr_commit =
                self.post_process.contribute_passes(&mut graph, frame, settings.post_process, mode_out.hdr);
            let compiled = graph.compile();
            let cmd = &self.main_cmds[*frame_label];
            cmd.begin(ash::vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "shared-main-graph");
            compiled.execute(cmd, frame.images);
            cmd.end();
            (
                compiled.build_submit_info(std::slice::from_ref(cmd)),
                uses_scene,
                mode_out.commit,
                sdr_commit,
            )
        };

        let present_submit = {
            let mut graph = RenderGraphBuilder::new();
            graph.signal_semaphore(RgSemaphoreInfo::timeline(
                frame.timeline.handle(),
                ash::vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
                frame_id,
            ));

            let sdr_target_info = self.post_process.sdr_target(frame_label);
            let sdr_image = graph.import_image(
                "shared-sdr-target",
                sdr_target_info.image,
                Some(sdr_target_info.view),
                sdr_target_info.format,
                RgImageState::SHADER_READ_FRAGMENT,
                None,
            );
            let present_target = frame.present.import_current_target(&mut graph, frame_label);
            let present_image = present_target.image;
            let swapchain_extent = present_target.image_info.image_extent;

            let debug_image = selected_debug_image_id.as_deref().and_then(|id| {
                if id == SHARED_SDR_DEBUG_OPTION.id {
                    return Some(ResolveDebugImage {
                        image: sdr_image,
                        source_extent: sdr_target_info.extent,
                    });
                }
                let src = mode.resolve_debug_image(frame_label, id, &mode_commit)?;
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
                    resolve_pass: &self.resolve_pass,
                    frame: *frame,
                    render_target: sdr_image,
                    debug_image,
                    swapchain_image: present_image,
                    swapchain_extent,
                },
            );
            self.selection_outline.contribute_passes(&mut graph, frame, present_image, swapchain_extent);
            self.viewport_overlay.contribute_passes(&mut graph, frame, present_image);
            self.imgui.contribute_passes(&mut graph, frame, present_image, swapchain_extent);

            let compiled = graph.compile();
            let cmd = &self.present_cmds[*frame_label];
            cmd.begin(ash::vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "shared-present-graph");
            compiled.execute(cmd, frame.images);
            cmd.end();
            compiled.build_submit_info(std::slice::from_ref(cmd))
        };

        frame.gfx.gfx_queue().submit(vec![main_submit, present_submit], None);
        self.post_process.finish_rendered_frame(sdr_commit);
        mode.on_frame_submitted(scene_submitted, mode_commit);
        scene_submitted
    }
}
