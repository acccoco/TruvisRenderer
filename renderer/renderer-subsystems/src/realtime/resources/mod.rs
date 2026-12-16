//! Realtime 渲染子系统持有的窗口尺寸图像与长期 temporal 资源。

mod dlss;
mod restir;
mod sharc;

use ash::vk;
use slotmap::Key;

use renderer_kit::targets::{ImageTarget, PerFrameImageSet, TargetImageDesc};
use truvis_gfx::{
    gfx::{GfxDeviceCtx, GfxImmediateCtx, GfxResourceCtx},
    resources::lifecycle::DestroyReason,
};
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_runtime::{
    resources::gfx_resource_registry::GfxResourceRegistry, state::frame_state::FrameRenderState,
};

pub use dlss::{DlssRrInputTargets, DlssSrInputTargets};
pub use restir::{RestirDiTargets, RestirReservoirTarget, RestirSurfaceKeyTarget};
pub use sharc::SharcTargets;

/// Realtime 渲染子系统工作图像：单帧 ray tracing 输出。
///
/// `single_frame_rt` 是 per-frame target，因为 raygen 每帧写入当前 FIF 槽位。
/// SR 接入后这里保持低分辨率 render extent；历史累积和 denoise 不再是主流程的一部分。
pub struct RtWorkingTargets
{
    single_frame_rt: PerFrameImageSet,
}

impl RtWorkingTargets
{
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self
    {
        // RT working targets 既要作为 storage image 被 compute/ray tracing pass 写入，
        // 也可能被后续 pass 读取或 copy，因此统一保留 STORAGE / SAMPLED / TRANSFER_SRC 能力。
        let storage_usage =
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED;
        let single_frame_rt = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "single-frame-rt",
                format: frame_state.hdr_color_format,
                extent: frame_state.render_extent,
                usage: storage_usage,
            },
            frame_id,
        );

        Self { single_frame_rt }
    }

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    )
    {
        // resize 走 destroy + new，而不是在原 handle 上复用；RenderGraph 下一帧只看到新尺寸 target，
        // 各 pass 在录制时直接把新 view 写入自己的 local descriptor。
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, frame_state, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    )
    {
        self.single_frame_rt.destroy(resource_ctx, device_ctx, gfx_resource_registry, reason);
    }

    #[inline]
    pub fn single_frame_rt(&self, frame_label: FrameLabel) -> ImageTarget
    {
        self.single_frame_rt.target(frame_label)
    }
}

impl Drop for RtWorkingTargets
{
    fn drop(&mut self)
    {
        debug_assert!(self.single_frame_rt.images().iter().all(|img| img.is_null()));
    }
}

/// 主视图离屏 color 输出。
///
/// compute graph 写入当前 FIF 的 color，present graph 采样同一输出。
/// 本 owner 不分配 raster depth；DLSS depth 由独立输入 target 提供。
pub struct MainViewTargets
{
    color: PerFrameImageSet,
}

impl MainViewTargets
{
    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self
    {
        let color = PerFrameImageSet::new(
            resource_ctx,
            device_ctx,
            immediate_ctx,
            gfx_resource_registry,
            TargetImageDesc {
                name_prefix: "main-view-color",
                format: frame_state.hdr_color_format,
                extent: frame_state.output_extent,
                usage: vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::SAMPLED,
            },
            frame_id,
        );

        Self { color }
    }

    pub fn rebuild(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    )
    {
        self.destroy(resource_ctx, device_ctx, gfx_resource_registry, DestroyReason::Resize);
        *self = Self::new(resource_ctx, device_ctx, immediate_ctx, gfx_resource_registry, frame_state, frame_id);
    }

    pub fn destroy(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        reason: DestroyReason,
    )
    {
        self.color.destroy(resource_ctx, device_ctx, gfx_resource_registry, reason);
    }

    #[inline]
    pub fn color(&self, frame_label: FrameLabel) -> ImageTarget
    {
        self.color.target(frame_label)
    }
}
