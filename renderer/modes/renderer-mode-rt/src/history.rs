//! 只有提交成功后，当前候选才能成为下一帧的历史依据。

use renderer_common::{PathTracingCommonSettings, SkySamplingMode};

use super::settings::{RealtimeRenderSettings, RtSharcMode};

/// 本次 Realtime graph 的历史候选；不持有资源，且只能消费一次。
#[must_use]
pub struct RealtimeFrameCommit {
    sharc_signature: Option<SharcHistorySignature>,
}

impl RealtimeFrameCommit {
    pub(crate) fn new(settings: &RealtimeRenderSettings, common: &PathTracingCommonSettings, has_tlas: bool) -> Self {
        Self {
            sharc_signature: (has_tlas && settings.sharc_mode != RtSharcMode::Off)
                .then(|| SharcHistorySignature::new(settings.sharc_scene_scale, common)),
        }
    }

    pub(crate) fn sharc_reset(&self, previous: Option<&Self>) -> bool {
        self.sharc_signature.is_some() && previous.and_then(|p| p.sharc_signature) != self.sharc_signature
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SharcHistorySignature {
    scene_scale_bits: u32,
    sky_sampling_mode: SkySamplingMode,
    analytic_nee_enabled: bool,
}

impl SharcHistorySignature {
    fn new(scene_scale: f32, common: &PathTracingCommonSettings) -> Self {
        assert!(scene_scale.is_finite() && scene_scale > 0.0, "SHARC scene scale must be finite and positive");
        Self {
            scene_scale_bits: scene_scale.to_bits(),
            sky_sampling_mode: common.sky_sampling_mode,
            analytic_nee_enabled: common.analytic_nee_enabled,
        }
    }
}
