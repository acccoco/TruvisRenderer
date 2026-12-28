use ash::vk;

use renderer_kit::ImGuiRenderer;
use renderer_kit::camera_controller::CameraController;
use renderer_kit::imgui::widgets::diagnostics::DebugInfoOverlay;
use renderer_kit::input_state::InputState;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_render_graph::FrameLabel;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState, RgSemaphoreInfo};
use truvis_render_loop::input_event::{ElementState, InputEvent};
use truvis_render_loop::renderer::Renderer;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderInitCtx, RenderUpdateCtx};

use crate::shader_toy_pass::ShaderToyPass;

struct ShaderToyGpuState {
    imgui: ImGuiRenderer,
    pass: ShaderToyPass,
    cmds: [GfxCommandBuffer; FrameLabel::COUNT],
}

#[derive(Default)]
pub struct ShaderToyRenderer {
    camera_controller: CameraController,
    input: InputState,
    debug_overlay: DebugInfoOverlay,
    gpu: Option<ShaderToyGpuState>,
}

impl Renderer for ShaderToyRenderer {
    fn init(&mut self, ctx: &mut RenderInitCtx<'_>) {
        let info = ctx.gpu.present.swapchain_image_info();
        let imgui = ImGuiRenderer::new(
            ctx.gpu.gfx,
            ctx.gpu.images,
            ctx.gpu.bindings.global_descriptor_sets(),
            info.image_format,
            ctx.window_size,
            ctx.scale_factor,
        );
        let pass = ShaderToyPass::new(ctx.gpu.gfx, info.image_format);
        let cmds = FrameLabel::ALL
            .map(|label| ctx.gpu.cmd_allocator.alloc_command_buffer(ctx.gpu.gfx, label, "shader-toy-app"));
        self.gpu = Some(ShaderToyGpuState { imgui, pass, cmds });
    }

    fn on_input(&mut self, events: &[InputEvent]) {
        self.input.begin_frame();
        for event in events {
            let captured = self.gpu.as_mut().is_some_and(|gpu| gpu.imgui.on_input(event));
            let state_event = matches!(
                event,
                InputEvent::MouseMoved { .. }
                    | InputEvent::MouseButtonInput {
                        state: ElementState::Released,
                        ..
                    }
                    | InputEvent::KeyboardInput {
                        state: ElementState::Released,
                        ..
                    }
            );
            if !captured || state_event {
                self.input.process_event(event);
            }
        }
    }

    fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>) {
        let delta = std::time::Duration::from_secs_f32(ctx.frame_timing.delta_time_s());
        let camera = self.camera_controller.camera();
        let overlay = &mut self.debug_overlay;
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.imgui.build_frame(delta, |ui| {
                ui.text_wrapped("Hello world!");
                ui.text_wrapped("こんにちは世界！");
                overlay.build_overlay_ui(ui, camera, ctx.swapchain_extent, 0);
            });
        }
        self.camera_controller.update(
            &self.input,
            glam::vec2(ctx.swapchain_extent.width as f32, ctx.swapchain_extent.height as f32),
            delta,
        );
    }

    fn render_frame_input(&mut self, _frame_state: FrameRenderState) -> RenderFrameInput {
        let view = self.camera_controller.camera().render_view();
        RenderFrameInput {
            render_view: view,
            previous_view: view,
            temporal_jitter_px: [0.0, 0.0],
        }
    }

    fn render(&mut self, frame: &RenderFrameCtx<'_>) -> bool {
        let gpu = self.gpu.as_mut().expect("ShaderToyRenderer not initialized");
        gpu.imgui.prepare_render_data(frame);

        let frame_label = frame.frame_timing.frame_label();
        let frame_id = frame.frame_timing.frame_id();

        let mut graph = RenderGraphBuilder::new();
        graph.signal_semaphore(RgSemaphoreInfo::timeline(
            frame.timeline.handle(),
            vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
            frame_id,
        ));
        let present_target = frame.present.import_current_target(&mut graph, frame_label);
        let swapchain_image = present_target.image;
        let swapchain_extent = present_target.image_info.image_extent;

        let pass = &gpu.pass;
        let frame_timing = frame.frame_timing;
        graph.add_pass_lambda(
            "shader-toy",
            |builder| {
                builder.write_image(swapchain_image, RgImageState::COLOR_ATTACHMENT_WRITE);
            },
            move |ctx| {
                let canvas = ctx.get_image_view(swapchain_image).expect("shader-toy canvas view missing");
                pass.draw(frame_timing, ctx.cmd, canvas, swapchain_extent);
            },
        );
        gpu.imgui.contribute_passes(&mut graph, frame, swapchain_image, swapchain_extent);

        let compiled_graph = graph.compile();
        let cmd = &gpu.cmds[*frame_label];
        cmd.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "shader-toy-graph");
        compiled_graph.execute(cmd, frame.images);
        cmd.end();

        let submit_info = compiled_graph.build_submit_info(std::slice::from_ref(cmd));
        frame.gfx.gfx_queue().submit(vec![submit_info], None);
        false
    }

    fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        if let Some(gpu) = self.gpu.as_mut() {
            let format = ctx.present.swapchain_image_info().image_format;
            gpu.pass.rebuild_for_format(ctx.gfx, format);
            gpu.imgui.on_resize(ctx);
        }
    }

    fn on_scale_factor_changed(&mut self, scale_factor: f64, ctx: &mut GpuResourceCtx<'_>) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.imgui.rebuild_fonts(scale_factor, ctx);
        }
    }

    fn shutdown(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        if let Some(gpu) = self.gpu.take() {
            gpu.pass.destroy(ctx.gfx);
            gpu.imgui.destroy(ctx.gfx, ctx.images);
        }
    }
}
