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

/// ReSTIR DI reservoir 的四图像打包视图。
///
/// A/D 使用 uint4 保存 light sample identity 与版本；B/C 使用 float4 保存样本参数与权重统计。
/// 这种拆分让 temporal/spatial reuse 能在当前 surface 上重建有限光源候选，而不是复用旧方向。
#[derive(Clone, Copy)]
pub struct RestirReservoirTarget
{
    pub a: ImageTarget,
    pub b: ImageTarget,
    pub c: ImageTarget,
    pub d: ImageTarget,
}

/// ReSTIR DI primary surface key 的四图像打包视图。
///
/// current/history 仅服务 ReSTIR 的重建与复用，不进入 DLSS state，
/// 随 ReSTIR targets 一起按 render extent 与 FIF label 轮转。
#[derive(Clone, Copy)]
pub struct RestirSurfaceKeyTarget
{
    pub a: ImageTarget,
    pub b: ImageTarget,
    pub c: ImageTarget,
    pub d: ImageTarget,
}

/// Primary ReSTIR DI 的 temporal 资源。
///
/// 资源按 FIF frame label 轮转：当前 frame label 写 initial/temporal/final/surface，
/// previous frame label 的 temporal reservoir 与 surface key 作为 history 读取。owner 不保存跨帧签名，
/// history 是否可用由 realtime 渲染子系统在构图时用 frame/reset/mode 信息决定。
pub struct RestirDiTargets
{
    initial_a: PerFrameImageSet,
    initial_b: PerFrameImageSet,
    initial_c: PerFrameImageSet,
    initial_d: PerFrameImageSet,
    temporal_a: PerFrameImageSet,
    temporal_b: PerFrameImageSet,
    temporal_c: PerFrameImageSet,
    temporal_d: PerFrameImageSet,
    final_a: PerFrameImageSet,
    final_b: PerFrameImageSet,
    final_c: PerFrameImageSet,
    final_d: PerFrameImageSet,
    surface_a: PerFrameImageSet,
    surface_b: PerFrameImageSet,
    surface_c: PerFrameImageSet,
    surface_d: PerFrameImageSet,
}

impl RestirDiTargets
{
    /// reservoir A：light kind、light index、class mask、valid。
    pub const ID_FORMAT: vk::Format = vk::Format::R32G32B32A32_UINT;
    /// reservoir B：light-side sample 参数，例如 HDRI direction、analytic local sample。
    pub const PARAM_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
    /// reservoir C：weight_sum、target、M、source_age；这些值参与后续 weight 归一化。
    pub const STATS_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;
    /// reservoir D：sky / analytic light 版本和 sample-key valid bit。
    pub const VERSION_FORMAT: vk::Format = vk::Format::R32G32B32A32_UINT;
    /// surface key A/B/C/D：position/depth、着色法线/roughness、base_color/metallic、几何法线/0。
    pub const SURFACE_FORMAT: vk::Format = vk::Format::R32G32B32A32_SFLOAT;

    pub fn new(
        resource_ctx: GfxResourceCtx<'_>,
        device_ctx: GfxDeviceCtx<'_>,
        immediate_ctx: GfxImmediateCtx<'_>,
        gfx_resource_registry: &mut GfxResourceRegistry,
        frame_state: &FrameRenderState,
        frame_id: u64,
    ) -> Self
    {
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC;
        let descriptions: [(&str, vk::Format); 16] = [
            ("restir-di-initial-a", Self::ID_FORMAT),
            ("restir-di-initial-b", Self::PARAM_FORMAT),
            ("restir-di-initial-c", Self::STATS_FORMAT),
            ("restir-di-initial-d", Self::VERSION_FORMAT),
            ("restir-di-temporal-a", Self::ID_FORMAT),
            ("restir-di-temporal-b", Self::PARAM_FORMAT),
            ("restir-di-temporal-c", Self::STATS_FORMAT),
            ("restir-di-temporal-d", Self::VERSION_FORMAT),
            ("restir-di-final-a", Self::ID_FORMAT),
            ("restir-di-final-b", Self::PARAM_FORMAT),
            ("restir-di-final-c", Self::STATS_FORMAT),
            ("restir-di-final-d", Self::VERSION_FORMAT),
            ("restir-di-surface-a", Self::SURFACE_FORMAT),
            ("restir-di-surface-b", Self::SURFACE_FORMAT),
            ("restir-di-surface-c", Self::SURFACE_FORMAT),
            ("restir-di-surface-d", Self::SURFACE_FORMAT),
        ];
        let sets = descriptions.map(|(name_prefix, format)| {
            PerFrameImageSet::new(
                resource_ctx,
                device_ctx,
                immediate_ctx,
                gfx_resource_registry,
                TargetImageDesc {
                    name_prefix,
                    format,
                    extent: frame_state.render_extent,
                    usage,
                },
                frame_id,
            )
        });
        let [
            initial_a,
            initial_b,
            initial_c,
            initial_d,
            temporal_a,
            temporal_b,
            temporal_c,
            temporal_d,
            final_a,
            final_b,
            final_c,
            final_d,
            surface_a,
            surface_b,
            surface_c,
            surface_d,
        ] = sets;
        Self {
            initial_a,
            initial_b,
            initial_c,
            initial_d,
            temporal_a,
            temporal_b,
            temporal_c,
            temporal_d,
            final_a,
            final_b,
            final_c,
            final_d,
            surface_a,
            surface_b,
            surface_c,
            surface_d,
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
        PerFrameImageSet::destroy_all(
            &mut [
                &mut self.initial_a,
                &mut self.initial_b,
                &mut self.initial_c,
                &mut self.initial_d,
                &mut self.temporal_a,
                &mut self.temporal_b,
                &mut self.temporal_c,
                &mut self.temporal_d,
                &mut self.final_a,
                &mut self.final_b,
                &mut self.final_c,
                &mut self.final_d,
                &mut self.surface_a,
                &mut self.surface_b,
                &mut self.surface_c,
                &mut self.surface_d,
            ],
            resource_ctx,
            device_ctx,
            gfx_resource_registry,
            reason,
        );
    }

    #[inline]
    pub fn initial(&self, frame_label: FrameLabel) -> RestirReservoirTarget
    {
        RestirReservoirTarget {
            a: self.initial_a.target(frame_label),
            b: self.initial_b.target(frame_label),
            c: self.initial_c.target(frame_label),
            d: self.initial_d.target(frame_label),
        }
    }

    #[inline]
    pub fn temporal(&self, frame_label: FrameLabel) -> RestirReservoirTarget
    {
        // temporal 是唯一允许作为下一帧 history 的 reservoir。
        // final/spatial reservoir 只服务当前帧输出，不能从这里替换成 final_reservoir。
        RestirReservoirTarget {
            a: self.temporal_a.target(frame_label),
            b: self.temporal_b.target(frame_label),
            c: self.temporal_c.target(frame_label),
            d: self.temporal_d.target(frame_label),
        }
    }

    #[inline]
    pub fn final_reservoir(&self, frame_label: FrameLabel) -> RestirReservoirTarget
    {
        // final reservoir 是 spatial phase 的当前帧结果；InitialOnly/Temporal 模式可能只在 final
        // shade 阶段按模式读取 initial/temporal。它仍保留独立 target，便于 debug 和后续扩展。
        RestirReservoirTarget {
            a: self.final_a.target(frame_label),
            b: self.final_b.target(frame_label),
            c: self.final_c.target(frame_label),
            d: self.final_d.target(frame_label),
        }
    }

    #[inline]
    pub fn surface_key(&self, frame_label: FrameLabel) -> RestirSurfaceKeyTarget
    {
        // surface key 与 reservoir 使用同一 FIF label 轮转：current key 用于当前 frame 的
        // temporal/spatial/final 重建，previous key 只用于 temporal history rejection。
        RestirSurfaceKeyTarget {
            a: self.surface_a.target(frame_label),
            b: self.surface_b.target(frame_label),
            c: self.surface_c.target(frame_label),
            d: self.surface_d.target(frame_label),
        }
    }

    fn for_each_set(&self, mut visit: impl FnMut(&PerFrameImageSet))
    {
        visit(&self.initial_a);
        visit(&self.initial_b);
        visit(&self.initial_c);
        visit(&self.initial_d);
        visit(&self.temporal_a);
        visit(&self.temporal_b);
        visit(&self.temporal_c);
        visit(&self.temporal_d);
        visit(&self.final_a);
        visit(&self.final_b);
        visit(&self.final_c);
        visit(&self.final_d);
        visit(&self.surface_a);
        visit(&self.surface_b);
        visit(&self.surface_c);
        visit(&self.surface_d);
    }
}

impl Drop for RestirDiTargets
{
    fn drop(&mut self)
    {
        self.for_each_set(|set| debug_assert!(set.images().iter().all(|img| img.is_null())));
    }
}
