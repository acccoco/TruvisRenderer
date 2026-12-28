//! Renderer 主视图的 DLSS 配置、逐帧录制和资源生命周期。

mod frame;
mod resources;
mod temporal;

use ash::vk::{self, Handle};
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameInput, RenderUpdateCtx, RenderView};
use truvis_streamline_binding::{StreamlineError, dlss};

pub(crate) use self::frame::{DlssFrame, DlssInputs, DlssRrGuides, SL_INPUT_READ};
use self::resources::DlssTargets;
use self::temporal::DlssSrState;
use crate::settings::DlssOptions;

const VIEWPORT_ID: u32 = 0;

/// 当前帧最终启用的 DLSS feature。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum DlssFeature {
    SuperResolution,
    RayReconstruction,
}

impl DlssOptions {
    #[inline]
    pub(crate) fn active_feature(self) -> Option<DlssFeature> {
        if !self.is_dlss_active() {
            None
        } else if self.is_rr_active() {
            Some(DlssFeature::RayReconstruction)
        } else {
            Some(DlssFeature::SuperResolution)
        }
    }
}

/// release 错误可能发生在部分释放后；保留 feature 归属，禁止把再次调用当成恢复措施。
enum DlssFeatureState {
    Unused,
    Recorded(DlssFeature),
    ReleaseFailed(DlssFeature),
}

/// 构造即就绪的 DLSS 控制器，由 `RealtimeRtMode` 在 RenderThread 串行拥有。
pub(crate) struct Dlss {
    effective: DlssOptions,
    sr_supported: bool,
    rr_supported: bool,
    feature_state: DlssFeatureState,
    sr_state: DlssSrState,
    targets: DlssTargets,
}

impl Dlss {
    pub(crate) fn new(
        ctx: &mut GpuResourceCtx<'_>,
        requested: DlssOptions,
        motion_vectors_invalid_value: f32,
    ) -> Result<Self, StreamlineError> {
        let physical_device = ctx.gfx.physical_device().vk_handle().as_raw();
        // SAFETY: Renderer init 在 RenderThread 串行执行，ctx 提供当前存活 Gfx 的 physical device。
        let (sr_support, rr_support) =
            unsafe { (dlss::query_support(physical_device), dlss::query_rr_support(physical_device)) };
        let sr_supported = sr_support.map(|value| value.supported).unwrap_or(false);
        let rr_supported = rr_support.map(|value| value.supported).unwrap_or(false);

        let mut dlss = Self {
            effective: DlssOptions::NATIVE,
            sr_supported,
            rr_supported,
            feature_state: DlssFeatureState::Unused,
            sr_state: DlssSrState::new(motion_vectors_invalid_value),
            targets: DlssTargets::new(ctx.gfx, ctx.images, ctx.frame_state(), ctx.frame_timing.frame_id()),
        };
        dlss.effective = dlss.effective_options(requested);
        let output_extent = ctx.frame_state().output_extent;
        dlss.reconfigure(output_extent)?;
        let optimal = dlss.optimal_render_extent(output_extent);
        ctx.set_render_extent(optimal);
        Ok(dlss)
    }

    /// 返回 true 表示配置已变更（在 GPU idle 边界重配完成），调用方需重置时域状态。
    pub(crate) fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>, requested: DlssOptions) -> Result<bool, StreamlineError> {
        let previous = self.effective;
        self.effective = self.effective_options(requested);
        let extent = self.optimal_render_extent(ctx.swapchain_extent);
        ctx.set_render_extent(extent);
        if extent != ctx.frame_state().render_extent || previous == self.effective {
            return Ok(false);
        }
        ctx.wait_idle();
        self.reconfigure(ctx.swapchain_extent)?;
        Ok(true)
    }

    pub(crate) fn resize(&mut self, ctx: &mut GpuResourceCtx<'_>) -> Result<(), StreamlineError> {
        let output_extent = ctx.present.swapchain_image_info().image_extent;
        // RenderRuntime 在调用 on_resize 前已经等待 GPU idle。
        self.reconfigure(output_extent)?;
        ctx.set_render_extent(self.optimal_render_extent(output_extent));
        self.targets
            .resize(ctx.gfx, ctx.images, &ctx.frame_state(), ctx.frame_timing.frame_id());
        Ok(())
    }

    /// RR options 同时承载配置和逐帧相机矩阵，必须在本帧 view 确定后、evaluate 前提交。
    pub(crate) fn frame_input(
        &mut self,
        render_view: RenderView,
        frame_state: FrameRenderState,
    ) -> Result<RenderFrameInput, StreamlineError> {
        self.sr_state.update(&render_view, &frame_state, self.effective.is_dlss_active());
        let constants = self.sr_state.constants();
        if self.effective.is_rr_active() {
            // SAFETY: RenderThread 在 evaluate 前提交本帧矩阵，extent 重建已越过 idle 边界，guide 固定 packed。
            unsafe { dlss::set_rr_options(VIEWPORT_ID, self.streamline_rr_options(frame_state.output_extent))? };
        }
        Ok(RenderFrameInput {
            render_view,
            previous_view: self.sr_state.motion_vector_previous_view().unwrap_or(render_view),
            temporal_jitter_px: constants.sampling_jitter_offset,
        })
    }

    /// 冻结本帧 DLSS 调度快照；图像句柄仅在当前帧录制期有效。
    pub(crate) fn prepare_frame(&self, frame_id: u64, frame_label: FrameLabel) -> DlssFrame {
        DlssFrame {
            frame_index: frame_id as u32,
            feature: self.effective.active_feature(),
            constants: self.sr_state.constants(),
            output: self.targets.output(frame_label),
            exposure: self.targets.exposure(),
        }
    }

    /// 在 graph 执行前登记可能创建的 feature，即使录制后来失败也保留释放责任。
    pub(crate) fn begin_recording(&mut self, scheduled_feature: Option<DlssFeature>) {
        let Some(feature) = scheduled_feature else {
            return;
        };
        match self.feature_state {
            DlssFeatureState::Unused => {}
            DlssFeatureState::Recorded(previous) => {
                assert_eq!(previous, feature, "DLSS feature must be released before recording a different feature");
            }
            DlssFeatureState::ReleaseFailed(feature) => {
                panic!("cannot record DLSS {feature:?} after release failed");
            }
        }
        self.feature_state = DlssFeatureState::Recorded(feature);
    }

    pub(crate) fn reset(&mut self) {
        self.sr_state.request_reset();
    }

    /// 只在 queue submit 正常返回后确认时域状态。
    pub(crate) fn finish_rendered_frame(&mut self, scene_submitted: bool, evaluated: bool) {
        self.sr_state.finish_rendered_frame(scene_submitted, evaluated);
    }

    #[inline]
    pub(crate) fn output_target(&self, frame_label: FrameLabel) -> renderer_kit::targets::ImageTarget {
        self.targets.output(frame_label)
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) -> Result<(), StreamlineError> {
        self.release_feature()?;
        self.targets.destroy(gfx, images);
        Ok(())
    }

    fn effective_options(&self, requested: DlssOptions) -> DlssOptions {
        let mut options = requested;
        if !self.sr_supported {
            options = DlssOptions::NATIVE;
        } else if options.dlss_rr_enabled && !self.rr_supported {
            options.dlss_rr_enabled = false;
        }
        options
    }

    fn optimal_render_extent(&self, output_extent: vk::Extent2D) -> vk::Extent2D {
        if matches!(
            self.effective.dlss_sr_mode,
            crate::settings::DlssSrMode::Off | crate::settings::DlssSrMode::Dlaa
        ) {
            return output_extent;
        }
        // SAFETY: 本状态仅由 RenderThread 在 Gfx/Streamline 存活期串行访问。
        let result = unsafe {
            if self.effective.is_rr_active() {
                dlss::get_rr_optimal_settings(self.streamline_rr_options(output_extent))
            } else {
                dlss::get_optimal_settings(self.streamline_sr_options(output_extent))
            }
        };
        match result {
            Ok(settings) if settings.optimal_render_width > 0 && settings.optimal_render_height > 0 => vk::Extent2D {
                width: settings.optimal_render_width,
                height: settings.optimal_render_height,
            },
            Ok(settings) => {
                log::warn!(
                    "DLSS optimal settings returned invalid extent {}x{}; using native extent",
                    settings.optimal_render_width,
                    settings.optimal_render_height
                );
                output_extent
            }
            Err(error) => {
                log::warn!("DLSS optimal settings query failed: {error}; using native extent");
                output_extent
            }
        }
    }

    fn reconfigure(&mut self, output_extent: vk::Extent2D) -> Result<(), StreamlineError> {
        self.release_feature()?;
        if self.effective.is_dlss_active() {
            // SAFETY: 仅从 init/idle 后的 update/resize 调用；GPU 已完成，新 extent 用于随后构建的图像。
            unsafe { dlss::set_options(VIEWPORT_ID, self.streamline_sr_options(output_extent))? };
        }
        self.sr_state.reconfigure();
        Ok(())
    }

    fn streamline_sr_options(&self, output_extent: vk::Extent2D) -> dlss::DlssOptions {
        dlss::DlssOptions {
            mode: self.effective.dlss_sr_mode.to_streamline_mode(),
            output_width: output_extent.width,
            output_height: output_extent.height,
            color_buffers_hdr: true,
        }
    }

    fn streamline_rr_options(&self, output_extent: vk::Extent2D) -> dlss::DlssRrOptions {
        dlss::DlssRrOptions {
            mode: self.effective.dlss_sr_mode.to_streamline_mode(),
            output_width: output_extent.width,
            output_height: output_extent.height,
            color_buffers_hdr: true,
            normal_roughness_packed: true,
            world_to_camera_view: self.sr_state.constants().world_to_camera_view,
            camera_view_to_world: self.sr_state.constants().camera_view_to_world,
        }
    }

    fn release_feature(&mut self) -> Result<(), StreamlineError> {
        let feature = match &self.feature_state {
            DlssFeatureState::Unused => return Ok(()),
            DlssFeatureState::Recorded(feature) => *feature,
            DlssFeatureState::ReleaseFailed(feature) => panic!("cannot retry failed DLSS {feature:?} release"),
        };
        // SAFETY: reconfigure/shutdown 在 RenderThread 的 GPU idle 边界调用，旧 graph 不再提交，Gfx 仍存活。
        let result = unsafe {
            match feature {
                DlssFeature::SuperResolution => dlss::free_resources(VIEWPORT_ID),
                DlssFeature::RayReconstruction => dlss::free_rr_resources(VIEWPORT_ID),
            }
        };
        match result {
            Ok(()) => {
                self.feature_state = DlssFeatureState::Unused;
                Ok(())
            }
            Err(error) => {
                self.feature_state = DlssFeatureState::ReleaseFailed(feature);
                Err(error)
            }
        }
    }
}
