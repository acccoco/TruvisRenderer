//! 只有提交成功后，当前候选才能成为下一帧的历史依据。

use super::{RealtimeRenderSettings, RtRestirDiMode, RtSharcMode};
use crate::shared::{PathTracingCommonSettings, SkySamplingMode};

/// 本次 Realtime graph 的历史候选；不持有资源，且只能消费一次。
#[must_use]
pub struct RealtimeFrameCommit
{
    settings: RestirDiHistorySettings,
    scene_versions: (u64, u64),
    frame_id: Option<u64>,
    jitter_px: [f32; 2],
    sharc_signature: Option<SharcHistorySignature>,
}

impl RealtimeFrameCommit
{
    pub(super) fn new(
        settings: &RealtimeRenderSettings,
        common: &PathTracingCommonSettings,
        scene_versions: (u64, u64),
        frame_id: Option<u64>,
        jitter_px: [f32; 2],
    ) -> Self
    {
        Self {
            settings: RestirDiHistorySettings::new(settings.restir_di_mode, common),
            scene_versions,
            frame_id,
            jitter_px,
            sharc_signature: (frame_id.is_some() && settings.sharc_mode != RtSharcMode::Off)
                .then(|| SharcHistorySignature::new(settings.sharc_scene_scale, common)),
        }
    }

    pub(super) fn sharc_reset(&self, previous: Option<&Self>) -> bool
    {
        self.sharc_signature.is_some() && previous.and_then(|p| p.sharc_signature) != self.sharc_signature
    }

    /// ReSTIR 只读相邻 FIF 的 reservoir。场景编辑、采样策略变化和跳帧都会切断历史。
    /// jitter 与同一份已提交的 reservoir 配对，不能从当前 DLSS 序列索引反推。
    pub(super) fn restir_jitter_delta(&self, previous: Option<&Self>, reset: bool) -> Option<[f32; 2]>
    {
        let previous = previous?;
        if reset ||
            !self.settings.mode.is_enabled() ||
            previous.settings != self.settings ||
            previous.scene_versions != self.scene_versions ||
            previous.frame_id?.checked_add(1)? != self.frame_id?
        {
            return None;
        }
        Some([
            self.jitter_px[0] - previous.jitter_px[0],
            self.jitter_px[1] - previous.jitter_px[1],
        ])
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

/// 只包含会改变 primary DI proposal/target 的配置；SDR 后处理不进入 reservoir 历史签名。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RestirDiHistorySettings
{
    mode: RtRestirDiMode,
    sky_sampling_mode: SkySamplingMode,
    analytic_nee_enabled: bool,
}

impl RestirDiHistorySettings
{
    fn new(mode: RtRestirDiMode, common: &PathTracingCommonSettings) -> Self
    {
        Self {
            mode,
            sky_sampling_mode: common.sky_sampling_mode,
            analytic_nee_enabled: common.analytic_nee_enabled,
        }
    }
}
