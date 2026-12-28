//! Truvis Renderer 级 ImGui overlay 编排。
//!
//! 所有渲染参数统一落在 `TruvisRendererSettings`，模式切换通过 `pending_mode` 请求。

pub(crate) mod geometry;
pub(crate) mod light;

use renderer_kit::debug_image::{DebugImageOption, DebugImageSelection};
use renderer_kit::imgui::widgets::debug_image::DebugImageSelectorView;
use renderer_kit::imgui::widgets::diagnostics::{DebugInfoOverlay, FrameStatsOverlayData};
use renderer_kit::picking::PickResult;
use truvis_asset::AssetRegistry;
use truvis_asset::material::{CoverageMode, MaterialClass, MaterialData};

use crate::interaction::PickDiagnostics;
use crate::modes::ActiveRenderMode;
use crate::presentation::SHARED_SDR_DEBUG_OPTION;
use crate::settings::{
    DlssSrMode, OfflineRenderSettings, PathTracingDebugChannel, RasterDebugChannel, RenderModeId, RtSharcMode,
    SkySamplingMode, TruvisRendererSettings,
};

pub struct TruvisOverlayOptions {
    pub show_window: bool,
    pub show_fps_hud: bool,
}

impl Default for TruvisOverlayOptions {
    fn default() -> Self {
        Self {
            show_window: true,
            show_fps_hud: true,
        }
    }
}

#[derive(Default)]
pub(crate) struct TruvisOverlayUi {
    options: TruvisOverlayOptions,
}

impl TruvisOverlayUi {
    pub(crate) fn options(&self) -> &TruvisOverlayOptions {
        &self.options
    }

    pub(crate) fn options_mut(&mut self) -> &mut TruvisOverlayOptions {
        &mut self.options
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        &mut self,
        ui: &imgui::Ui,
        ui_scale: f32,
        stats: &FrameStatsOverlayData<'_>,
        active_mode: &ActiveRenderMode,
        pending_mode: &mut Option<RenderModeId>,
        settings: &mut TruvisRendererSettings,
        sky_enabled: &mut bool,
        sky_brightness: &mut f32,
        pick_diagnostics: &PickDiagnostics,
        has_pending_click: bool,
        assets: &AssetRegistry,
        debug_selection: &mut DebugImageSelection,
    ) {
        if self.options.show_fps_hud {
            DebugInfoOverlay::build_fps_hud(ui, stats);
        }
        if !self.options.show_window {
            return;
        }

        let current_mode_id = active_mode.id();
        let mut debug_options: Vec<DebugImageOption> = vec![SHARED_SDR_DEBUG_OPTION];
        debug_options.extend_from_slice(active_mode.debug_image_options());
        debug_selection.normalize_options(&debug_options);

        ui.window("Truvis Overlay")
            .position([10.0 * ui_scale, 40.0 * ui_scale], imgui::Condition::FirstUseEver)
            .size([320.0 * ui_scale, 340.0 * ui_scale], imgui::Condition::FirstUseEver)
            .size_constraints([320.0 * ui_scale, 240.0 * ui_scale], [f32::MAX, f32::MAX])
            .scroll_bar(false)
            .scrollable(false)
            .build(|| {
                if let Some(_combo) = ui.begin_combo("Render Mode", current_mode_id.display_name()) {
                    for mode_id in RenderModeId::ALL {
                        if ui.selectable_config(mode_id.display_name()).selected(mode_id == current_mode_id).build()
                            && mode_id != current_mode_id
                        {
                            *pending_mode = Some(mode_id);
                        }
                    }
                }
                active_mode.build_header_status_ui(ui);

                if let Some(_tabs) = ui.tab_bar_with_flags("TruvisTabs", imgui::TabBarFlags::FITTING_POLICY_SCROLL) {
                    Self::build_tab(ui, "Render", || Self::build_render_tab(ui, current_mode_id, settings));
                    Self::build_tab(ui, "Sky", || {
                        ui.checkbox("Environment Enabled", sky_enabled);
                        if matches!(current_mode_id, RenderModeId::RealtimeRt | RenderModeId::OfflinePt) {
                            if let Some(_combo) =
                                ui.begin_combo("Sky Sampling", settings.pt_common.sky_sampling_mode.label())
                            {
                                for mode in SkySamplingMode::ALL {
                                    if ui
                                        .selectable_config(mode.label())
                                        .selected(settings.pt_common.sky_sampling_mode == mode)
                                        .build()
                                    {
                                        settings.pt_common.sky_sampling_mode = mode;
                                    }
                                }
                            }
                        }
                        ui.slider_config("Sky Brightness", 0.0_f32, 32.0_f32)
                            .display_format("%.2f")
                            .build(sky_brightness);
                    });
                    Self::build_tab(ui, "Post", || settings.post_process.build_ui(ui));
                    Self::build_tab(ui, "Picking", || {
                        Self::draw_picking_contents(ui, pick_diagnostics, has_pending_click, assets)
                    });
                    Self::build_tab(ui, "Debug", || {
                        Self::build_debug_channel_ui(ui, current_mode_id, settings);
                        ui.separator();
                        ui.text("Debug Images");
                        DebugImageSelectorView::build_contents(ui, debug_selection, &debug_options);
                        ui.separator();
                        ui.text("Diagnostics");
                        DebugInfoOverlay::build_frame_stats_section(ui, stats);
                    });
                }
            });
    }

    fn build_render_tab(ui: &imgui::Ui, mode_id: RenderModeId, settings: &mut TruvisRendererSettings) {
        match mode_id {
            RenderModeId::RealtimeRt => {
                ui.text("Sampling");
                ui.checkbox("Analytic NEE", &mut settings.pt_common.analytic_nee_enabled);
                ui.separator();
                ui.text("SHARC World Cache");
                if let Some(_combo) = ui.begin_combo("SHARC", settings.rt.sharc_mode.label()) {
                    for mode in RtSharcMode::ALL {
                        if ui.selectable_config(mode.label()).selected(settings.rt.sharc_mode == mode).build() {
                            settings.rt.sharc_mode = mode;
                        }
                    }
                }
                ui.slider_config("SHARC scene scale", 1.0_f32, 500.0_f32)
                    .display_format("%.1f")
                    .build(&mut settings.rt.sharc_scene_scale);
                ui.separator();
                ui.text("DLSS Reconstruction");
                if let Some(_combo) = ui.begin_combo("DLSS SR", settings.dlss.dlss_sr_mode.label()) {
                    for mode in DlssSrMode::ALL {
                        if ui.selectable_config(mode.label()).selected(settings.dlss.dlss_sr_mode == mode).build() {
                            settings.dlss.dlss_sr_mode = mode;
                        }
                    }
                }
                ui.checkbox("DLSS RR", &mut settings.dlss.dlss_rr_enabled);
            }
            RenderModeId::Raster => {
                ui.text("Deferred PBR Lighting");
                ui.checkbox("Direct Analytic Lighting", &mut settings.raster.direct_lighting_enabled);
                ui.slider_config("Sky Ambient IBL Scale", 0.0_f32, 4.0_f32)
                    .display_format("%.2f")
                    .build(&mut settings.raster.ambient_ibl_scale);
                ui.separator();
                ui.text("Shadow Map (2048x2048 PCF)");
                ui.checkbox("Main Light Shadows", &mut settings.raster.shadows_enabled);
                ui.disabled(!settings.raster.shadows_enabled, || {
                    ui.slider_config("Shadow Bias", 0.00005_f32, 0.02_f32)
                        .display_format("%.5f")
                        .build(&mut settings.raster.shadow_bias);
                });
            }
            RenderModeId::OfflinePt => {
                ui.text("Sampling");
                ui.checkbox("Analytic NEE", &mut settings.pt_common.analytic_nee_enabled);
                let mut ray_dispatch_count = settings.offline.effective_ray_dispatch_count() as i32;
                if ui
                    .slider_config(
                        "Dispatches / Frame",
                        OfflineRenderSettings::MIN_RAY_DISPATCH_COUNT as i32,
                        OfflineRenderSettings::MAX_RAY_DISPATCH_COUNT as i32,
                    )
                    .display_format("%d")
                    .build(&mut ray_dispatch_count)
                {
                    settings.offline.set_ray_dispatch_count(ray_dispatch_count as u32);
                }
            }
        }
    }

    fn build_debug_channel_ui(ui: &imgui::Ui, mode_id: RenderModeId, settings: &mut TruvisRendererSettings) {
        match mode_id {
            RenderModeId::RealtimeRt => {
                if let Some(_combo) = ui.begin_combo("RT Channel", settings.rt.debug_channel.label()) {
                    for channel in PathTracingDebugChannel::ALL {
                        if ui.selectable_config(channel.label()).selected(settings.rt.debug_channel == channel).build() {
                            settings.rt.debug_channel = channel;
                        }
                    }
                }
            }
            RenderModeId::Raster => {
                if let Some(_combo) = ui.begin_combo("Raster Channel", settings.raster.debug_channel.label()) {
                    for channel in RasterDebugChannel::ALL {
                        if ui.selectable_config(channel.label()).selected(settings.raster.debug_channel == channel).build()
                        {
                            settings.raster.debug_channel = channel;
                        }
                    }
                }
            }
            RenderModeId::OfflinePt => {
                if let Some(_combo) = ui.begin_combo("PT Channel", settings.offline.debug_channel.label()) {
                    for channel in PathTracingDebugChannel::ALL {
                        if !OfflineRenderSettings::supports_debug_channel(channel) {
                            continue;
                        }
                        if ui
                            .selectable_config(channel.label())
                            .selected(settings.offline.debug_channel == channel)
                            .build()
                        {
                            settings.offline.debug_channel = channel;
                        }
                    }
                }
            }
        }
    }

    fn build_tab(ui: &imgui::Ui, label: &str, build: impl FnOnce()) {
        if let Some(_tab) = ui.tab_item(label) {
            ui.child_window("Contents").size([0.0, 0.0]).build(|| {
                let _width = ui.push_item_width(ui.content_region_avail()[0] * 0.5);
                build();
            });
        }
    }

    fn draw_picking_contents(
        ui: &imgui::Ui,
        diagnostics: &PickDiagnostics,
        has_pending_click: bool,
        assets: &AssetRegistry,
    ) {
        ui.text("Trigger: left mouse click (async)");
        ui.text(if has_pending_click { "Status: pending" } else { "Status: idle" });

        if let Some(screen_pos) = diagnostics.last_screen_pos {
            ui.text(format!("Last click: ({:.0}, {:.0})", screen_pos.x, screen_pos.y));
        } else {
            ui.text("Last click: never");
        }

        if let Some(last_cast_time_s) = diagnostics.last_cast_time_s {
            ui.text(format!("Last pick at: {:.2}s", last_cast_time_s));
        } else {
            ui.text("Last pick: never");
        }
        ui.separator();

        if let Some(error) = diagnostics.last_error.as_deref() {
            ui.text_wrapped(format!("Error: {error}"));
            return;
        }

        match diagnostics.last_result.as_ref() {
            Some(PickResult::Miss) => ui.text("Result: Miss"),
            Some(PickResult::Hit(hit)) => {
                ui.text("Result: Hit");
                ui.text(format!("Node: {:?}", hit.node));
                ui.text(format!("Mesh: {:?}", hit.mesh));
                ui.text(format!("Material: {:?}", hit.material));
                ui.text(format!("Submesh: {}", hit.submesh_index));
                match hit.primitive_index {
                    Some(prim) => ui.text(format!("Primitive: {prim}")),
                    None => ui.text_disabled("Primitive: N/A (ID Buffer)"),
                }
                if ui.collapsing_header("Geometry", imgui::TreeNodeFlags::DEFAULT_OPEN) {
                    ui.text(format!("Hit T: {:.3}", hit.hit_t));
                    ui.text(format!(
                        "Position: ({:.2}, {:.2}, {:.2})",
                        hit.position_ws.x, hit.position_ws.y, hit.position_ws.z
                    ));
                    ui.text(format!(
                        "Normal: ({:.2}, {:.2}, {:.2})",
                        hit.normal_ws.x, hit.normal_ws.y, hit.normal_ws.z
                    ));
                    match hit.uv {
                        Some(uv) => ui.text(format!("UV: ({:.3}, {:.3})", uv.x, uv.y)),
                        None => ui.text_disabled("UV: N/A (ID Buffer)"),
                    }
                }
                if ui.collapsing_header("Material", imgui::TreeNodeFlags::empty()) {
                    Self::draw_material_info(ui, assets.material_data(hit.material));
                }
            }
            None => ui.text("Result: waiting"),
        }
    }

    fn draw_material_info(ui: &imgui::Ui, material: Option<&MaterialData>) {
        let Some(material) = material else {
            ui.text("Material data: unavailable");
            return;
        };
        ui.text_wrapped(format!("Material name: {}", material.name));
        ui.text(format!(
            "Base color: ({:.3}, {:.3}, {:.3}, {:.3})",
            material.base_color.x, material.base_color.y, material.base_color.z, material.base_color.w
        ));
        ui.text(format!("Metallic: {:.3}", material.metallic));
        ui.text(format!("Roughness: {:.3}", material.roughness));
        ui.text(format!("Class: {}", Self::material_class_label(material.class)));
        ui.text(format!("Coverage: {}", Self::coverage_label(material.coverage)));
        ui.text(format!("Alpha factor: {:.3}", material.base_color.w));
    }

    fn material_class_label(class: MaterialClass) -> String {
        match class {
            MaterialClass::Surface => "Surface".to_string(),
            MaterialClass::Transmission { opacity, ior } => format!("Transmission opacity={opacity:.3} ior={ior:.3}"),
            MaterialClass::Emissive { radiance } => {
                format!("Emissive radiance=({:.3}, {:.3}, {:.3})", radiance.x, radiance.y, radiance.z)
            }
        }
    }

    fn coverage_label(coverage: CoverageMode) -> String {
        match coverage {
            CoverageMode::Opaque => "Opaque".to_string(),
            CoverageMode::AlphaMask { alpha_cutoff } => format!("AlphaMask cutoff={alpha_cutoff:.3}"),
        }
    }
}
