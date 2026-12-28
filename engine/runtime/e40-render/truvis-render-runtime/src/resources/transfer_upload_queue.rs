use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ash::vk;

use truvis_asset::handle::TextureAssetHandle;
use truvis_asset::texture::TextureData;
use truvis_gfx::commands::barrier::GfxBufferBarrier;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::buffer::GfxBuffer;
use truvis_gfx::resources::image::{GfxImage, GfxImageCreateInfo};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_shader_binding::gpu;

use super::upload_queue::TimelineUploadQueue;

/// 可提交到共享 transfer queue 的 Alias distribution。
pub(crate) struct SkyDistributionBuild {
    pub(crate) request_id: u64,
    pub(crate) texture: TextureAssetHandle,
    pub(crate) source_width: u32,
    pub(crate) source_height: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) entries: Vec<gpu::engine::scene::SkyDistributionEntry>,
    pub(crate) cpu_build_elapsed: Duration,
}

/// 已完成的 scene texture image 上传。
pub(crate) struct CompletedTextureUpload {
    pub(crate) handle: TextureAssetHandle,
    pub(crate) image: GfxImage,
}

/// timeline 已确认完成的 sky distribution buffer。
pub(crate) struct CompletedSkyDistributionUpload {
    pub(crate) request_id: u64,
    pub(crate) texture: TextureAssetHandle,
    pub(crate) source_width: u32,
    pub(crate) source_height: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) cpu_build_elapsed: Duration,
    pub(crate) upload_elapsed: Duration,
    pub(crate) buffer: GfxBuffer,
}

#[derive(Default)]
pub(crate) struct GpuAssetUploadCompletions {
    pub(crate) textures: VecDeque<CompletedTextureUpload>,
    pub(crate) sky_distributions: VecDeque<CompletedSkyDistributionUpload>,
}

enum PendingAssetUpload {
    Texture {
        staging_buffer: GfxBuffer,
        handle: TextureAssetHandle,
        image: GfxImage,
    },
    SkyDistribution {
        staging_buffer: GfxBuffer,
        request_id: u64,
        texture: TextureAssetHandle,
        source_width: u32,
        source_height: u32,
        width: u32,
        height: u32,
        cpu_build_elapsed: Duration,
        upload_started_at: Instant,
        buffer: GfxBuffer,
    },
}

/// 共享异步资产传输队列（纹理与天空重要性分布复用同一 `TimelineUploadQueue`）。
pub(crate) struct TransferUploadQueue {
    inner: TimelineUploadQueue<PendingAssetUpload>,
}

impl TransferUploadQueue {
    pub(crate) fn new(gfx: &Gfx) -> Self {
        Self {
            inner: TimelineUploadQueue::new(gfx, gfx.transfer_queue().queue_family().clone(), "RenderAssetTransfer"),
        }
    }

    pub(crate) fn submit_texture(
        &mut self,
        gfx: &Gfx,
        handle: TextureAssetHandle,
        data: &TextureData,
    ) -> anyhow::Result<()> {
        let _span = tracy_client::span!("TransferUploadQueue::submit_texture");
        let target_value = self.inner.prepare_submission()?;
        let extent = data.extent();
        let image_info = GfxImageCreateInfo::new_image_2d_info(
            vk::Extent2D {
                width: extent.width,
                height: extent.height,
            },
            data.format(),
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
        );
        let image = GfxImage::new(
            gfx,
            &image_info,
            &vk_mem::AllocationCreateInfo {
                usage: vk_mem::MemoryUsage::AutoPreferDevice,
                ..Default::default()
            },
            "AssetTexture",
        );
        let command_buffer = self.inner.alloc_command_buffer(gfx, "AssetTextureUploadCmd");
        command_buffer.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "AssetTextureUpload");
        let staging_buffer = image.transfer_data(gfx, &command_buffer, data.as_bytes());
        command_buffer.end();

        self.inner.submit(
            gfx.transfer_queue(),
            target_value,
            command_buffer,
            PendingAssetUpload::Texture {
                staging_buffer,
                handle,
                image,
            },
        );
        Ok(())
    }

    pub(crate) fn submit_sky_distribution(&mut self, gfx: &Gfx, build: &SkyDistributionBuild) -> anyhow::Result<()> {
        let _span = tracy_client::span!("TransferUploadQueue::submit_sky_distribution");
        let byte_size = std::mem::size_of_val(build.entries.as_slice()) as vk::DeviceSize;
        anyhow::ensure!(byte_size > 0, "sky distribution upload must contain at least one entry");
        let target_value = self.inner.prepare_submission()?;

        let buffer = GfxBuffer::new(
            gfx,
            byte_size,
            vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
            None,
            false,
            "SkyDistribution",
        );
        let mut staging_buffer = GfxBuffer::new_stage_buffer(gfx, byte_size, "SkyDistributionStage");
        staging_buffer.transfer_data_by_mmap(gfx, &build.entries);

        let command_buffer = self.inner.alloc_command_buffer(gfx, "SkyDistributionUploadCmd");
        command_buffer.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, "SkyDistributionUpload");
        command_buffer.cmd_copy_buffer(
            &staging_buffer,
            &buffer,
            &[vk::BufferCopy {
                size: byte_size,
                ..Default::default()
            }],
        );
        let barrier = GfxBufferBarrier::new()
            .src_mask(vk::PipelineStageFlags2::TRANSFER, vk::AccessFlags2::TRANSFER_WRITE)
            .dst_mask(vk::PipelineStageFlags2::ALL_COMMANDS, vk::AccessFlags2::SHADER_READ)
            .buffer(buffer.vk_buffer(), 0, byte_size);
        command_buffer.buffer_memory_barrier(vk::DependencyFlags::empty(), std::slice::from_ref(&barrier));
        command_buffer.end();

        let upload_started_at = Instant::now();
        self.inner.submit(
            gfx.transfer_queue(),
            target_value,
            command_buffer,
            PendingAssetUpload::SkyDistribution {
                staging_buffer,
                request_id: build.request_id,
                texture: build.texture,
                source_width: build.source_width,
                source_height: build.source_height,
                width: build.width,
                height: build.height,
                cpu_build_elapsed: build.cpu_build_elapsed,
                upload_started_at,
                buffer,
            },
        );
        Ok(())
    }

    pub(crate) fn poll(&mut self, gfx: &Gfx) -> GpuAssetUploadCompletions {
        let _span = tracy_client::span!("TransferUploadQueue::poll");
        let mut completed = GpuAssetUploadCompletions::default();
        for item in self.inner.poll(gfx) {
            match item {
                PendingAssetUpload::Texture {
                    staging_buffer,
                    handle,
                    image,
                } => {
                    staging_buffer.destroy(gfx, DestroyReason::DeferredCleanup);
                    completed.textures.push_back(CompletedTextureUpload { handle, image });
                }
                PendingAssetUpload::SkyDistribution {
                    staging_buffer,
                    request_id,
                    texture,
                    source_width,
                    source_height,
                    width,
                    height,
                    cpu_build_elapsed,
                    upload_started_at,
                    buffer,
                } => {
                    staging_buffer.destroy(gfx, DestroyReason::DeferredCleanup);
                    completed.sky_distributions.push_back(CompletedSkyDistributionUpload {
                        request_id,
                        texture,
                        source_width,
                        source_height,
                        width,
                        height,
                        cpu_build_elapsed,
                        upload_elapsed: upload_started_at.elapsed(),
                        buffer,
                    });
                }
            }
        }
        completed
    }

    #[inline]
    pub(crate) fn graphics_wait(&self) -> Option<(vk::Semaphore, u64)> {
        self.inner.completed_wait()
    }

    pub(crate) fn shutdown(&mut self, gfx: &Gfx) {
        self.inner.shutdown(gfx, |item, reason| match item {
            PendingAssetUpload::Texture {
                staging_buffer,
                image,
                ..
            } => {
                staging_buffer.destroy(gfx, reason);
                image.destroy(gfx, reason);
            }
            PendingAssetUpload::SkyDistribution {
                staging_buffer,
                buffer,
                ..
            } => {
                staging_buffer.destroy(gfx, reason);
                buffer.destroy(gfx, reason);
            }
        });
    }
}
