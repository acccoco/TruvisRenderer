//! 单一激活 `RenderMode` 的注册表、选择与帧间安全点热切换容器。

use std::env;

use renderer_common::{RenderMode, RenderModeDescriptor, RenderModeFactory};
use renderer_mode_pathtracer::OfflinePtModeFactory;
use renderer_mode_raster::RasterModeFactory;
use renderer_mode_rt::RealtimeRtModeFactory;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_runtime::RenderRuntimeReconfigureCtx;

pub(crate) struct ModeSlot {
    factories: Vec<Box<dyn RenderModeFactory>>,
    active_index: usize,
    active: Box<dyn RenderMode>,
    pending_switch: Option<usize>,
}

impl ModeSlot {
    /// 支持的全部模式名称（供 CLI 报错提示使用）。
    pub(crate) fn supported_mode_names() -> Vec<&'static str> {
        let factories = Self::default_factories();
        factories.iter().map(|f| f.descriptor().id.0).collect()
    }

    pub(crate) fn new(explicit_mode: Option<&str>) -> Self {
        let factories = Self::default_factories();
        let active_index = Self::resolve_initial_index(&factories, explicit_mode);
        let descriptor = factories[active_index].descriptor();
        log::info!(
            "Selected initial render mode: {} ({})",
            descriptor.display_name,
            descriptor.id.0
        );
        let active = factories[active_index].create();
        Self {
            factories,
            active_index,
            active,
            pending_switch: None,
        }
    }

    fn default_factories() -> Vec<Box<dyn RenderModeFactory>> {
        vec![
            Box::new(RealtimeRtModeFactory),
            Box::new(RasterModeFactory),
            Box::new(OfflinePtModeFactory),
        ]
    }

    fn resolve_initial_index(factories: &[Box<dyn RenderModeFactory>], explicit_mode: Option<&str>) -> usize {
        if let Some(name) = explicit_mode {
            if let Some(index) = factories.iter().position(|f| f.descriptor().matches_name(name)) {
                return index;
            }
            let supported = factories.iter().map(|f| f.descriptor().id.0).collect::<Vec<_>>().join(", ");
            panic!("unknown render mode {name:?}; expected one of: {supported}");
        }
        const ENV_NAME: &str = "TRUVIS_RENDER_MODE";
        if let Ok(value) = env::var(ENV_NAME) {
            if let Some(index) = factories.iter().position(|f| f.descriptor().matches_name(&value)) {
                return index;
            }
            log::warn!("Ignoring unsupported {ENV_NAME} value: {value}");
        }
        0
    }

    pub(crate) fn matches_supported_name(name: &str) -> bool {
        Self::default_factories().iter().any(|f| f.descriptor().matches_name(name))
    }

    #[inline]
    pub(crate) fn initial_capabilities(&self) -> BaseCapabilities {
        self.active.descriptor().capabilities
    }

    #[inline]
    pub(crate) fn active(&self) -> &dyn RenderMode {
        self.active.as_ref()
    }

    #[inline]
    pub(crate) fn active_mut(&mut self) -> &mut dyn RenderMode {
        self.active.as_mut()
    }

    #[inline]
    pub(crate) fn active_descriptor(&self) -> RenderModeDescriptor {
        self.active.descriptor()
    }

    #[inline]
    pub(crate) fn has_pending_switch(&self) -> bool {
        self.pending_switch.is_some()
    }

    pub(crate) fn request_switch(&mut self, index: usize) {
        if index < self.factories.len() && index != self.active_index {
            self.pending_switch = Some(index);
        }
    }

    /// 渲染模式切换下拉框与当前模式状态摘要 UI。
    pub(crate) fn build_selector_ui(&mut self, ui: &imgui::Ui) {
        let current_label = self.active_descriptor().display_name;
        let mut selected = self.active_index;
        if let Some(_combo) = ui.begin_combo("Render Mode", current_label) {
            for (index, factory) in self.factories.iter().enumerate() {
                let desc = factory.descriptor();
                if ui.selectable_config(desc.display_name).selected(index == self.active_index).build() {
                    selected = index;
                }
            }
        }
        if selected != self.active_index {
            self.request_switch(selected);
        }
        self.active.build_header_status_ui(ui);
    }

    /// 在帧间 GPU idle 安全点执行：旧模式 shutdown -> 底座服务按新能力重配 -> 新模式 init。
    pub(crate) fn apply_pending_switch(&mut self, ctx: &mut RenderRuntimeReconfigureCtx<'_>) -> bool {
        let Some(target_index) = self.pending_switch.take() else {
            return false;
        };
        if target_index == self.active_index {
            return false;
        }
        let old_desc = self.active_descriptor();
        let new_desc = self.factories[target_index].descriptor();
        log::info!("Switching render mode: {} -> {}", old_desc.id.0, new_desc.id.0);

        {
            let mut shutdown_ctx = ctx.shutdown_ctx();
            self.active.shutdown(&mut shutdown_ctx);
        }
        ctx.reconfigure_capabilities(new_desc.capabilities);
        ctx.reset_render_extent_to_output();

        let mut new_mode = self.factories[target_index].create();
        {
            let mut init_ctx = ctx.init_ctx();
            new_mode.init(&mut init_ctx);
        }
        self.active = new_mode;
        self.active_index = target_index;
        true
    }
}
