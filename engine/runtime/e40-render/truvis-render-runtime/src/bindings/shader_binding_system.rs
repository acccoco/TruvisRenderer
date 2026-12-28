use truvis_gfx::gfx::Gfx;
use truvis_render_graph::{GfxImageRegistry, GfxImageViewHandle};

use crate::bindings::bindless_manager::{BindlessManager, BindlessSrvHandle};
use crate::bindings::global_descriptor_sets::GlobalDescriptorSets;
use crate::bindings::sampler_manager::RenderSamplerManager;

/// shader-visible binding 系统的长期 owner。
pub struct ShaderBindingSystem {
    global_descriptor_sets: GlobalDescriptorSets,
    bindless_manager: BindlessManager,
    sampler_manager: RenderSamplerManager,
}

impl ShaderBindingSystem {
    pub fn new(gfx: &Gfx) -> Self {
        let _span = tracy_client::span!("ShaderBindingSystem::new");
        let bindless_manager = BindlessManager::new();
        let global_descriptor_sets = GlobalDescriptorSets::new(gfx);
        let sampler_manager = RenderSamplerManager::new(gfx, global_descriptor_sets.sampler_set());

        Self {
            global_descriptor_sets,
            bindless_manager,
            sampler_manager,
        }
    }

    pub fn destroy(self, gfx: &Gfx) {
        self.sampler_manager.destroy(gfx);
        self.global_descriptor_sets.destroy(gfx);
    }

    #[inline]
    pub fn reclaim_retired_slots(&mut self, frame_id: u64) {
        self.bindless_manager.reclaim_retired_slots(frame_id);
    }

    #[inline]
    pub fn prepare_render_data(&mut self, gfx: &Gfx, images: &GfxImageRegistry) {
        self.bindless_manager.prepare_render_data(gfx, images, self.global_descriptor_sets.bindless_set());
    }

    #[inline]
    pub fn register_srv(&mut self, image_view_handle: GfxImageViewHandle, frame_id: u64) {
        self.bindless_manager.register_srv(image_view_handle, frame_id);
    }

    #[inline]
    pub fn unregister_srv(&mut self, image_view_handle: GfxImageViewHandle, frame_id: u64) {
        self.bindless_manager.unregister_srv(image_view_handle, frame_id);
    }

    #[inline]
    pub fn get_shader_srv_handle(&self, image_view_handle: GfxImageViewHandle) -> BindlessSrvHandle {
        self.bindless_manager.get_shader_srv_handle(image_view_handle)
    }

    #[inline]
    pub fn global_descriptor_sets(&self) -> &GlobalDescriptorSets {
        &self.global_descriptor_sets
    }
}
