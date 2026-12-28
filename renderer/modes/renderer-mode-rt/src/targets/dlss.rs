use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::commands::barrier::GfxImageBarrier;
use truvis_gfx::gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::realtime_rt::RR_FAR_HIT_DISTANCE;

pub struct DlssSrInputTargets {
    depth: PerFrameImageSet,
    motion_vectors: PerFrameImageSet,
}

impl DlssSrInputTargets {
    pub const DEPTH_FORMAT: vk::Format = vk::Format::R32_SFLOAT;
    pub const MOTION_VECTOR_FORMAT: vk::Format = vk::Format::R32G32_SFLOAT;

    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self {
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        let depth = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "dlss-depth",
                format: Self::DEPTH_FORMAT,
                extent: frame_state.render_extent,
                usage,
            },
            frame_id,
        );
        let motion_vectors = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "dlss-motion-vectors",
                format: Self::MOTION_VECTOR_FORMAT,
                extent: frame_state.render_extent,
                usage,
            },
            frame_id,
        );
        Self { depth, motion_vectors }
    }

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) {
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, frame_state, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    ) {
        PerFrameImageSet::destroy_all(
            &mut [&mut self.depth, &mut self.motion_vectors],
            resource_ctx,
            device_ctx,
            gfx_resource_registry,
            reason,
        );
    }

    #[inline]
    pub fn depth(&self, frame_label: FrameLabel) -> ImageTarget {
        self.depth.target(frame_label)
    }

    #[inline]
    pub fn motion_vectors(&self, frame_label: FrameLabel) -> ImageTarget {
        self.motion_vectors.target(frame_label)
    }
}

impl Drop for DlssSrInputTargets {
    fn drop(&mut self) {
        debug_assert!(self.depth.images().iter().all(|img| img.is_null()));
        debug_assert!(self.motion_vectors.images().iter().all(|img| img.is_null()));
    }
}

pub struct DlssRrInputTargets {
    diffuse_albedo: PerFrameImageSet,
    specular_albedo: PerFrameImageSet,
    specular_hit_distance: PerFrameImageSet,
}

impl DlssRrInputTargets {
    pub const ALBEDO_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub const SPECULAR_HIT_DISTANCE_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self {
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        let diffuse_albedo = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "dlss-rr-diffuse-albedo",
                format: Self::ALBEDO_FORMAT,
                extent: frame_state.render_extent,
                usage,
            },
            frame_id,
        );
        let specular_albedo = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "dlss-rr-specular-albedo",
                format: Self::ALBEDO_FORMAT,
                extent: frame_state.render_extent,
                usage,
            },
            frame_id,
        );
        let specular_hit_distance = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "dlss-rr-specular-hit-distance",
                format: Self::SPECULAR_HIT_DISTANCE_FORMAT,
                extent: frame_state.render_extent,
                usage: usage | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC,
            },
            frame_id,
        );

        immediate_ctx.one_time_exec(
            |cmd| {
                for handle in *specular_hit_distance.images() {
                    let image = gfx_resource_registry.get_image(handle).expect("RR hit distance image missing");
                    cmd.image_memory_barrier(
                        vk::DependencyFlags::empty(),
                        &[GfxImageBarrier::default()
                            .image(image.handle())
                            .src_mask(vk::PipelineStageFlags2::TOP_OF_PIPE, vk::AccessFlags2::empty())
                            .dst_mask(vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE)
                            .layout_transfer(vk::ImageLayout::GENERAL, vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .image_aspect_flag(vk::ImageAspectFlags::COLOR)],
                    );
                    unsafe {
                        device_ctx.device().cmd_clear_color_image(
                            cmd.vk_handle(),
                            image.handle(),
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            &vk::ClearColorValue {
                                float32: [RR_FAR_HIT_DISTANCE; 4],
                            },
                            &[vk::ImageSubresourceRange::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .level_count(1)
                                .layer_count(1)],
                        );
                    }
                    cmd.image_memory_barrier(
                        vk::DependencyFlags::empty(),
                        &[GfxImageBarrier::default()
                            .image(image.handle())
                            .src_mask(vk::PipelineStageFlags2::CLEAR, vk::AccessFlags2::TRANSFER_WRITE)
                            .dst_mask(
                                vk::PipelineStageFlags2::ALL_COMMANDS,
                                vk::AccessFlags2::SHADER_READ | vk::AccessFlags2::SHADER_WRITE,
                            )
                            .layout_transfer(vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::GENERAL)
                            .image_aspect_flag(vk::ImageAspectFlags::COLOR)],
                    );
                }
            },
            "initialize-rr-hit-distance",
        );

        Self {
            diffuse_albedo,
            specular_albedo,
            specular_hit_distance,
        }
    }

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) {
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, frame_state, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    ) {
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.diffuse_albedo,
                &mut self.specular_albedo,
                &mut self.specular_hit_distance,
            ],
            resource_ctx,
            device_ctx,
            gfx_resource_registry,
            reason,
        );
    }

    #[inline]
    pub fn diffuse_albedo(&self, frame_label: FrameLabel) -> ImageTarget {
        self.diffuse_albedo.target(frame_label)
    }

    #[inline]
    pub fn specular_albedo(&self, frame_label: FrameLabel) -> ImageTarget {
        self.specular_albedo.target(frame_label)
    }

    #[inline]
    pub fn specular_hit_distance(&self, frame_label: FrameLabel) -> ImageTarget {
        self.specular_hit_distance.target(frame_label)
    }
}

impl Drop for DlssRrInputTargets {
    fn drop(&mut self) {
        debug_assert!(self.diffuse_albedo.images().iter().all(|img| img.is_null()));
        debug_assert!(self.specular_albedo.images().iter().all(|img| img.is_null()));
        debug_assert!(self.specular_hit_distance.images().iter().all(|img| img.is_null()));
    }
}
