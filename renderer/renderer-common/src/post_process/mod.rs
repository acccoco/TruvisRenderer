//! 全渲染模式唯一公用的显示后处理管线与共享 SDR 输出目标。

pub mod auto_exposure;
pub mod image_clear;
pub mod resolve;
pub mod sdr;
pub mod settings;

use ash::vk;

use renderer_kit::subsystem::{SubsystemLifecycle, SubsystemRenderCtx};
use renderer_kit::targets::{ImageTarget, PerFrameImageSet, SingleImageTarget, TargetImageDesc};
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageState};
use truvis_render_runtime::{RenderRuntimeInitCtx, RenderRuntimeResizeCtx, RenderRuntimeShutdownCtx};
use truvis_renderer_shader_binding::gpu;

use self::auto_exposure::{AutoExposurePass, AutoExposureRgPass, ExposureStage};
use self::image_clear::{ImageClearPass, ImageClearRgPass};
use self::sdr::{SdrPass, SdrRgPass};
pub use self::settings::{
    ColorGradingSettings, ExposureMode, ExposureSettings, MeteringMode, SdrPostProcessSettings, ToneMappingMode,
};
use crate::mode::{ExposureAdaptation, ModeHdrOutput};

/// 本次 graph 的显示状态候选；只在对应 queue submit 正常返回后交回 `SharedPostProcessSubsystem`。
#[must_use]
pub struct SdrFrameCommit {
    initialized: bool,
    exposure_mode: ExposureMode,
    pending_snap: bool,
}

/// 跨模式唯一公用后处理与唯一 SDR 目标 owner。
///
/// 曝光历史按实际提交顺序推进，不随 FIF 轮转；SDR 目标按 FIF 轮转并在 `on_resize` 重建。
#[derive(Default)]
pub struct SharedPostProcessSubsystem {
    settings: SdrPostProcessSettings,
    resources: Option<SharedPostProcessResources>,
    initialized: bool,
    last_exposure_mode: Option<ExposureMode>,
    pending_snap: bool,
}

struct SharedPostProcessResources {
    sdr: SdrPass,
    meter: AutoExposurePass,
    clear: ImageClearPass,
    histogram: SingleImageTarget,
    exposure: SingleImageTarget,
    lut: SingleImageTarget,
    sdr_targets: PerFrameImageSet,
}

impl SharedPostProcessResources {
    fn single_target(
        ctx: &mut RenderRuntimeInitCtx<'_>,
        name: &str,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> SingleImageTarget {
        SingleImageTarget::new(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            TargetImageDesc {
                name_prefix: name,
                extent,
                format,
                usage,
            },
            ctx.frame_timing.frame_id(),
        )
    }

    fn create_sdr_targets(
        resource_ctx: truvis_gfx::gfx::GfxResourceCtx<'_>,
        device_ctx: truvis_gfx::gfx::GfxDeviceCtx<'_>,
        immediate_ctx: truvis_gfx::gfx::GfxImmediateCtx<'_>,
        registry: &mut truvis_render_runtime::resources::gfx_resource_registry::GfxResourceRegistry,
        extent: vk::Extent2D,
        format: vk::Format,
        frame_id: u64,
    ) -> PerFrameImageSet {
        PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            registry,
            TargetImageDesc {
                name_prefix: "shared-sdr-target",
                extent,
                format,
                usage: vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        )
    }

    fn new(ctx: &mut RenderRuntimeInitCtx<'_>) -> Self {
        let histogram = Self::single_target(
            ctx,
            "exposure-histogram",
            vk::Extent2D { width: 256, height: 1 },
            vk::Format::R32_UINT,
            vk::ImageUsageFlags::STORAGE,
        );
        let exposure = Self::single_target(
            ctx,
            "exposure-history",
            vk::Extent2D { width: 1, height: 1 },
            vk::Format::R32G32B32A32_SFLOAT,
            vk::ImageUsageFlags::STORAGE,
        );
        let lut = Self::single_target(
            ctx,
            "agx-default-lut",
            vk::Extent2D {
                width: 1024,
                height: 32,
            },
            vk::Format::R16G16B16A16_SFLOAT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        );
        let image = ctx.gfx_resource_registry.get_image(lut.target().image).unwrap();
        let staging = ctx.immediate_ctx.one_time_exec(
            |cmd| {
                // transfer_data 的同队列 shader 读取可见性已覆盖 compute，保持其只读 layout。
                image.transfer_data(ctx.resource_ctx, cmd, include_bytes!("../../resources/agx-default.rgba16f"))
            },
            "upload-agx-lut",
        );
        staging.destroy(ctx.resource_ctx, DestroyReason::ScopeDrop);

        let extent = ctx.present.swapchain_image_info().image_extent;
        let format = ctx.frame_state.hdr_color_format;
        let sdr_targets = Self::create_sdr_targets(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            extent,
            format,
            ctx.frame_timing.frame_id(),
        );

        Self {
            sdr: SdrPass::new(ctx.device_ctx, ctx.shader_binding_system.global_descriptor_sets()),
            meter: AutoExposurePass::new(ctx.device_ctx, ctx.shader_binding_system.global_descriptor_sets()),
            clear: ImageClearPass::new(ctx.device_ctx, ctx.shader_binding_system.global_descriptor_sets()),
            histogram,
            exposure,
            lut,
            sdr_targets,
        }
    }

    fn rebuild_sdr_targets(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        self.sdr_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Resize,
        );
        let extent = ctx.present.swapchain_image_info().image_extent;
        let format = ctx.frame_state.hdr_color_format;
        self.sdr_targets = Self::create_sdr_targets(
            ctx.resource_ctx,
            ctx.device_ctx,
            ctx.immediate_ctx,
            &mut *ctx.gfx_resource_registry,
            extent,
            format,
            ctx.frame_timing.frame_id(),
        );
    }

    fn destroy(mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        self.sdr.destroy(ctx.device_ctx);
        self.meter.destroy(ctx.device_ctx);
        self.clear.destroy(ctx.device_ctx);
        self.sdr_targets.destroy(
            ctx.resource_ctx,
            ctx.device_ctx,
            &mut *ctx.gfx_resource_registry,
            DestroyReason::Shutdown,
        );
        for target in [&mut self.histogram, &mut self.exposure, &mut self.lut] {
            target.destroy(ctx.resource_ctx, ctx.device_ctx, &mut *ctx.gfx_resource_registry, DestroyReason::Shutdown);
        }
    }
}

impl SubsystemLifecycle for SharedPostProcessSubsystem {
    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>) {
        self.resources = Some(SharedPostProcessResources::new(ctx));
        self.initialized = false;
        self.last_exposure_mode = None;
        self.pending_snap = true;
    }

    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>) {
        if let Some(resources) = self.resources.as_mut() {
            resources.rebuild_sdr_targets(ctx);
        }
    }

    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>) {
        if let Some(resources) = self.resources.take() {
            resources.destroy(ctx);
        }
    }
}

impl SharedPostProcessSubsystem {
    pub fn settings(&self) -> &SdrPostProcessSettings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut SdrPostProcessSettings {
        &mut self.settings
    }

    pub fn normalize_settings(&mut self) {
        self.settings.normalize();
    }

    /// 切换渲染模式后触发一次自动曝光即时收敛，防止跨模式亮度跳变滞后。
    pub fn notify_mode_switched(&mut self) {
        self.pending_snap = true;
    }

    /// 返回当前 FIF 的公用 SDR 输出图像描述（供 `ResolvePass` 与调试缩略图引用）。
    pub fn sdr_target(&self, frame_label: FrameLabel) -> ImageTarget {
        self.resources
            .as_ref()
            .expect("SharedPostProcessSubsystem not initialized")
            .sdr_targets
            .target(frame_label)
    }

    /// 确认已提交的初始化/测光状态；丢弃或提交失败的 graph 不能调用此方法。
    pub fn finish_rendered_frame(&mut self, commit: SdrFrameCommit) {
        self.initialized = commit.initialized;
        self.last_exposure_mode = Some(commit.exposure_mode);
        self.pending_snap = commit.pending_snap;
    }

    /// 将公用后处理（或无输出时的黑屏清理）加入主 RenderGraph，并始终以 `SHADER_READ_FRAGMENT` 导出 `sdr_target`。
    pub fn contribute_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
        input: Option<ModeHdrOutput>,
    ) -> SdrFrameCommit {
        let exposure_mode = self.settings.exposure.mode;
        let mut commit = SdrFrameCommit {
            initialized: self.initialized,
            exposure_mode,
            pending_snap: self.pending_snap || self.last_exposure_mode != Some(exposure_mode),
        };

        let resources = self.resources.as_ref().expect("SharedPostProcessSubsystem not initialized");
        let frame_label = ctx.record_ctx.frame_timing.frame_label();
        let sdr_target_info = resources.sdr_targets.target(frame_label);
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
                    clear_pass: &resources.clear,
                    record_ctx: ctx.record_ctx,
                    dst_image: sdr_image,
                    image_extent: sdr_target_info.extent,
                    clear_color: glam::Vec4::ZERO,
                },
            );
            return commit;
        };

        let exposure_target = resources.exposure.target();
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
                    clear_pass: &resources.clear,
                    record_ctx: ctx.record_ctx,
                    dst_image: exposure,
                    image_extent: exposure_target.extent,
                    clear_color: glam::Vec4::ZERO,
                },
            );
            commit.initialized = true;
        }

        let metering = hdr.policy.update_auto_exposure
            && self.settings.exposure.mode == ExposureMode::Auto
            && !self.settings.exposure.locked;
        if metering {
            let target = resources.histogram.target();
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
                    metering_mode: self.settings.exposure.metering as u32,
                    instant,
                    low_percentile: self.settings.exposure.low_percentile,
                    high_percentile: self.settings.exposure.high_percentile,
                    min_ev: self.settings.exposure.min_ev,
                    max_ev: self.settings.exposure.max_ev,
                    delta_seconds: ctx.record_ctx.frame_timing.delta_time_s(),
                    darken_seconds: self.settings.exposure.darken_seconds,
                    brighten_seconds: self.settings.exposure.brighten_seconds,
                    _padding_0: 0,
                };
                graph.add_pass(
                    name,
                    AutoExposureRgPass {
                        pass: &resources.meter,
                        stage,
                        record_ctx: ctx.record_ctx,
                        source: hdr.image,
                        histogram,
                        exposure,
                        params,
                    },
                );
            }
            commit.pending_snap = false;
        }

        let lut_target = resources.lut.target();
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
                sdr_pass: &resources.sdr,
                record_ctx: ctx.record_ctx,
                src_image: hdr.image,
                dst_image: sdr_image,
                src_image_extent: hdr.extent,
                dst_image_extent: sdr_target_info.extent,
                radiance_channel: hdr.policy.apply_display_transform,
                post_process: self.settings,
                exposure,
                agx_lut: lut,
            },
        );
        // 跨帧导入/导出保持相同状态，覆盖上一帧 reduce 写和 SDR 读，不依赖 FIF slot 等待。
        graph.export_image(exposure, RgImageState::STORAGE_READ_WRITE_COMPUTE, None);
        commit
    }
}
