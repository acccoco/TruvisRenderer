//! Truvis 顶层多渲染模式宿主协调器。
//!
//! 所有 GPU 状态收敛为单个顶层 `gpu: Option<TruvisGpuRuntime>`；
//! 渲染配置统一保存在 `TruvisRendererSettings`，跨模式切换持久保留。

use std::time::Duration;

use renderer_kit::imgui::widgets::diagnostics::FrameStatsOverlayData;
use truvis_render_loop::input_event::InputEvent;
use truvis_render_loop::renderer::Renderer;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{
    BaseCapabilities, GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderInitCtx, RenderPrepareCtx,
    RenderReconfigureCtx, RenderUpdateCtx,
};

use crate::interaction::ViewportInteraction;
use crate::modes::ActiveRenderMode;
use crate::overlay::{TruvisOverlayOptions, TruvisOverlayUi};
use crate::presentation::SharedPresentation;
use crate::renderer_client::RendererClient;
use crate::settings::{RenderModeId, TruvisRendererSettings};

struct TruvisGpuRuntime {
    presentation: SharedPresentation,
    active_mode: ActiveRenderMode,
}

pub struct TruvisRenderer {
    initial_mode: RenderModeId,
    pending_mode: Option<RenderModeId>,
    settings: TruvisRendererSettings,
    interaction: ViewportInteraction,
    overlay_ui: TruvisOverlayUi,
    gpu: Option<TruvisGpuRuntime>,
    client: Box<dyn RendererClient>,
}

impl TruvisRenderer {
    pub fn new(client: Box<dyn RendererClient>) -> Self {
        Self::with_initial_mode(client, None)
    }

    pub fn with_initial_mode(client: Box<dyn RendererClient>, initial_mode: Option<RenderModeId>) -> Self {
        let initial_mode = initial_mode.unwrap_or_default();
        log::info!("Selected initial render mode: {} ({})", initial_mode.display_name(), initial_mode.as_str());
        Self {
            initial_mode,
            pending_mode: None,
            settings: TruvisRendererSettings::default(),
            interaction: ViewportInteraction::default(),
            overlay_ui: TruvisOverlayUi::default(),
            gpu: None,
            client,
        }
    }

    pub fn overlay_options(&self) -> &TruvisOverlayOptions {
        self.overlay_ui.options()
    }

    pub fn overlay_options_mut(&mut self) -> &mut TruvisOverlayOptions {
        self.overlay_ui.options_mut()
    }
}

impl Renderer for TruvisRenderer {
    fn requires_streamline(&self) -> bool {
        true
    }

    fn initial_base_capabilities(&self) -> BaseCapabilities {
        self.initial_mode.capabilities()
    }

    fn has_pending_reconfigure(&self) -> bool {
        self.pending_mode.is_some()
    }

    fn reconfigure(&mut self, ctx: &mut RenderReconfigureCtx<'_>) {
        let Some(target) = self.pending_mode.take() else {
            return;
        };
        let Some(mut gpu) = self.gpu.take() else {
            return;
        };
        if gpu.active_mode.id() == target {
            self.gpu = Some(gpu);
            return;
        }
        log::info!("Switching render mode: {} -> {}", gpu.active_mode.id().as_str(), target.as_str());
        {
            let gpu_ctx = ctx.gpu();
            gpu.active_mode.destroy(gpu_ctx.gfx, gpu_ctx.images);
        }
        ctx.reconfigure_capabilities(target.capabilities());
        ctx.reset_render_extent_to_output();

        let new_mode = ActiveRenderMode::new(target, &mut ctx.gpu(), &self.settings);
        gpu.presentation.post_process.notify_mode_switched();
        self.interaction.on_mode_switched();
        self.gpu = Some(TruvisGpuRuntime {
            presentation: gpu.presentation,
            active_mode: new_mode,
        });
    }

    fn init(&mut self, ctx: &mut RenderInitCtx<'_>) {
        self.client.initialize(
            ctx.world,
            ctx.assets,
            ctx.imports,
            self.interaction.camera_controller.camera_mut(),
        );
        self.interaction
            .set_output_extent(ctx.gpu.present.swapchain_image_info().image_extent);

        // 先初始化激活渲染模式（允许 DLSS 修改 render_extent），再初始化公用呈现设施。
        let active_mode = ActiveRenderMode::new(self.initial_mode, &mut ctx.gpu, &self.settings);
        let presentation = SharedPresentation::new(&mut ctx.gpu, ctx.scale_factor, ctx.window_size);
        self.gpu = Some(TruvisGpuRuntime {
            presentation,
            active_mode,
        });
    }

    fn on_input(&mut self, events: &[InputEvent]) {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        let imgui = &mut gpu.presentation.imgui;
        self.interaction.process_input(events, |event| imgui.on_input(event));
    }

    fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>) {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");

        let completed = gpu.active_mode.collect_completed_picks(
            ctx.gfx,
            ctx.completed_frame_id,
            ctx.world,
            &ctx.base_scene,
        );
        for change in self.interaction.apply_completed_picks(completed) {
            self.client.on_selection_changed(change);
        }

        if self.interaction.clear_stale_selection(ctx.world) {
            self.client.on_selection_changed(None);
        }
        if let Some(change) = self.client.tick(ctx.world, ctx.assets, ctx.imports, self.interaction.selection()) {
            if self.interaction.apply_selection(Some(change)) {
                self.client.on_selection_changed(Some(change));
            }
        }
        if self.interaction.clear_stale_selection(ctx.world) {
            self.client.on_selection_changed(None);
        }

        let delta = Duration::from_secs_f32(ctx.frame_timing.delta_time_s());
        let captures_mouse = gpu.presentation.imgui.captures_mouse();
        for change in self.interaction.update(ctx.world, ctx.swapchain_extent, delta, captures_mouse) {
            self.client.on_selection_changed(change);
        }

        let sky = *ctx.world.sky_state();
        let mut sky_enabled = sky.enabled;
        let mut sky_brightness = sky.brightness;
        let ui_scale = gpu.presentation.ui_scale;
        let stats = FrameStatsOverlayData {
            camera: self.interaction.camera_controller.camera(),
            swapchain_extent: ctx.swapchain_extent,
            accum_frames_num: self.interaction.view_accum.accum_frames_num(),
        };
        let active_mode = &gpu.active_mode;
        let pending_mode = &mut self.pending_mode;
        let settings = &mut self.settings;
        let debug_selection = &mut gpu.presentation.debug_image_selection;
        let pick_diagnostics = &self.interaction.pick_diagnostics;
        let has_pending_click = self.interaction.pick_tracker.has_pending_click();
        let overlay_ui = &mut self.overlay_ui;
        gpu.presentation.imgui.build_frame(delta, |ui| {
            overlay_ui.build(
                ui,
                ui_scale,
                &stats,
                active_mode,
                pending_mode,
                settings,
                &mut sky_enabled,
                &mut sky_brightness,
                pick_diagnostics,
                has_pending_click,
                ctx.assets,
                debug_selection,
            );
        });

        if sky_brightness != sky.brightness || sky_enabled != sky.enabled {
            if let Err(error) = ctx.world.update_sky_parameters(Some(sky_enabled), Some(sky_brightness)) {
                log::warn!("Environment edit rejected: {error}");
            }
        }

        self.settings.normalize();
        if gpu.active_mode.update(ctx, &self.settings) {
            self.interaction.view_accum.reset();
        }
    }

    fn render_frame_input(&mut self, frame_state: FrameRenderState) -> RenderFrameInput {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        gpu.active_mode.frame_input(self.interaction.frame_view(), frame_state)
    }

    fn prepare_render_world(&mut self, ctx: &RenderPrepareCtx<'_>) {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        if ctx.history_invalidated {
            self.interaction.view_accum.reset();
        }
        let queries = self.interaction.drain_pending_queries();
        gpu.active_mode.queue_pick_queries(ctx.frame_timing.frame_id(), &queries);
        gpu.active_mode.prepare_world(ctx, &self.settings);

        gpu.presentation
            .selection_outline
            .prepare_draws(ctx.world, ctx.gpu_assets, self.interaction.outline_target());
    }

    fn render(&mut self, frame: &RenderFrameCtx<'_>) -> bool {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        gpu.presentation
            .render_frame(&mut gpu.active_mode, &self.interaction, &self.settings, frame)
    }

    fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        self.interaction.view_accum.reset();
        gpu.active_mode.on_resize(ctx);
        gpu.presentation.on_resize(ctx);
        self.interaction
            .set_output_extent(ctx.present.swapchain_image_info().image_extent);
    }

    fn on_scale_factor_changed(&mut self, scale_factor: f64, ctx: &mut GpuResourceCtx<'_>) {
        let gpu = self.gpu.as_mut().expect("TruvisRenderer not initialized");
        gpu.presentation.on_scale_factor_changed(scale_factor, ctx);
    }

    fn shutdown(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        self.client.shutdown();
        if let Some(gpu) = self.gpu.take() {
            gpu.presentation.destroy(ctx.gfx, ctx.images);
            gpu.active_mode.destroy(ctx.gfx, ctx.images);
        }
    }
}
