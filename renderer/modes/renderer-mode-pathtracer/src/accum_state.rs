use truvis_render_foundation::render_scene_view::RenderSceneAccumSignature;
use truvis_render_foundation::render_view::RenderViewAccumSignature;

use crate::settings::{OfflineRenderSettings, OfflineSettingsAccumSignature};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OfflineAccumSignature {
    pub(crate) view: RenderViewAccumSignature,
    pub(crate) scene: RenderSceneAccumSignature,
    pub(crate) settings: OfflineSettingsAccumSignature,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct OfflineSampleState {
    pub(crate) spp_idx: u32,
    pub(crate) accum_frames: u32,
    pub(crate) sample_jitter_px: glam::Vec2,
}

#[must_use]
pub(crate) struct OfflineFrameCommit {
    previous_sample_count: u32,
    sample_count: u32,
}

impl OfflineFrameCommit {
    pub(crate) fn reset(previous_sample_count: u32) -> Self {
        Self {
            previous_sample_count,
            sample_count: 0,
        }
    }
}

/// 离线路径追踪独立累计状态；仅在 `queue.submit` 返回后推进已提交样本数。
#[derive(Default)]
pub(crate) struct OfflineAccumState {
    sample_count: u32,
    signature: Option<OfflineAccumSignature>,
}

impl OfflineAccumState {
    pub(crate) fn update_signature(&mut self, signature: OfflineAccumSignature) {
        if self.signature != Some(signature) {
            self.signature = Some(signature);
            self.reset();
        }
    }

    pub(crate) fn reset(&mut self) {
        self.sample_count = 0;
    }

    pub(crate) fn prepare_sample_batch(&self, dispatch_count: u32) -> (Vec<OfflineSampleState>, OfflineFrameCommit) {
        let dispatch_count = OfflineRenderSettings::clamp_ray_dispatch_count(dispatch_count);
        let accum_frames = self.sample_count;
        let next_sample_count = accum_frames.checked_add(dispatch_count).expect("offline sample count exhausted");
        let sample_states = (0..dispatch_count)
            .map(|dispatch_idx| {
                let sample_index = accum_frames + dispatch_idx;
                OfflineSampleState {
                    spp_idx: sample_index,
                    accum_frames: sample_index,
                    sample_jitter_px: Self::sample_jitter_px(sample_index + 1),
                }
            })
            .collect();
        (
            sample_states,
            OfflineFrameCommit {
                previous_sample_count: accum_frames,
                sample_count: next_sample_count,
            },
        )
    }

    pub(crate) fn finish_sample_batch(&mut self, commit: OfflineFrameCommit) {
        assert_eq!(self.sample_count, commit.previous_sample_count, "offline sample candidate is stale");
        self.sample_count = commit.sample_count;
        let next_sample_count = self.sample_count;
        if next_sample_count >= 16 && next_sample_count.is_power_of_two() {
            log::info!("Offline accumulation sample_count={next_sample_count}");
        }
    }

    #[inline]
    pub(crate) fn sample_count(&self) -> u32 {
        self.sample_count
    }

    fn sample_jitter_px(sample_index: u32) -> glam::Vec2 {
        glam::vec2(Self::halton(sample_index, 2) - 0.5, Self::halton(sample_index, 3) - 0.5)
    }

    fn halton(mut index: u32, base: u32) -> f32 {
        let inv_base = 1.0 / base as f32;
        let mut fraction = inv_base;
        let mut value = 0.0;
        while index > 0 {
            value += (index % base) as f32 * fraction;
            index /= base;
            fraction *= inv_base;
        }
        value
    }
}
