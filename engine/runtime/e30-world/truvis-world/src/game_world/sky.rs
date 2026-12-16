use truvis_asset::handle::TextureAssetHandle;

use super::GameWorld;
use crate::SceneEditError;

/// CPU scene 中的 sky / environment 权威状态。
///
/// 这里仅保存 Renderer 可编辑的语义状态：是否启用、亮度、引用的 scene texture 以及语义版本。
/// GPU SRV、fallback texture、importance distribution 和 retired buffer 都属于 render-side
/// `GpuSkyStore`，不会进入 `GameWorld`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneSkyState {
    pub enabled: bool,
    pub brightness: f32,
    pub texture: Option<TextureAssetHandle>,
    pub revision: u64,
}

impl Default for SceneSkyState {
    fn default() -> Self {
        Self {
            enabled: true,
            brightness: 1.0,
            texture: None,
            revision: 0,
        }
    }
}

impl GameWorld {
    /// 更新 CPU sky 是否启用。
    pub fn update_sky_enabled(&mut self, enabled: bool) {
        self.update_sky_parameters(Some(enabled), None).expect("unchanged brightness is valid");
    }

    /// 返回 sky / environment 的 CPU 权威状态。
    #[inline]
    pub fn sky_state(&self) -> &SceneSkyState {
        &self.sky_state
    }

    fn bump_sky_revision(&mut self) {
        // 天空参数版本独立于 GpuSkyStore 的分布发布版本。
        self.sky_state.revision = self.sky_state.revision.saturating_add(1).max(1);
    }

    /// 更新 CPU sky 引用的 scene texture。
    pub fn update_sky_texture(&mut self, texture: Option<TextureAssetHandle>) {
        if self.sky_state.texture != texture {
            self.sky_state.texture = texture;
            self.bump_sky_revision();
            self.bump_scene_version();
        }
    }

    pub fn update_sky_parameters(
        &mut self,
        enabled: Option<bool>,
        brightness: Option<f32>,
    ) -> Result<(), SceneEditError> {
        let brightness = brightness.unwrap_or(self.sky_state.brightness);
        if !brightness.is_finite() || brightness < 0.0 {
            return Err(SceneEditError::InvalidSkyData {
                reason: "brightness must be finite and nonnegative".into(),
            });
        }
        let enabled = enabled.unwrap_or(self.sky_state.enabled);
        if enabled != self.sky_state.enabled || brightness != self.sky_state.brightness {
            self.sky_state.enabled = enabled;
            self.sky_state.brightness = brightness;
            self.bump_sky_revision();
            self.bump_scene_version();
        }
        Ok(())
    }
}
