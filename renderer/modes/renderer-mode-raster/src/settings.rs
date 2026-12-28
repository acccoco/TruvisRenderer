use renderer_kit::debug_image::DebugImageOption;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster;

/// 光栅化调试通道。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RasterDebugChannel {
    #[default]
    Final,
    BaseColor,
    WorldNormal,
    Metallic,
    Roughness,
    Emissive,
    Depth,
    Shadow,
    InstanceId,
}

impl RasterDebugChannel {
    pub const ALL: [Self; 9] = [
        Self::Final,
        Self::BaseColor,
        Self::WorldNormal,
        Self::Metallic,
        Self::Roughness,
        Self::Emissive,
        Self::Depth,
        Self::Shadow,
        Self::InstanceId,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Final => "Final (Deferred PBR)",
            Self::BaseColor => "Base Color",
            Self::WorldNormal => "World Normal",
            Self::Metallic => "Metallic",
            Self::Roughness => "Roughness",
            Self::Emissive => "Emissive",
            Self::Depth => "Depth",
            Self::Shadow => "Main Shadow Factor",
            Self::InstanceId => "Instance / Submesh ID",
        }
    }

    pub const fn shader_channel(self) -> u32 {
        match self {
            Self::Final => raster::DEBUG_CHANNEL_FINAL,
            Self::BaseColor => raster::DEBUG_CHANNEL_BASE_COLOR,
            Self::WorldNormal => raster::DEBUG_CHANNEL_WORLD_NORMAL,
            Self::Metallic => raster::DEBUG_CHANNEL_METALLIC,
            Self::Roughness => raster::DEBUG_CHANNEL_ROUGHNESS,
            Self::Emissive => raster::DEBUG_CHANNEL_EMISSIVE,
            Self::Depth => raster::DEBUG_CHANNEL_DEPTH,
            Self::Shadow => raster::DEBUG_CHANNEL_SHADOW,
            Self::InstanceId => raster::DEBUG_CHANNEL_INSTANCE_ID,
        }
    }

    /// 是否经过公用 HDR -> SDR 曝光与色调映射。
    pub const fn is_radiance(self) -> bool {
        matches!(self, Self::Final | Self::Emissive)
    }
}

/// 光栅模式可调渲染参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterSettings {
    pub direct_lighting_enabled: bool,
    pub shadows_enabled: bool,
    pub shadow_bias: f32,
    pub ambient_ibl_scale: f32,
    pub debug_channel: RasterDebugChannel,
}

impl Default for RasterSettings {
    fn default() -> Self {
        Self {
            direct_lighting_enabled: true,
            shadows_enabled: true,
            shadow_bias: 0.0015,
            ambient_ibl_scale: 1.0,
            debug_channel: RasterDebugChannel::Final,
        }
    }
}

impl RasterSettings {
    pub fn normalize(&mut self) {
        self.shadow_bias = if self.shadow_bias.is_finite() {
            self.shadow_bias.clamp(0.00005, 0.05)
        } else {
            0.0015
        };
        self.ambient_ibl_scale = if self.ambient_ibl_scale.is_finite() {
            self.ambient_ibl_scale.clamp(0.0, 4.0)
        } else {
            1.0
        };
    }

    pub fn build_render_ui(&mut self, ui: &imgui::Ui) {
        ui.text("Deferred PBR Lighting");
        ui.checkbox("Direct Analytic Lighting", &mut self.direct_lighting_enabled);
        ui.slider_config("Sky Ambient IBL Scale", 0.0_f32, 4.0_f32)
            .display_format("%.2f")
            .build(&mut self.ambient_ibl_scale);
        ui.separator();
        ui.text("Shadow Map (2048x2048 PCF)");
        ui.checkbox("Main Light Shadows", &mut self.shadows_enabled);
        ui.disabled(!self.shadows_enabled, || {
            ui.slider_config("Shadow Bias", 0.00005_f32, 0.02_f32)
                .display_format("%.5f")
                .build(&mut self.shadow_bias);
        });
    }

    pub fn build_debug_ui(&mut self, ui: &imgui::Ui) {
        if let Some(_combo) = ui.begin_combo("Raster Channel", self.debug_channel.label()) {
            for channel in RasterDebugChannel::ALL {
                if ui.selectable_config(channel.label()).selected(self.debug_channel == channel).build() {
                    self.debug_channel = channel;
                }
            }
        }
    }
}

/// 暴露给公用 Debug 缩略图选择器的浮点/深度目标（整数 `pick_id` 通过 `InstanceId` 调试通道可视化）。
pub const RASTER_DEBUG_IMAGE_OPTIONS: [DebugImageOption; 6] = [
    DebugImageOption::new("raster-hdr", "Raster HDR Output"),
    DebugImageOption::new("raster-albedo-metallic", "GBuffer Albedo + Metallic"),
    DebugImageOption::new("raster-normal-roughness", "GBuffer Normal + Roughness"),
    DebugImageOption::new("raster-emissive", "GBuffer Emissive"),
    DebugImageOption::new("raster-depth", "Raster Depth"),
    DebugImageOption::new("raster-shadow-map", "Raster Shadow Map"),
];
