//! 实时光追渲染参数与 SHARC 模式配置。

use std::env;

use renderer_common::PathTracingDebugChannel;

#[derive(Clone, Copy)]
pub struct RealtimeRenderSettings {
    pub debug_channel: PathTracingDebugChannel,
    pub sharc_mode: RtSharcMode,
    pub sharc_scene_scale: f32,
}

impl Default for RealtimeRenderSettings {
    fn default() -> Self {
        Self {
            debug_channel: PathTracingDebugChannel::Final,
            sharc_mode: RtSharcMode::initial_mode_from_env(),
            sharc_scene_scale: 50.0,
        }
    }
}

impl RealtimeRenderSettings {
    pub fn normalize(&mut self) {
        if !self.sharc_scene_scale.is_finite() || self.sharc_scene_scale <= 0.0 {
            self.sharc_scene_scale = 50.0;
        }
        self.sharc_scene_scale = self.sharc_scene_scale.clamp(1.0, 500.0);
    }
}

/// SHARC world-space radiance cache 模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RtSharcMode {
    #[default]
    Off,
    Update,
    On,
}

impl RtSharcMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Update, Self::On];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Update => "Update (no query)",
            Self::On => "On (query)",
        }
    }

    /// 必须与 `renderer/shader/abi/renderer/render_passes/realtime_rt/mod.slangi` 的 SHARC_MODE_* 一致。
    pub fn shader_mode(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Update => 1,
            Self::On => 2,
        }
    }

    fn from_config_value(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        match normalized.as_str() {
            "off" => Some(Self::Off),
            "update" | "updateonly" => Some(Self::Update),
            "on" | "query" => Some(Self::On),
            _ => None,
        }
    }

    fn initial_mode_from_env() -> Self {
        const ENV_NAME: &str = "TRUVIS_SHARC_MODE";
        let Ok(value) = env::var(ENV_NAME) else {
            return Self::Off;
        };
        match Self::from_config_value(&value) {
            Some(mode) => {
                log::info!("Initial SHARC mode from {ENV_NAME}={value}: {mode:?}");
                mode
            }
            None => {
                log::warn!("Ignoring unsupported {ENV_NAME} value: {value}");
                Self::Off
            }
        }
    }
}
