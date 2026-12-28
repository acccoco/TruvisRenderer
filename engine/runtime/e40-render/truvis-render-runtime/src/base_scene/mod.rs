//! 引擎底座按能力声明启停的场景服务集合。

mod analytic_light_table;
mod buffers;
mod environment_binding;
mod gpu_scene;
mod gpu_sky_store;
mod render_data;
mod render_instance_table;
mod scene_tlas;
mod sky_distribution_builder;
mod sky_fallback;

use ash::vk;
use indexmap::IndexSet;

use truvis_asset::AssetRegistry;
use truvis_gfx::commands::barrier::GfxBarrierMask;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_shader_binding::gpu;
use truvis_world::{GameWorld, NodeHandle};

use self::environment_binding::EnvironmentSkyBinding;
use self::gpu_scene::{GpuScenePrepareArgs, GpuSceneService};
use self::gpu_sky_store::GpuSkyStore;
pub use self::render_instance_table::BaseInstanceRecord;
use self::scene_tlas::SceneTlas;
use self::sky_fallback::BaseSkyFallback;
use crate::assets::GpuAssetSystem;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::transfer_upload_queue::TransferUploadQueue;
use crate::scene_contract::{BaseCapabilities, RenderSceneAccumSignature};

pub(crate) struct BaseSceneServices {
    capabilities: BaseCapabilities,
    sky_fallback: BaseSkyFallback,
    empty_scene_ubo: GfxStructuredBuffer<gpu::engine::scene::GpuScene>,
    gpu_scene: Option<GpuSceneService>,
    tlas: Option<SceneTlas>,
    sky_distribution: Option<GpuSkyStore>,
    sky_brightness: f32,
}

/// 面向渲染模式公开的只读底座场景视图。
#[derive(Clone, Copy)]
pub struct BaseSceneView<'a> {
    services: &'a BaseSceneServices,
}

impl BaseSceneView<'_> {
    #[inline]
    pub fn capabilities(&self) -> BaseCapabilities {
        self.services.capabilities
    }

    #[inline]
    pub fn instance_record(&self, instance_slot: u32) -> Option<&BaseInstanceRecord> {
        self.services.gpu_scene.as_ref()?.instance_record(instance_slot)
    }

    #[inline]
    pub fn instance_slot_of(&self, node: NodeHandle) -> Option<u32> {
        self.services.gpu_scene.as_ref()?.instance_slot_of(node)
    }

    #[inline]
    pub fn tlas_handle(&self, frame_label: FrameLabel) -> Option<vk::AccelerationStructureKHR> {
        self.services.tlas.as_ref()?.tlas(frame_label).map(|tlas| tlas.handle())
    }

    #[inline]
    pub fn accum_signature(&self, frame_label: FrameLabel) -> RenderSceneAccumSignature {
        self.services
            .gpu_scene
            .as_ref()
            .map_or_else(RenderSceneAccumSignature::default, |s| s.accum_signature(frame_label))
    }

    #[inline]
    pub fn sky_brightness(&self) -> f32 {
        self.services.sky_brightness
    }
}

impl BaseSceneServices {
    pub(crate) fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        bindings: &mut ShaderBindingSystem,
        frame_id: u64,
    ) -> Self {
        let sky_fallback = BaseSkyFallback::new(gfx, images, bindings, frame_id);
        let empty_scene_ubo = GfxStructuredBuffer::new_ubo(gfx, 1, "empty-gpu-scene-ubo");
        Self {
            capabilities: BaseCapabilities::NONE,
            sky_fallback,
            empty_scene_ubo,
            gpu_scene: None,
            tlas: None,
            sky_distribution: None,
            sky_brightness: 0.0,
        }
    }

    #[inline]
    pub(crate) fn capabilities(&self) -> BaseCapabilities {
        self.capabilities
    }

    #[inline]
    pub(crate) fn view(&self) -> BaseSceneView<'_> {
        BaseSceneView { services: self }
    }

    #[inline]
    pub(crate) fn gpu_sky_mut(&mut self) -> Option<&mut GpuSkyStore> {
        self.sky_distribution.as_mut()
    }

    #[inline]
    pub(crate) fn scene_buffer(&self, frame_label: FrameLabel) -> &GfxStructuredBuffer<gpu::engine::scene::GpuScene> {
        self.gpu_scene
            .as_ref()
            .map_or(&self.empty_scene_ubo, |scene| scene.scene_buffer(frame_label))
    }

    pub(crate) fn reconfigure(
        &mut self,
        new_caps: BaseCapabilities,
        assets: &AssetRegistry,
        gpu_assets: &mut GpuAssetSystem,
        gfx: &Gfx,
    ) {
        let target = new_caps.normalized();
        if self.capabilities == target {
            return;
        }
        log::info!("BaseSceneServices reconfigure: {:?} -> {:?}", self.capabilities, target);

        if !target.sky_importance_distribution
            && let Some(mut sky_store) = self.sky_distribution.take()
        {
            sky_store.stop_worker();
            sky_store.destroy_gpu_resources(gfx);
        }
        if !target.tlas {
            if let Some(mut tlas) = self.tlas.take() {
                tlas.destroy_mut(gfx);
            }
            if self.capabilities.tlas {
                gpu_assets.release_all_blas(assets, gfx);
            }
        }
        if !target.gpu_scene
            && let Some(gpu_scene) = self.gpu_scene.take()
        {
            gpu_scene.destroy(gfx);
        }

        if target.gpu_scene && self.gpu_scene.is_none() {
            self.gpu_scene = Some(GpuSceneService::new(gfx));
        }
        if target.tlas && self.tlas.is_none() {
            self.tlas = Some(SceneTlas::new());
        }
        if target.sky_importance_distribution && self.sky_distribution.is_none() {
            self.sky_distribution = Some(GpuSkyStore::new(gfx, self.sky_fallback.srv_handle()));
        }

        self.capabilities = target;
    }

    pub(crate) fn reclaim_retired(&mut self, gfx: &Gfx, frame_id: u64) {
        if let Some(sky) = self.sky_distribution.as_mut() {
            sky.reclaim_retired(gfx, frame_id);
        }
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.reclaim_retired_slots(frame_id);
        }
    }

    pub(crate) fn finish_rendered_frame(&mut self, scene_submitted: bool) {
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.finish_rendered_frame(scene_submitted);
        }
    }

    pub(crate) fn prepare_sky(
        &mut self,
        world: &GameWorld,
        assets: &AssetRegistry,
        gfx: &Gfx,
        queue: &mut TransferUploadQueue,
        frame_id: u64,
    ) {
        let sky = world.sky_state();
        self.sky_brightness = if sky.enabled { sky.brightness } else { 0.0 };
        let Some(sky_store) = self.sky_distribution.as_mut() else {
            return;
        };
        sky_store.apply_scene_sky_state(sky, frame_id);
        if let Some(texture) = sky.texture
            && let Some(data) = assets.texture_data(texture)
        {
            sky_store.observe_texture_loaded(texture, data, frame_id);
        }
        sky_store.submit_completed_builds(gfx, queue);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_render_data(
        &mut self,
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        frame_id: u64,
        frame_label: FrameLabel,
        scene: &GameWorld,
        assets: &AssetRegistry,
        gpu_assets: &GpuAssetSystem,
        instance_changes: &IndexSet<NodeHandle>,
    ) -> bool {
        let sky_state = scene.sky_state();
        self.sky_brightness = if sky_state.enabled { sky_state.brightness } else { 0.0 };

        let (sky_binding, sky_changed) = if let Some(sky_store) = self.sky_distribution.as_mut() {
            let sky_update = sky_store.update_sky_binding(assets, gpu_assets);
            (sky_update.binding, sky_update.changed)
        } else {
            let srv_handle = sky_state
                .enabled
                .then_some(sky_state.texture)
                .flatten()
                .and_then(|texture| gpu_assets.texture_binding(texture))
                .unwrap_or_else(|| self.sky_fallback.srv_handle());
            (
                EnvironmentSkyBinding {
                    srv_handle,
                    sampler: gpu::engine::bindless::ESamplerType_LinearRepeatClamp,
                    distribution_device_address: 0,
                    distribution_width: 0,
                    distribution_height: 0,
                    distribution_enabled: 0,
                    distribution_version: 0,
                },
                false,
            )
        };

        let Some(gpu_scene) = self.gpu_scene.as_mut() else {
            return sky_changed;
        };
        gpu_scene.prepare(
            GpuScenePrepareArgs {
                gfx,
                cmd,
                barrier_mask,
                frame_id,
                frame_label,
                scene,
                assets,
                gpu_assets,
                instance_changes,
                sky_binding,
                sky_changed,
                require_blas: self.capabilities.tlas,
                track_motion_history: self.capabilities.instance_motion_history,
            },
            self.tlas.as_mut(),
        )
    }

    pub(crate) fn commit_uploaded_frame(&mut self, frame_label: FrameLabel) {
        if let Some(gpu_scene) = self.gpu_scene.as_mut() {
            gpu_scene.commit_uploaded_frame(frame_label);
        }
    }

    pub(crate) fn stop_workers(&mut self) {
        if let Some(sky_store) = self.sky_distribution.as_mut() {
            sky_store.stop_worker();
        }
    }

    pub(crate) fn destroy(
        mut self,
        gfx: &Gfx,
        bindings: &mut ShaderBindingSystem,
        images: &mut GfxImageRegistry,
        frame_id: u64,
    ) {
        if let Some(mut tlas) = self.tlas.take() {
            tlas.destroy_mut(gfx);
        }
        if let Some(gpu_scene) = self.gpu_scene.take() {
            gpu_scene.destroy(gfx);
        }
        if let Some(mut sky_store) = self.sky_distribution.take() {
            sky_store.stop_worker();
            sky_store.destroy_gpu_resources(gfx);
        }
        self.empty_scene_ubo.destroy_mut(gfx, DestroyReason::Shutdown);
        self.sky_fallback.destroy_mut(gfx, images, bindings, frame_id, DestroyReason::Shutdown);
    }
}
