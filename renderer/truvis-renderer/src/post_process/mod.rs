//! 全渲染模式唯一公用的显示后处理管线与共享 SDR 输出目标（构造即就绪）。

pub(crate) mod auto_exposure;
pub(crate) mod image_clear;
pub(crate) mod resolve;
pub(crate) mod sdr;
pub(crate) mod settings;

use ash::vk;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, SingleImageTarget, TargetImageDesc};
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx};
use truvis_renderer_shader_binding::gpu;

use self::auto_exposure::{AutoExposurePass, AutoExposureRgPass, ExposureStage};
use self::image_clear::{ImageClearPass, ImageClearRgPass};
use self::sdr::SdrPass;
use self::sdr::SdrRgPass;
pub(crate) use self::settings::{ExposureMode, SdrPostProcessSettings};
use crate::modes::{ExposureAdaptation, ModeHdrOutput};

/// 本次 graph 的显示状态候选；只在对应 queue submit 正常返回后交回 `SharedPostProcess`。
#[must_use]
pub(crate) struct SdrFrameCommit {
    initialized: bool,
    exposure_mode: ExposureMode,
    pending_snap: bool,
}

/// 跨模式唯一公用后处理与唯一 SDR 目标 owner。
pub(crate) struct SharedPostProcess {
    sdr: SdrPass,
    meter: AutoExposurePass,
    clear: ImageClearPass,
    histogram: SingleImageTarget,
    exposure: SingleImageTarget,
    lut: SingleImageTarget,
    sdr_targets: PerFrameImageSet,
    initialized: bool,
    last_exposure_mode: Option<ExposureMode>,
    pending_snap: bool,
}

impl SharedPostProcess {
    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>) -> Self {
        let frame_id = ctx.frame_timing.frame_id();
        let histogram = SingleImageTarget::new(
            ctx.gfx,
            ctx.images,
            TargetImageDesc {
                name_prefix: "exposure-histogram",
                extent: vk::Extent2D { width: 256, height: 1 },
                format: vk::Format::R32_UINT,
                usage: vk::ImageUsageFlags::STORAGE,
            },
            frame_id,
        );
        let exposure = SingleImageTarget::new(
            ctx.gfx,
            ctx.images,
            TargetImageDesc {
                name_prefix: "exposure-history",
                extent: vk::Extent2D { width: 1, height: 1 },
                format: vk::Format::R32G32B32A32_SFLOAT,
                usage: vk::ImageUsageFlags::STORAGE,
            },
            frame_id,
        );
        let lut = SingleImageTarget::new(
            ctx.gfx,
            ctx.images,
            TargetImageDesc {
                name_prefix: "agx-default-lut",
                extent: vk::Extent2D {
                    width: 1024,
                    height: 32,
                },
                format: vk::Format::R16G16B16A16_SFLOAT,
                usage: vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            },
            frame_id,
        );
        let image = ctx.images.get_image(lut.target().image).unwrap();
        let staging = ctx.gfx.one_time_exec(
            |cmd| image.transfer_data(ctx.gfx, cmd, include_bytes!("../../resources/agx-default.rgba16f")),
            "upload-agx-lut",
        );
        staging.destroy(ctx.gfx, DestroyReason::ScopeDrop);

        let extent = ctx.present.swapchain_image_info().image_extent;
        let format = ctx.frame_state().hdr_color_format;
        let sdr_targets = Self::create_sdr_targets(ctx.gfx, ctx.images, extent, format, frame_id);

        let global_sets = ctx.bindings.global_descriptor_sets();
        Self {
            sdr: SdrPass::new(ctx.gfx, global_sets),
            meter: AutoExposurePass::new(ctx.gfx, global_sets),
            clear: ImageClearPass::new(ctx.gfx, global_sets),
            histogram,
            exposure,
            lut,
            sdr_targets,
            initialized: false,
            last_exposure_mode: None,
            pending_snap: true,
        }
    }

    fn create_sdr_targets(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        extent: vk::Extent2D,
        format: vk::Format,
        frame_id: u64,
    ) -> PerFrameImageSet {
        PerFrameImageSet::new(
            gfx,
            images,
            TargetImageDesc {
                name_prefix: "shared-sdr-target",
                extent,
                format,
                usage: vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        )
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        self.sdr_targets.destroy(ctx.gfx, ctx.images, DestroyReason::Resize);
        let extent = ctx.present.swapchain_image_info().image_extent;
        let format = ctx.frame_state().hdr_color_format;
        self.sdr_targets = Self::create_sdr_targets(ctx.gfx, ctx.images, extent, format, ctx.frame_timing.frame_id());
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.sdr.destroy(gfx);
        self.meter.destroy(gfx);
        self.clear.destroy(gfx);
        self.sdr_targets.destroy(gfx, images, DestroyReason::Shutdown);
        for target in [&mut self.histogram, &mut self.exposure, &mut self.lut] {
            target.destroy(gfx, images, DestroyReason::Shutdown);
        }
    }

    pub(crate) fn notify_mode_switched(&mut self) {
        self.pending_snap = true;
    }

    pub(crate) fn sdr_target(&self, frame_label: FrameLabel) -> ImageTarget {
        self.sdr_targets.target(frame_label)
    }

    pub(crate) fn finish_rendered_frame(&mut self, commit: SdrFrameCommit) {
        self.initialized = commit.initialized;
        self.last_exposure_mode = Some(commit.exposure_mode);
        self.pending_snap = commit.pending_snap;
    }

    pub(crate) fn contribute_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &RenderFrameCtx<'a>,
        settings: SdrPostProcessSettings,
        input: Option<ModeHdrOutput>,
    ) -> SdrFrameCommit {
        let exposure_mode = settings.exposure.mode;
        let mut commit = SdrFrameCommit {
            initialized: self.initialized,
            exposure_mode,
            pending_snap: self.pending_snap || self.last_exposure_mode != Some(exposure_mode),
        };

        let frame_label = frame.frame_timing.frame_label();
        let sdr_target_info = self.sdr_targets.target(frame_label);
        let sdr_image = graph.import_image(
            "shared-sdr-target",
            sdr_target_info.image,
            Some(sdr_target_info.view),
            sdr_target_info.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        graph.export_image(sdr_image, RgImageState::SHADER_READ_FRAGMENT, None);

        let Some(hdr) = input else {
            graph.add_pass(
                "shared-sdr-clear",
                ImageClearRgPass {
                    clear_pass: &self.clear,
                    frame: *frame,
                    dst_image: sdr_image,
                    image_extent: sdr_target_info.extent,
                    clear_color: glam::Vec4::ZERO,
                },
            );
            return commit;
        };

        let exposure_target = self.exposure.target();
        let exposure = graph.import_image(
            "exposure-history",
            exposure_target.image,
            Some(exposure_target.view),
            exposure_target.format,
            if self.initialized {
                RgImageState::STORAGE_READ_WRITE_COMPUTE
            } else {
                RgImageState::UNDEFINED_TOP
            },
            None,
        );
        if !self.initialized {
            graph.add_pass(
                "exposure-initialize",
                ImageClearRgPass {
                    clear_pass: &self.clear,
                    frame: *frame,
                    dst_image: exposure,
                    image_extent: exposure_target.extent,
                    clear_color: glam::Vec4::ZERO,
                },
            );
            commit.initialized = true;
        }

        let metering =
            hdr.policy.update_auto_exposure && settings.exposure.mode == ExposureMode::Auto && !settings.exposure.locked;
        if metering {
            let target = self.histogram.target();
            let histogram = graph.import_image(
                "exposure-histogram",
                target.image,
                Some(target.view),
                target.format,
                RgImageState::STORAGE_READ_COMPUTE,
                None,
            );
            let instant = (commit.pending_snap || hdr.policy.adaptation == ExposureAdaptation::InstantSnap) as u32;
            for (stage, name) in [
                (ExposureStage::Clear, "exposure-clear"),
                (ExposureStage::Histogram, "exposure-histogram"),
                (ExposureStage::Reduce, "exposure-reduce"),
            ] {
                let params = gpu::renderer::render_passes::auto_exposure::PushConstant {
                    image_size: glam::uvec2(hdr.extent.width, hdr.extent.height).into(),
                    metering_mode: settings.exposure.metering as u32,
                    instant,
                    low_percentile: settings.exposure.low_percentile,
                    high_percentile: settings.exposure.high_percentile,
                    min_ev: settings.exposure.min_ev,
                    max_ev: settings.exposure.max_ev,
                    delta_seconds: frame.frame_timing.delta_time_s(),
                    darken_seconds: settings.exposure.darken_seconds,
                    brighten_seconds: settings.exposure.brighten_seconds,
                    _padding_0: 0,
                };
                graph.add_pass(
                    name,
                    AutoExposureRgPass {
                        pass: &self.meter,
                        stage,
                        frame: *frame,
                        source: hdr.image,
                        histogram,
                        exposure,
                        params,
                    },
                );
            }
            commit.pending_snap = false;
        }

        let lut_target = self.lut.target();
        let lut = graph.import_image(
            "agx-lut",
            lut_target.image,
            Some(lut_target.view),
            lut_target.format,
            RgImageState::SHADER_READ_COMPUTE,
            None,
        );
        graph.add_pass(
            "hdr-to-sdr",
            SdrRgPass {
                sdr_pass: &self.sdr,
                frame: *frame,
                src_image: hdr.image,
                dst_image: sdr_image,
                src_image_extent: hdr.extent,
                dst_image_extent: sdr_target_info.extent,
                radiance_channel: hdr.policy.apply_display_transform,
                post_process: settings,
                exposure,
                agx_lut: lut,
            },
        );
        graph.export_image(exposure, RgImageState::STORAGE_READ_WRITE_COMPUTE, None);
        commit
    }
}
