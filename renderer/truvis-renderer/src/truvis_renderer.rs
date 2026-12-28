//! Truvis 顶层多渲染模式宿主协调器。
//!
//! 仅聚合五个职责正交的子对象：`ModeSlot`、`ViewportInteraction`、`SharedPresentation`、`TruvisOverlayUi` 与 `client`。

use std::time::Duration;

use renderer_imgui::FrameStatsOverlayData;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_loop::input_event::InputEvent;
use truvis_render_loop::renderer::{Renderer, RendererInitCtx, RendererResizeCtx, RendererShutdownCtx};
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{
    RenderFrameInput, RenderRuntimePrepareCtx, RenderRuntimeReconfigureCtx, RenderRuntimeRenderCtx,
    RenderRuntimeResizeCtx, RenderRuntimeUpdateCtx,
};

use crate::interaction::ViewportInteraction;
use crate::mode_slot::ModeSlot;
use crate::overlay::{TruvisOverlayOptions, TruvisOverlayUi};
use crate::presentation::SharedPresentation;
use crate::renderer_client::RendererClient;

pub struct TruvisRenderer {
    mode_slot: ModeSlot,
    interaction: ViewportInteraction,
    presentation: SharedPresentation,
    overlay_ui: TruvisOverlayUi,
    client: Box<dyn RendererClient>,
}

impl TruvisRenderer {
    pub fn new(client: Box<dyn RendererClient>) -> Self {
        Self::with_initial_mode(client, None)
    }

    pub fn with_initial_mode(client: Box<dyn RendererClient>, initial_mode: Option<&str>) -> Self {
        Self {
            mode_slot: ModeSlot::new(initial_mode),
            interaction: ViewportInteraction::default(),
            presentation: SharedPresentation::default(),
            overlay_ui: TruvisOverlayUi::default(),
            client,
        }
    }

    pub fn is_supported_mode_name(name: &str) -> bool {
        ModeSlot::matches_supported_name(name)
    }

    pub fn supported_mode_names() -> Vec<&'static str> {
        ModeSlot::supported_mode_names()
    }

    pub fn overlay_options(&self) -> &TruvisOverlayOptions {
        self.overlay_ui.options()
    }

    pub fn overlay_options_mut(&mut self) -> &mut TruvisOverlayOptions {
        self.overlay_ui.options_mut()
    }
}

impl Renderer for TruvisRenderer {
    fn initial_base_capabilities(&self) -> BaseCapabilities {
        self.mode_slot.initial_capabilities()
    }

    fn has_pending_reconfigure(&self) -> bool {
        self.mode_slot.has_pending_switch()
    }

    fn reconfigure(&mut self, ctx: &mut RenderRuntimeReconfigureCtx<'_>) {
        if self.mode_slot.apply_pending_switch(ctx) {
            self.presentation.post_process.notify_mode_switched();
            self.interaction.on_mode_switched();
        }
    }

    fn init(&mut self, ctx: &mut RendererInitCtx<'_>) {
        self.client.initialize(
            ctx.runtime.world,
            ctx.runtime.assets,
            ctx.runtime.imports,
            self.interaction.camera_controller.camera_mut(),
        );
        self.interaction
            .set_output_extent(ctx.runtime.present.swapchain_image_info().image_extent);

        // 先初始化激活渲染模式（允许 DLSS 修改 render_extent），再初始化公用呈现设施。
        self.mode_slot.active_mut().init(&mut ctx.runtime);
        self.presentation.init(&mut ctx.runtime, ctx.scale_factor, ctx.window_size);
    }

    fn on_input(&mut self, events: &[InputEvent]) {
        let imgui = &mut self.presentation.imgui;
        self.interaction.process_input(events, |event| imgui.on_input(event));
    }

    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx<'_>) {
        // 零阻塞回收已完成 GPU 帧的异步拾取结果（同时驱动相机锚点与对象选中）。
        let completed = self.mode_slot.active_mut().collect_completed_picks(
            ctx.resource_ctx,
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
        if let Some(change) =
            self.client
                .tick(ctx.world, ctx.assets, ctx.imports, self.interaction.selection())
        {
            if self.interaction.apply_selection(Some(change)) {
                self.client.on_selection_changed(Some(change));
            }
        }
        if self.interaction.clear_stale_selection(ctx.world) {
            self.client.on_selection_changed(None);
        }

        let delta = Duration::from_secs_f32(ctx.frame_timing.delta_time_s());
        let captures_mouse = self.presentation.imgui.captures_mouse();
        for change in self.interaction.update(ctx.world, ctx.swapchain_extent, delta, captures_mouse) {
            self.client.on_selection_changed(change);
        }

        let sky = *ctx.world.sky_state();
        let mut sky_enabled = sky.enabled;
        let mut sky_brightness = sky.brightness;
        let ui_scale = self.presentation.ui_scale;
        let stats = FrameStatsOverlayData {
            camera: self.interaction.camera_controller.camera(),
            swapchain_extent: ctx.swapchain_extent,
            accum_frames_num: self.interaction.view_accum.accum_frames_num(),
        };
        let mode_slot = &mut self.mode_slot;
        let post_process = self.presentation.post_process.settings_mut();
        let debug_selection = &mut self.presentation.debug_image_selection;
        let pick_tracker = &self.interaction.pick_tracker;
        let overlay_ui = &mut self.overlay_ui;
        self.presentation.imgui.build_frame(delta, |ui| {
            overlay_ui.build(
                ui,
                ui_scale,
                &stats,
                mode_slot,
                post_process,
                &mut sky_enabled,
                &mut sky_brightness,
                pick_tracker,
                ctx.assets,
                debug_selection,
            );
        });

        if sky_brightness != sky.brightness || sky_enabled != sky.enabled {
            if let Err(error) = ctx.world.update_sky_parameters(Some(sky_enabled), Some(sky_brightness)) {
                log::warn!("Environment edit rejected: {error}");
            }
        }

        self.presentation.post_process.normalize_settings();
        if self.mode_slot.active_mut().update(ctx) {
            self.interaction.view_accum.reset();
        }
    }

    fn render_frame_input(&mut self, frame_state: &FrameRenderState) -> RenderFrameInput {
        self.mode_slot.active_mut().frame_input(self.interaction.frame_view(), frame_state)
    }

    fn prepare_render_world(&mut self, ctx: &mut RenderRuntimePrepareCtx<'_>) {
        if ctx.history_invalidated {
            self.interaction.view_accum.reset();
        }
        let queries = self.interaction.drain_pending_queries();
        self.mode_slot.active_mut().queue_pick_queries(ctx.frame_timing.frame_id(), &queries);
        self.mode_slot.active_mut().prepare_world(ctx);

        self.presentation
            .selection_outline
            .prepare_draws(ctx.world, ctx.assets, self.interaction.outline_target());
    }

    fn render(&mut self, ctx: &RenderRuntimeRenderCtx<'_>) -> bool {
        self.presentation
            .render_frame(self.mode_slot.active_mut(), &self.interaction, ctx)
    }

    fn on_resize(&mut self, ctx: &mut RendererResizeCtx<'_>) {
        self.interaction.view_accum.reset();
        self.mode_slot.active_mut().on_resize(&mut ctx.runtime);
        self.presentation.on_resize(&mut ctx.runtime);
        self.interaction
            .set_output_extent(ctx.runtime.present.swapchain_image_info().image_extent);
    }

    fn on_scale_factor_changed(&mut self, scale_factor: f64, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        self.presentation.on_scale_factor_changed(scale_factor, ctx);
    }

    fn shutdown(&mut self, ctx: &mut RendererShutdownCtx<'_>) {
        self.client.shutdown();
        self.presentation.shutdown(&mut ctx.runtime);
        self.mode_slot.active_mut().shutdown(&mut ctx.runtime);
    }
}
