//! 引擎底座按能力声明启停的场景服务集合。
//!
//! 只有激活的渲染模式声明了对应 `BaseCapabilities` 时，底座才会创建和维护
//! `GpuSceneService`、`SceneTlas`、`GpuSkyStore` 或 Mesh BLAS；未声明的服务零显存、零更新开销。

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

use truvis_gfx::commands::barrier::GfxBarrierMask;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxQueueCtx, GfxResourceCtx};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::{RenderSceneAccumSignature, RenderSceneView};
use truvis_shader_binding::gpu;
use truvis_world::{GameWorld, NodeHandle};

use self::environment_binding::{EnvironmentBinding, EnvironmentSkyBinding};
use self::gpu_scene::{GpuScenePrepareArgs, GpuSceneService};
use self::gpu_sky_store::GpuSkyStore;
pub use self::render_instance_table::BaseInstanceRecord;
use self::scene_tlas::SceneTlas;
use self::sky_fallback::BaseSkyFallback;
use crate::assets::AssetSystem;
use crate::bindings::shader_binding_system::ShaderBindingSystem;
use crate::resources::gfx_resource_registry::GfxResourceRegistry;
use crate::resources::transfer_upload_queue::TransferUploadQueue;

/// 底座场景服务的统一聚合 owner。
pub(crate) struct BaseSceneServices {
    capabilities: BaseCapabilities,
    sky_fallback: BaseSkyFallback,
    /// 当 `gpu_scene` 未启用时绑定到全局 set 2 binding 1，保证 descriptor 始终合法。
    empty_scene_ubo: GfxStructuredBuffer<gpu::engine::scene::GpuScene>,
    gpu_scene: Option<GpuSceneService>,
    tlas: Option<SceneTlas>,
    sky_distribution: Option<GpuSkyStore>,
    /// 当未启用 `gpu_scene` 时保存最近一次有效环境倍率。
    sky_brightness: f32,
}

/// 面向渲染模式只读公开的底座场景视图（实现了 `RenderSceneView`）。
#[derive(Clone, Copy)]
pub struct BaseSceneView<'a> {
    services: &'a BaseSceneServices,
}

impl BaseSceneView<'_> {
    #[inline]
    pub fn capabilities(&self) -> BaseCapabilities {
        self.services.capabilities
    }

    /// 按稳定 GPU `instance_slot` 反查 CPU 身份记录（供拾取结果还原使用）。
    #[inline]
    pub fn instance_record(&self, instance_slot: u32) -> Option<&BaseInstanceRecord> {
        self.services.gpu_scene.as_ref()?.instance_record(instance_slot)
    }

    /// 按 CPU `NodeHandle` 查询当前已激活的稳定 GPU `instance_slot`（供 `RasterRenderWorld` 使用）。
    #[inline]
    pub fn instance_slot_of(&self, node: NodeHandle) -> Option<u32> {
        self.services.gpu_scene.as_ref()?.instance_slot_of(node)
    }
}

impl RenderSceneView for BaseSceneView<'_> {
    fn tlas_handle(&self, frame_label: FrameLabel) -> Option<vk::AccelerationStructureKHR> {
        self.services.tlas.as_ref()?.tlas(frame_label).map(|tlas| tlas.handle())
    }

    fn accum_signature(&self, frame_label: FrameLabel) -> RenderSceneAccumSignature {
        self.services.gpu_scene.as_ref().map_or_else(RenderSceneAccumSignature::default, |s| s.accum_signature(frame_label))
    }

    fn sky_brightness(&self, _frame_label: FrameLabel) -> f32 {
        self.services.sky_brightness
    }
}

impl BaseSceneServices {
    pub(crate) fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        shader_binding_system: &mut ShaderBindingSystem,
    ) -> Self {
        let sky_fallback = BaseSkyFallback::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            shader_binding_system,
        );
        let empty_scene_ubo = GfxStructuredBuffer::new_ubo(resource_ctx, 1, "empty-gpu-scene-ubo");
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

    /// 在 GPU idle 安全点按新模式声明启停底座服务，并同步释放不再需要的 Mesh BLAS。
    pub(crate) fn reconfigure(
        &mut self,
        new_caps: BaseCapabilities,
        assets: &mut AssetSystem,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        current_frame_id: u64,
    ) {
        let target = new_caps.normalized();
        if self.capabilities == target {
            return;
        }
        log::info!("BaseSceneServices reconfigure: {:?} -> {:?}", self.capabilities, target);

        // 先停止并释放被关闭的服务（GPU 已 idle，可立即回收）。
        if !target.sky_importance_distribution {
            if let Some(mut sky_store) = self.sky_distribution.take() {
                sky_store.stop_worker();
                sky_store.destroy_gpu_resources(resource_ctx, gfx_resource_registry);
            }
        }
        if !target.tlas {
            if let Some(mut tlas) = self.tlas.take() {
                tlas.destroy_mut(resource_ctx, device_ctx);
            }
            if self.capabilities.tlas {
                assets.release_all_blas(resource_ctx, device_ctx);
            }
        }
        if !target.gpu_scene {
            if let Some(gpu_scene) = self.gpu_scene.take() {
                gpu_scene.destroy(resource_ctx, device_ctx);
            }
        }

        // 再创建新启用的服务。
        if target.gpu_scene && self.gpu_scene.is_none() {
            self.gpu_scene = Some(GpuSceneService::new(resource_ctx, current_frame_id));
        }
        if target.tlas && self.tlas.is_none() {
            self.tlas = Some(SceneTlas::new());
        }
        if target.sky_importance_distribution && self.sky_distribution.is_none() {
            self.sky_distribution = Some(GpuSkyStore::new(
                resource_ctx,
                immediate_ctx,
                self.sky_fallback.srv_handle(),
                current_frame_id,
            ));
        }

        self.capabilities = target;
    }

    pub(crate) fn begin_frame(&mut self, current_frame_id: u64) {
        if let Some(sky) = self.sky_distribution.as_mut() {
            sky.begin_frame(current_frame_id);
        }
        if let Some(scene) = self.gpu_scene.as_mut() {
            scene.begin_frame(current_frame_id);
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
        assets: &AssetSystem,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        queue_ctx: GfxQueueCtx<'_>,
        registry: &mut GfxResourceRegistry,
        queue: &mut TransferUploadQueue,
    ) {
        let sky = world.sky_state();
        self.sky_brightness = if sky.enabled { sky.brightness } else { 0.0 };
        let Some(sky_store) = self.sky_distribution.as_mut() else {
            return;
        };
        sky_store.apply_scene_sky_state(sky, registry);
        if let Some(texture) = sky.texture {
            if let Some(data) = assets.texture_data(texture) {
                sky_store.observe_texture_loaded(texture, data, registry);
            }
        }
        sky_store.submit_completed_builds(resource_ctx, device_ctx, queue_ctx, queue);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_render_data(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        frame_id: u64,
        frame_label: FrameLabel,
        scene: &GameWorld,
        assets: &AssetSystem,
        instance_changes: &IndexSet<NodeHandle>,
    ) -> bool {
        let sky_state = scene.sky_state();
        self.sky_brightness = if sky_state.enabled { sky_state.brightness } else { 0.0 };

        let (environment_binding, sky_changed) = if let Some(sky_store) = self.sky_distribution.as_mut() {
            let sky_update = sky_store.update_sky_binding(assets);
            (EnvironmentBinding { sky: sky_update.binding }, sky_update.changed)
        } else {
            let srv_handle = sky_state
                .enabled
                .then_some(sky_state.texture)
                .flatten()
                .and_then(|texture| assets.texture_binding(texture))
                .unwrap_or_else(|| self.sky_fallback.srv_handle());
            (
                EnvironmentBinding {
                    sky: EnvironmentSkyBinding {
                        srv_handle,
                        sampler: gpu::engine::bindless::ESamplerType_LinearRepeatClamp,
                        distribution_device_address: 0,
                        distribution_width: 0,
                        distribution_height: 0,
                        distribution_enabled: 0,
                        distribution_version: 0,
                    },
                },
                false,
            )
        };

        let Some(gpu_scene) = self.gpu_scene.as_mut() else {
            return sky_changed;
        };
        gpu_scene.prepare(
            GpuScenePrepareArgs {
                resource_ctx,
                device_ctx,
                immediate_ctx,
                cmd,
                barrier_mask,
                frame_id,
                frame_label,
                scene,
                assets,
                instance_changes,
                environment_binding,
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
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        shader_binding_system: &mut ShaderBindingSystem,
        gfx_resource_registry: &mut GfxResourceRegistry,
    ) {
        if let Some(mut tlas) = self.tlas.take() {
            tlas.destroy_mut(resource_ctx, device_ctx);
        }
        if let Some(gpu_scene) = self.gpu_scene.take() {
            gpu_scene.destroy(resource_ctx, device_ctx);
        }
        if let Some(mut sky_store) = self.sky_distribution.take() {
            sky_store.stop_worker();
            sky_store.destroy_gpu_resources(resource_ctx, gfx_resource_registry);
        }
        self.empty_scene_ubo.destroy_mut(resource_ctx, DestroyReason::Shutdown);
        self.sky_fallback.destroy_mut(
            resource_ctx,
            device_ctx,
            gfx_resource_registry,
            shader_binding_system,
            DestroyReason::Shutdown,
        );
    }
}
