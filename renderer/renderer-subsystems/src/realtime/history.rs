//! 只有提交成功后，当前候选才能成为下一帧的历史依据。

use super::{RealtimeRenderSettings, RtSharcMode};
use crate::shared::{PathTracingCommonSettings, SkySamplingMode};

/// 本次 Realtime graph 的历史候选；不持有资源，且只能消费一次。
#[must_use]
pub struct RealtimeFrameCommit
{
    sharc_signature: Option<SharcHistorySignature>,
}

impl RealtimeFrameCommit
{
    pub(super) fn new(
        settings: &RealtimeRenderSettings,
        common: &PathTracingCommonSettings,
        has_tlas: bool,
    ) -> Self
    {
        Self {
            sharc_signature: (has_tlas && settings.sharc_mode != RtSharcMode::Off)
                .then(|| SharcHistorySignature::new(settings.sharc_scene_scale, common)),
        }
    }

    pub(super) fn sharc_reset(&self, previous: Option<&Self>) -> bool
    {
        self.sharc_signature.is_some() && previous.and_then(|p| p.sharc_signature) != self.sharc_signature
    }

}

/// 世界空间 cache 的采样配置身份；普通场景编辑允许历史逐渐收敛，不触发全量清空。
/// 资源重建和已提交 Off/无 TLAS 仍切断历史；相机、屏幕尺寸与后处理不改变该身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SharcHistorySignature
{
    scene_scale_bits: u32,
    sky_sampling_mode: SkySamplingMode,
    analytic_nee_enabled: bool,
}

impl SharcHistorySignature
{
    fn new(scene_scale: f32, common: &PathTracingCommonSettings) -> Self
    {
        assert!(scene_scale.is_finite() && scene_scale > 0.0, "SHARC scene scale must be finite and positive");
        Self {
            scene_scale_bits: scene_scale.to_bits(),
            sky_sampling_mode: common.sky_sampling_mode,
            analytic_nee_enabled: common.analytic_nee_enabled,
        }
    }
}
