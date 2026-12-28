//! Truvis Renderer 级 ImGui overlay 编排。
//!
//! 公共页签与框架由宿主持有；模式专属控件通过 `RenderMode` trait 回调注入，宿主不感知模式私有配置。

pub(crate) mod geometry;
pub(crate) mod light;
pub(crate) mod viewport;

use renderer_common::SdrPostProcessSettings;
use renderer_imgui::{DebugImageSelectorView, DebugInfoOverlay, FrameStatsOverlayData};
use renderer_kit::debug_image::{DebugImageOption, DebugImageSelection};
use renderer_kit::picking::PickResult;
use truvis_asset::material::{CoverageMode, MaterialClass, MaterialData};
use truvis_render_runtime::assets::AssetSystem;

use crate::interaction::PickTracker;
use crate::mode_slot::ModeSlot;
use crate::presentation::SHARED_SDR_DEBUG_OPTION;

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
        mode_slot: &mut ModeSlot,
        post_process: &mut SdrPostProcessSettings,
        sky_enabled: &mut bool,
        sky_brightness: &mut f32,
        pick_tracker: &PickTracker,
        assets: &AssetSystem,
        debug_selection: &mut DebugImageSelection,
    ) {
        if self.options.show_fps_hud {
            DebugInfoOverlay::build_fps_hud(ui, stats);
        }
        if !self.options.show_window {
            return;
        }

        let mut debug_options: Vec<DebugImageOption> = vec![SHARED_SDR_DEBUG_OPTION];
        debug_options.extend_from_slice(mode_slot.active().debug_image_options());
        debug_selection.normalize_options(&debug_options);

        ui.window("Truvis Overlay")
            .position([10.0 * ui_scale, 40.0 * ui_scale], imgui::Condition::FirstUseEver)
            .size([320.0 * ui_scale, 340.0 * ui_scale], imgui::Condition::FirstUseEver)
            .size_constraints([320.0 * ui_scale, 240.0 * ui_scale], [f32::MAX, f32::MAX])
            .scroll_bar(false)
            .scrollable(false)
            .build(|| {
                mode_slot.build_selector_ui(ui);
                if let Some(_tabs) = ui.tab_bar_with_flags("TruvisTabs", imgui::TabBarFlags::FITTING_POLICY_SCROLL) {
                    Self::build_tab(ui, "Render", || mode_slot.active_mut().build_render_ui(ui));
                    Self::build_tab(ui, "Sky", || {
                        ui.checkbox("Environment Enabled", sky_enabled);
                        mode_slot.active_mut().build_sky_extra_ui(ui);
                        ui.slider_config("Sky Brightness", 0.0_f32, 32.0_f32)
                            .display_format("%.2f")
                            .build(sky_brightness);
                    });
                    Self::build_tab(ui, "Post", || post_process.build_ui(ui));
                    Self::build_tab(ui, "Picking", || Self::draw_picking_contents(ui, pick_tracker, assets));
                    Self::build_tab(ui, "Debug", || {
                        mode_slot.active_mut().build_debug_ui(ui);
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

    fn build_tab(ui: &imgui::Ui, label: &str, build: impl FnOnce()) {
        if let Some(_tab) = ui.tab_item(label) {
            ui.child_window("Contents").size([0.0, 0.0]).build(|| {
                let _width = ui.push_item_width(ui.content_region_avail()[0] * 0.5);
                build();
            });
        }
    }

    fn draw_picking_contents(ui: &imgui::Ui, tracker: &PickTracker, assets: &AssetSystem) {
        ui.text("Trigger: left mouse click (async)");
        ui.text(if tracker.has_pending_click() { "Status: pending" } else { "Status: idle" });

        if let Some(screen_pos) = tracker.last_screen_pos() {
            ui.text(format!("Last click: ({:.0}, {:.0})", screen_pos.x, screen_pos.y));
        } else {
            ui.text("Last click: never");
        }

        if let Some(last_cast_time_s) = tracker.last_cast_time_s() {
            ui.text(format!("Last pick at: {:.2}s", last_cast_time_s));
        } else {
            ui.text("Last pick: never");
        }
        ui.separator();

        if let Some(error) = tracker.last_error() {
            ui.text_wrapped(format!("Error: {error}"));
            return;
        }

        match tracker.last_result() {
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
