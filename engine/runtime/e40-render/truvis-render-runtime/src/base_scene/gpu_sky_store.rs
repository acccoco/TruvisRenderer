use std::collections::VecDeque;

use truvis_asset::AssetRegistry;
use truvis_asset::handle::TextureAssetHandle;
use truvis_asset::texture::TextureData;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;
use truvis_world::SceneSkyState;

use crate::assets::GpuAssetSystem;
use crate::base_scene::environment_binding::EnvironmentSkyBinding;
use crate::base_scene::sky_distribution_builder::{
    SkyDistributionBuildRequest, SkyDistributionBuildResult, SkyDistributionBuilder,
};
use crate::bindings::bindless_manager::BindlessSrvHandle;
use crate::resources::transfer_upload_queue::{CompletedSkyDistributionUpload, TransferUploadQueue};

struct FallbackSkyDistribution {
    entries: GfxStructuredBuffer<gpu::engine::scene::SkyDistributionEntry>,
    version: u32,
}

impl FallbackSkyDistribution {
    fn new(gfx: &Gfx) -> Self {
        let entry = gpu::engine::scene::SkyDistributionEntry {
            alias_probability: 1.0,
            solid_angle_pdf: 1.0 / (4.0 * std::f32::consts::PI),
            alias_index: 0,
            _padding_0: 0,
        };
        let entries = GfxStructuredBuffer::new_ssbo_with_data(gfx, std::slice::from_ref(&entry), "FallbackSkyDistribution");
        Self { entries, version: 1 }
    }

    fn to_binding(&self) -> SkyDistributionBinding {
        SkyDistributionBinding {
            device_address: self.entries.device_address(),
            width: 1,
            height: 1,
            enabled: 1,
            version: self.version,
        }
    }

    fn destroy_mut(&mut self, gfx: &Gfx, reason: DestroyReason) {
        self.entries.destroy_mut(gfx, reason);
    }
}

/// 直接拥有 `GfxBuffer` 的真实天空 Alias distribution（不再经 registry 句柄间接寻址）。
struct GpuSkyDistribution {
    buffer: GfxBuffer,
    device_address: u64,
    width: u32,
    height: u32,
    version: u32,
}

impl GpuSkyDistribution {
    fn to_binding(&self) -> SkyDistributionBinding {
        SkyDistributionBinding {
            device_address: self.device_address,
            width: self.width,
            height: self.height,
            enabled: 1,
            version: self.version,
        }
    }
}

#[derive(Clone, Copy)]
struct SkyDistributionBinding {
    device_address: u64,
    width: u32,
    height: u32,
    enabled: u32,
    version: u32,
}

pub(crate) struct RenderSkyUpdateResult {
    pub(crate) binding: EnvironmentSkyBinding,
    pub(crate) changed: bool,
}

/// scene sky 重要性分布的 GPU owner。
pub(crate) struct GpuSkyStore {
    sky_texture: Option<TextureAssetHandle>,
    sky_enabled: bool,
    sky_revision: u64,
    fallback_srv: BindlessSrvHandle,
    fallback_distribution: FallbackSkyDistribution,
    sky_distribution: Option<GpuSkyDistribution>,
    retired_distributions: Vec<(GfxBuffer, u64)>,
    distribution_builder: SkyDistributionBuilder,
    next_request_id: u64,
    latest_request: Option<(u64, TextureAssetHandle)>,
    next_distribution_version: u32,
    last_active_distribution_version: u32,
    using_real_sky: bool,
    state_changed_pending: bool,
    worker_stopped: bool,
}

impl GpuSkyStore {
    pub(crate) fn new(gfx: &Gfx, fallback_srv: BindlessSrvHandle) -> Self {
        let _span = tracy_client::span!("GpuSkyStore::new");
        Self {
            sky_texture: None,
            sky_enabled: true,
            sky_revision: 0,
            fallback_srv,
            fallback_distribution: FallbackSkyDistribution::new(gfx),
            sky_distribution: None,
            retired_distributions: Vec::new(),
            distribution_builder: SkyDistributionBuilder::new(),
            next_request_id: 1,
            latest_request: None,
            next_distribution_version: 2,
            last_active_distribution_version: 1,
            using_real_sky: false,
            state_changed_pending: false,
            worker_stopped: false,
        }
    }

    /// 回收跨过 FIF 窗口的 retired distribution buffer。
    pub(crate) fn reclaim_retired(&mut self, gfx: &Gfx, frame_id: u64) {
        let fif = FrameLabel::COUNT as u64;
        let mut index = 0;
        while index < self.retired_distributions.len() {
            if frame_id < self.retired_distributions[index].1.saturating_add(fif) {
                index += 1;
                continue;
            }
            let (buffer, _) = self.retired_distributions.swap_remove(index);
            buffer.destroy(gfx, DestroyReason::DeferredCleanup);
        }
    }

    pub(crate) fn apply_scene_sky_state(&mut self, state: &SceneSkyState, frame_id: u64) -> bool {
        let state_changed = self.sky_revision != state.revision;
        if self.sky_texture != state.texture {
            self.retire_active_distribution(frame_id);
            self.latest_request = None;
            self.sky_texture = state.texture;
        }
        self.sky_enabled = state.enabled;
        self.sky_revision = state.revision;
        self.state_changed_pending |= state_changed;
        state_changed
    }

    pub(crate) fn observe_texture_loaded(&mut self, handle: TextureAssetHandle, data: &TextureData, frame_id: u64) {
        if Some(handle) != self.sky_texture {
            return;
        }
        if self.latest_request.is_some_and(|(_, current)| current == handle) {
            return;
        }

        let request_id = self.next_request_id;
        let next_request_id = request_id.checked_add(1).expect("GpuSkyStore request id exhausted");
        self.distribution_builder.request(SkyDistributionBuildRequest {
            request_id,
            texture: handle,
            texture_bytes: data.clone(),
        });
        self.retire_active_distribution(frame_id);
        self.next_request_id = next_request_id;
        self.latest_request = Some((request_id, handle));
    }

    pub(crate) fn submit_completed_builds(&mut self, gfx: &Gfx, upload_queue: &mut TransferUploadQueue) {
        for result in self.distribution_builder.poll() {
            let latest_request = self.latest_request.filter(|(_, texture)| Some(*texture) == self.sky_texture);
            match &result {
                SkyDistributionBuildResult::Ready(build) => {
                    if latest_request != Some((build.request_id, build.texture)) {
                        log::debug!(
                            "GpuSkyStore: discard stale CPU distribution request={} texture={:?}",
                            build.request_id,
                            build.texture
                        );
                    } else if let Err(error) = upload_queue.submit_sky_distribution(gfx, build) {
                        self.state_changed_pending = true;
                        log::error!("GpuSkyStore: failed to submit sky distribution upload: {error}");
                    }
                }
                SkyDistributionBuildResult::Failed {
                    request_id,
                    texture,
                    diagnostic,
                } => {
                    log::warn!("GpuSkyStore: sky build failed request={request_id} texture={texture:?}: {diagnostic}");
                    if latest_request == Some((*request_id, *texture)) {
                        self.state_changed_pending = true;
                    }
                }
                SkyDistributionBuildResult::UniformFallback {
                    request_id,
                    texture,
                    source_width,
                    source_height,
                    cpu_build_elapsed,
                } => {
                    if latest_request == Some((*request_id, *texture)) {
                        self.state_changed_pending = true;
                        log::warn!(
                            "GpuSkyStore: sky {texture:?} {source_width}x{source_height} has zero/invalid energy; \
                             use uniform sphere PDF (CPU build {:.2} ms)",
                            cpu_build_elapsed.as_secs_f64() * 1000.0
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn publish_completed_uploads(
        &mut self,
        completed_uploads: &mut VecDeque<CompletedSkyDistributionUpload>,
        gfx: &Gfx,
        frame_id: u64,
    ) {
        while let Some(completed) = completed_uploads.pop_front() {
            if !self.is_latest_request(completed.request_id, completed.texture) {
                completed.buffer.destroy(gfx, DestroyReason::DeferredCleanup);
                log::debug!(
                    "GpuSkyStore: destroy stale GPU distribution request={} texture={:?}",
                    completed.request_id,
                    completed.texture
                );
                continue;
            }

            let device_address = completed.buffer.device_address();
            self.retire_active_distribution(frame_id);
            let version = self.next_distribution_version;
            self.next_distribution_version = self.next_distribution_version.saturating_add(1).max(2);
            self.sky_distribution = Some(GpuSkyDistribution {
                buffer: completed.buffer,
                device_address,
                width: completed.width,
                height: completed.height,
                version,
            });
            self.state_changed_pending = true;

            let entry_count = completed.width as u64 * completed.height as u64;
            let gpu_bytes = entry_count * std::mem::size_of::<gpu::engine::scene::SkyDistributionEntry>() as u64;
            log::info!(
                "GpuSkyStore: published sky distribution request={} source={}x{} distribution={}x{} entries={} \
                 GPU={} bytes CPU={:.2} ms upload={:.2} ms version={}",
                completed.request_id,
                completed.source_width,
                completed.source_height,
                completed.width,
                completed.height,
                entry_count,
                gpu_bytes,
                completed.cpu_build_elapsed.as_secs_f64() * 1000.0,
                completed.upload_elapsed.as_secs_f64() * 1000.0,
                version
            );
        }
    }

    pub(crate) fn update_sky_binding(
        &mut self,
        _assets: &AssetRegistry,
        gpu_assets: &GpuAssetSystem,
    ) -> RenderSkyUpdateResult {
        let binding = if self.sky_enabled {
            self.sky_texture.and_then(|texture| gpu_assets.texture_binding(texture))
        } else {
            None
        };
        let real_ready = binding.is_some();
        let sky_source_changed = self.using_real_sky != real_ready;

        if sky_source_changed {
            if real_ready {
                log::info!("GpuSkyStore: scene sky is GPU ready; switch from fallback sky");
            } else {
                log::warn!("GpuSkyStore: scene sky is not GPU ready; switch to fallback sky");
            }
        }

        let mut distribution = self.active_distribution_binding(real_ready);
        if !self.sky_enabled {
            distribution.enabled = 0;
        }
        let distribution_changed = self.last_active_distribution_version != distribution.version;

        let srv_handle = binding.unwrap_or(self.fallback_srv);
        let sky_binding = EnvironmentSkyBinding {
            srv_handle,
            sampler: gpu::engine::bindless::ESamplerType_LinearRepeatClamp,
            distribution_device_address: distribution.device_address,
            distribution_width: distribution.width,
            distribution_height: distribution.height,
            distribution_enabled: distribution.enabled,
            distribution_version: distribution.version,
        };

        let scene_changed = std::mem::take(&mut self.state_changed_pending);
        self.using_real_sky = real_ready;
        self.last_active_distribution_version = distribution.version;
        RenderSkyUpdateResult {
            binding: sky_binding,
            changed: scene_changed || sky_source_changed || distribution_changed,
        }
    }

    pub(crate) fn stop_worker(&mut self) {
        if self.worker_stopped {
            return;
        }
        self.distribution_builder.shutdown();
        self.worker_stopped = true;
    }

    pub(crate) fn destroy_gpu_resources(&mut self, gfx: &Gfx) {
        if let Some(distribution) = self.sky_distribution.take() {
            distribution.buffer.destroy(gfx, DestroyReason::Shutdown);
        }
        for (buffer, _) in self.retired_distributions.drain(..) {
            buffer.destroy(gfx, DestroyReason::Shutdown);
        }
        self.fallback_distribution.destroy_mut(gfx, DestroyReason::Shutdown);
    }

    fn is_latest_request(&self, request_id: u64, texture: TextureAssetHandle) -> bool {
        self.latest_request == Some((request_id, texture)) && self.sky_texture == Some(texture)
    }

    fn retire_active_distribution(&mut self, frame_id: u64) {
        if let Some(distribution) = self.sky_distribution.take() {
            self.retired_distributions.push((distribution.buffer, frame_id));
        }
    }

    fn active_distribution_binding(&self, real_ready: bool) -> SkyDistributionBinding {
        if real_ready
            && let Some(distribution) = &self.sky_distribution
        {
            return distribution.to_binding();
        }
        self.fallback_distribution.to_binding()
    }
}

impl Drop for GpuSkyStore {
    fn drop(&mut self) {
        debug_assert!(self.worker_stopped);
        debug_assert!(self.sky_distribution.is_none());
        debug_assert!(self.retired_distributions.is_empty());
    }
}
