use renderer_common::{PathTracingCommonSettings, PathTracingDebugChannel, SkySamplingMode};

#[derive(Clone, Copy)]
pub struct OfflineRenderSettings {
    pub ray_dispatch_count: u32,
    pub debug_channel: PathTracingDebugChannel,
}

impl Default for OfflineRenderSettings {
    fn default() -> Self {
        Self {
            ray_dispatch_count: Self::MIN_RAY_DISPATCH_COUNT,
            debug_channel: PathTracingDebugChannel::Final,
        }
    }
}

impl OfflineRenderSettings {
    pub const MIN_RAY_DISPATCH_COUNT: u32 = 1;
    pub const MAX_RAY_DISPATCH_COUNT: u32 = 8;

    pub fn supports_debug_channel(channel: PathTracingDebugChannel) -> bool {
        !matches!(
            channel,
            PathTracingDebugChannel::SpecularHitDistance
                | PathTracingDebugChannel::SharcHashGrid
                | PathTracingDebugChannel::SharcCache
                | PathTracingDebugChannel::SharcQueryDepth
        )
    }

    pub fn normalize(&mut self) {
        self.set_ray_dispatch_count(self.ray_dispatch_count);
        if !Self::supports_debug_channel(self.debug_channel) {
            self.debug_channel = PathTracingDebugChannel::Final;
        }
    }

    pub fn clamp_ray_dispatch_count(value: u32) -> u32 {
        value.clamp(Self::MIN_RAY_DISPATCH_COUNT, Self::MAX_RAY_DISPATCH_COUNT)
    }

    pub fn set_ray_dispatch_count(&mut self, value: u32) {
        self.ray_dispatch_count = Self::clamp_ray_dispatch_count(value);
    }

    pub fn effective_ray_dispatch_count(self) -> u32 {
        Self::clamp_ray_dispatch_count(self.ray_dispatch_count)
    }

    pub(crate) fn accum_signature(self, common_settings: &PathTracingCommonSettings) -> OfflineSettingsAccumSignature {
        OfflineSettingsAccumSignature {
            debug_channel: self.debug_channel,
            sky_sampling_mode: common_settings.sky_sampling_mode,
            analytic_nee_enabled: common_settings.analytic_nee_enabled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OfflineSettingsAccumSignature {
    debug_channel: PathTracingDebugChannel,
    sky_sampling_mode: SkySamplingMode,
    analytic_nee_enabled: bool,
}
