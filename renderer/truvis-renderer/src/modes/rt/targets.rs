//! 合并后的 Realtime RT 图像目标与 SHARC 世界空间缓存 buffer。

use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::commands::barrier::GfxImageBarrier;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::realtime_rt::RR_FAR_HIT_DISTANCE;

/// 单帧 RT 输出、GBuffer 与 DLSS SR/RR 输入目标集合（统一随 `render_extent` 重建）。
pub(crate) struct RtTargets {
    single_frame_rt: PerFrameImageSet,
    gbuffer_a: PerFrameImageSet,
    gbuffer_b: PerFrameImageSet,
    gbuffer_c: PerFrameImageSet,
    depth: PerFrameImageSet,
    motion_vectors: PerFrameImageSet,
    rr_diffuse_albedo: PerFrameImageSet,
    rr_specular_albedo: PerFrameImageSet,
    rr_specular_hit_distance: PerFrameImageSet,
}

impl RtTargets {
    pub(crate) const GBUFFER_A_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const GBUFFER_B_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const GBUFFER_C_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;
    pub(crate) const DEPTH_FORMAT: vk::Format = vk::Format::R32_SFLOAT;
    pub(crate) const MOTION_VECTOR_FORMAT: vk::Format = vk::Format::R32G32_SFLOAT;
    pub(crate) const RR_ALBEDO_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
    pub(crate) const RR_HIT_DISTANCE_FORMAT: vk::Format = vk::Format::R32_SFLOAT;

    pub(crate) fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: FrameRenderState,
        frame_id: u64,
    ) -> Self {
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED;
        let extent = frame_state.render_extent;
        let make = |images: &mut GfxImageRegistry, name_prefix, format, usage| {
            PerFrameImageSet::new(
                gfx,
                images,
                TargetImageDesc {
                    name_prefix,
                    format,
                    extent,
                    usage,
                },
                frame_id,
            )
        };

        let single_frame_rt =
            make(images, "single-frame-rt", frame_state.hdr_color_format, usage | vk::ImageUsageFlags::TRANSFER_SRC);
        let gbuffer_a = make(images, "gbuffer-a", Self::GBUFFER_A_FORMAT, usage);
        let gbuffer_b = make(images, "gbuffer-b", Self::GBUFFER_B_FORMAT, usage);
        let gbuffer_c = make(images, "gbuffer-c", Self::GBUFFER_C_FORMAT, usage);
        let depth = make(images, "dlss-depth", Self::DEPTH_FORMAT, usage);
        let motion_vectors = make(images, "dlss-motion-vectors", Self::MOTION_VECTOR_FORMAT, usage);
        let rr_diffuse_albedo = make(images, "dlss-rr-diffuse-albedo", Self::RR_ALBEDO_FORMAT, usage);
        let rr_specular_albedo = make(images, "dlss-rr-specular-albedo", Self::RR_ALBEDO_FORMAT, usage);
        let rr_specular_hit_distance = make(
            images,
            "dlss-rr-specular-hit-distance",
            Self::RR_HIT_DISTANCE_FORMAT,
            usage | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC,
        );

        gfx.one_time_exec(
            |cmd| {
                for handle in *rr_specular_hit_distance.images() {
                    let image = images.get_image(handle).expect("RR hit distance image missing");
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
                        gfx.gfx_device().cmd_clear_color_image(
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
            single_frame_rt,
            gbuffer_a,
            gbuffer_b,
            gbuffer_c,
            depth,
            motion_vectors,
            rr_diffuse_albedo,
            rr_specular_albedo,
            rr_specular_hit_distance,
        }
    }

    pub(crate) fn rebuild(
        &mut self,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        frame_state: FrameRenderState,
        frame_id: u64,
    ) {
        self.destroy(gfx, images, DestroyReason::Resize);
        *self = Self::new(gfx, images, frame_state, frame_id);
    }

    pub(crate) fn destroy(&mut self, gfx: &Gfx, images: &mut GfxImageRegistry, reason: DestroyReason) {
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.single_frame_rt,
                &mut self.gbuffer_a,
                &mut self.gbuffer_b,
                &mut self.gbuffer_c,
                &mut self.depth,
                &mut self.motion_vectors,
                &mut self.rr_diffuse_albedo,
                &mut self.rr_specular_albedo,
                &mut self.rr_specular_hit_distance,
            ],
            gfx,
            images,
            reason,
        );
    }

    #[inline]
    pub(crate) fn single_frame_rt(&self, label: FrameLabel) -> ImageTarget {
        self.single_frame_rt.target(label)
    }
    #[inline]
    pub(crate) fn gbuffer_a(&self, label: FrameLabel) -> ImageTarget {
        self.gbuffer_a.target(label)
    }
    #[inline]
    pub(crate) fn gbuffer_b(&self, label: FrameLabel) -> ImageTarget {
        self.gbuffer_b.target(label)
    }
    #[inline]
    pub(crate) fn gbuffer_c(&self, label: FrameLabel) -> ImageTarget {
        self.gbuffer_c.target(label)
    }
    #[inline]
    pub(crate) fn depth(&self, label: FrameLabel) -> ImageTarget {
        self.depth.target(label)
    }
    #[inline]
    pub(crate) fn motion_vectors(&self, label: FrameLabel) -> ImageTarget {
        self.motion_vectors.target(label)
    }
    #[inline]
    pub(crate) fn rr_diffuse_albedo(&self, label: FrameLabel) -> ImageTarget {
        self.rr_diffuse_albedo.target(label)
    }
    #[inline]
    pub(crate) fn rr_specular_albedo(&self, label: FrameLabel) -> ImageTarget {
        self.rr_specular_albedo.target(label)
    }
    #[inline]
    pub(crate) fn rr_specular_hit_distance(&self, label: FrameLabel) -> ImageTarget {
        self.rr_specular_hit_distance.target(label)
    }
}

impl Drop for RtTargets {
    fn drop(&mut self) {
        debug_assert!(self.single_frame_rt.images().iter().all(|img| img.is_null()));
    }
}

/// SHARC world-space radiance cache 的持久 GPU buffer 集合（不随 FIF / resize 轮转）。
pub(crate) struct SharcTargets {
    hash_entries: GfxBuffer,
    accumulation: GfxBuffer,
    resolved: GfxBuffer,
    resolve_hash_entries: GfxBuffer,
    resolve_history: GfxBuffer,
    capacity: u32,
    destroyed: bool,
}

impl SharcTargets {
    pub(crate) const CAPACITY: u32 = 1 << 22;
    const HASH_ENTRY_SIZE: vk::DeviceSize = 8;
    const VOXEL_DATA_SIZE: vk::DeviceSize = 16;

    pub(crate) fn new(gfx: &Gfx) -> Self {
        let capacity = Self::CAPACITY;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
        let [
            hash_entries,
            accumulation,
            resolved,
            resolve_hash_entries,
            resolve_history,
        ] = [
            (Self::HASH_ENTRY_SIZE, "sharc-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-accumulation"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolved"),
            (Self::HASH_ENTRY_SIZE, "sharc-resolve-hash-entries"),
            (Self::VOXEL_DATA_SIZE, "sharc-resolve-history"),
        ]
        .map(|(element_size, name)| {
            GfxBuffer::new(gfx, capacity as vk::DeviceSize * element_size, usage, None, false, name)
        });
        let targets = Self {
            hash_entries,
            accumulation,
            resolved,
            resolve_hash_entries,
            resolve_history,
            capacity,
            destroyed: false,
        };
        gfx.one_time_exec(
            |cmd| {
                cmd.cmd_fill_buffer(targets.hash_entries.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(targets.accumulation.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
                cmd.cmd_fill_buffer(targets.resolved.vk_buffer(), 0, vk::WHOLE_SIZE, 0);
            },
            "sharc-clear-buffers",
        );
        targets
    }

    pub(crate) fn destroy(&mut self, gfx: &Gfx, reason: DestroyReason) {
        if self.destroyed {
            return;
        }
        for buffer in [
            &mut self.hash_entries,
            &mut self.accumulation,
            &mut self.resolved,
            &mut self.resolve_hash_entries,
            &mut self.resolve_history,
        ] {
            buffer.destroy_mut(gfx, reason);
        }
        self.destroyed = true;
    }

    #[inline]
    pub(crate) fn capacity(&self) -> u32 {
        self.capacity
    }
    #[inline]
    pub(crate) fn hash_entries_buffer(&self) -> vk::Buffer {
        self.hash_entries.vk_buffer()
    }
    #[inline]
    pub(crate) fn accumulation_buffer(&self) -> vk::Buffer {
        self.accumulation.vk_buffer()
    }
    #[inline]
    pub(crate) fn resolved_buffer(&self) -> vk::Buffer {
        self.resolved.vk_buffer()
    }
    #[inline]
    pub(crate) fn resolve_hash_entries_buffer(&self) -> vk::Buffer {
        self.resolve_hash_entries.vk_buffer()
    }
    #[inline]
    pub(crate) fn resolve_history_buffer(&self) -> vk::Buffer {
        self.resolve_history.vk_buffer()
    }
}

impl Drop for SharcTargets {
    fn drop(&mut self) {
        debug_assert!(self.destroyed, "SharcTargets dropped without explicit destroy");
    }
}
