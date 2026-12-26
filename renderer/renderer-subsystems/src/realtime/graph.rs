//! 在 compute 和 present 图中声明实时渲染所需的资源与 Pass。

use slotmap::Key;

use renderer_dlss::{DlssFrame, DlssInputs, DlssRrGuides};
use renderer_kit::{debug_image::DebugImageOption, subsystem::SubsystemRenderCtx, targets::ImageTarget};
use renderer_passes::{
    post_process::{
        image_clear::ImageClearRgPass,
        resolve::{ResolveDebugImage, ResolveRgPass},
    },
    ray_tracing::realtime::RealtimeRtRgPass,
};
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState};
use truvis_renderer_shader_binding::gpu::renderer::render_passes::realtime_rt::RR_FAR_HIT_DISTANCE;

use super::{RealtimeFrameCommit, RealtimeRenderSubsystem, gbuffer::GBuffer};
use crate::{post_process::SdrPostProcessInput, shared::PathTracingCommonSettings};

const RT_DEBUG_IMAGE_OPTIONS: [DebugImageOption; 11] = [
    DebugImageOption::new("single-frame-rt", "Single Frame RT"),
    DebugImageOption::new("main-view-color", "Main View Color"),
    DebugImageOption::new("dlss-output", "DLSS Output"),
    DebugImageOption::new("dlss-depth", "DLSS Depth"),
    DebugImageOption::new("dlss-motion-vectors", "DLSS Motion Vectors"),
    DebugImageOption::new("dlss-rr-diffuse-albedo", "DLSS RR Diffuse Albedo"),
    DebugImageOption::new("dlss-rr-specular-albedo", "DLSS RR Specular Albedo"),
    DebugImageOption::new("dlss-rr-specular-hit-distance", "DLSS RR Specular Hit Distance"),
    DebugImageOption::new("gbuffer-a", "GBuffer-A"),
    DebugImageOption::new("gbuffer-b", "GBuffer-B"),
    DebugImageOption::new("gbuffer-c", "GBuffer-C"),
];

/// RT present graph 暴露给 Renderer 后续 overlay 的当前 present image。
pub struct RtPresentGraphTargets
{
    pub present_image: RgImageHandle,
}

impl RealtimeRenderSubsystem
{
    pub fn contribute_compute_passes<'a>(
        &'a self,
        rg_builder: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
        common_settings: &PathTracingCommonSettings,
        dlss: &'a DlssFrame,
    ) -> (Option<SdrPostProcessInput>, RealtimeFrameCommit)
    {
        let resources = self.resources();
        let record_ctx = ctx.record_ctx;
        let frame_label = record_ctx.frame_timing.frame_label();
        let rt_targets = &resources.rt_targets;
        let sharc_targets = &resources.sharc_targets;
        let dlss_sr_inputs = &resources.dlss_sr_inputs;
        let dlss_rr_inputs = &resources.dlss_rr_inputs;
        let main_view_targets = &resources.main_view_targets;
        let debug_channel = self.settings.debug_channel.shader_channel();
        let sky_sampling_mode = common_settings.sky_sampling_mode.shader_mode();
        let sky_brightness = ctx.render_scene.sky_brightness(frame_label);
        let analytic_nee_enabled = common_settings.analytic_nee_enabled;
        let sharc_mode = self.settings.sharc_mode;
        let sharc_scene_scale = self.settings.sharc_scene_scale;
        let has_tlas = ctx.render_scene.tlas_handle(frame_label).is_some();
        let commit = RealtimeFrameCommit::new(&self.settings, common_settings, has_tlas);
        let previous = self.last_frame.as_ref();
        let sharc_reset = commit.sharc_reset(previous);

        // compute graph 导入的是 renderer-owned 外部图像；RenderGraph 只接管本图内的状态转换，
        // 不拥有图像生命周期。owner 必须活到 graph 录制与提交完成之后。
        let single_frame_target = rt_targets.single_frame_rt(frame_label);
        let single_frame_image = rg_builder.import_image(
            "single-frame-image",
            single_frame_target.image,
            Some(single_frame_target.view),
            single_frame_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let gbuffer = &resources.gbuffer;
        let (gbuffer_a_image_handle, gbuffer_a_view_handle) = gbuffer.a_handle(frame_label);
        let gbuffer_a = rg_builder.import_image(
            "gbuffer-a",
            gbuffer_a_image_handle,
            Some(gbuffer_a_view_handle),
            GBuffer::A_FORMAT,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let (gbuffer_b_image_handle, gbuffer_b_view_handle) = gbuffer.b_handle(frame_label);
        let gbuffer_b = rg_builder.import_image(
            "gbuffer-b",
            gbuffer_b_image_handle,
            Some(gbuffer_b_view_handle),
            GBuffer::B_FORMAT,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let (gbuffer_c_image_handle, gbuffer_c_view_handle) = gbuffer.c_handle(frame_label);
        let gbuffer_c = rg_builder.import_image(
            "gbuffer-c",
            gbuffer_c_image_handle,
            Some(gbuffer_c_view_handle),
            GBuffer::C_FORMAT,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let depth_target = dlss_sr_inputs.depth(frame_label);
        // depth/mvec 是 ray-tracing pass 写出的 per-frame SR 输入。初始状态从 UNDEFINED_TOP
        // 进入 graph，由 ray-tracing write 和后续 SR/debug read 决定精确 layout。
        let depth = rg_builder.import_image(
            "dlss-depth",
            depth_target.image,
            Some(depth_target.view),
            depth_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let motion_vectors_target = dlss_sr_inputs.motion_vectors(frame_label);
        let motion_vectors = rg_builder.import_image(
            "dlss-motion-vectors",
            motion_vectors_target.image,
            Some(motion_vectors_target.view),
            motion_vectors_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let rr_diffuse_albedo_target = dlss_rr_inputs.diffuse_albedo(frame_label);
        let rr_diffuse_albedo = rg_builder.import_image(
            "dlss-rr-diffuse-albedo",
            rr_diffuse_albedo_target.image,
            Some(rr_diffuse_albedo_target.view),
            rr_diffuse_albedo_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let rr_specular_albedo_target = dlss_rr_inputs.specular_albedo(frame_label);
        let rr_specular_albedo = rg_builder.import_image(
            "dlss-rr-specular-albedo",
            rr_specular_albedo_target.image,
            Some(rr_specular_albedo_target.view),
            rr_specular_albedo_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        let rr_specular_hit_distance_target = dlss_rr_inputs.specular_hit_distance(frame_label);
        let rr_specular_hit_distance = rg_builder.import_image(
            "dlss-rr-specular-hit-distance",
            rr_specular_hit_distance_target.image,
            Some(rr_specular_hit_distance_target.view),
            rr_specular_hit_distance_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        // compute graph 的输出 target 会被 present graph 继续读取；导出状态固定为 fragment read，
        // 让后续 resolve/GUI 叠加路径以明确状态重新导入。
        let color_target = main_view_targets.color(frame_label);
        let render_target = rg_builder.import_image(
            "render-target",
            color_target.image,
            Some(color_target.view),
            color_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );

        rg_builder.export_image(render_target, RgImageState::SHADER_READ_FRAGMENT, None);
        if !has_tlas {
            // 无有效场景时输出确定黑色，不执行 DLSS 或测光，不消费曝光历史。
            for (image, extent, name, clear_color) in [
                (single_frame_image, single_frame_target.extent, "rt-clear-source", glam::Vec4::ZERO),
                (render_target, record_ctx.frame_state.output_extent, "rt-clear-output", glam::Vec4::ZERO),
                (
                    rr_specular_hit_distance,
                    record_ctx.frame_state.render_extent,
                    "rt-clear-hit-distance",
                    glam::Vec4::splat(RR_FAR_HIT_DISTANCE),
                ),
            ] {
                rg_builder.add_pass(
                    name,
                    ImageClearRgPass {
                        clear_pass: &resources.image_clear_pass,
                        record_ctx,
                        dst_image: image,
                        image_extent: extent,
                        clear_color,
                    },
                );
            }
            return (None, commit);
        }

        rg_builder.add_pass(
            "ray-tracing",
            RealtimeRtRgPass {
                rt_pass: &resources.realtime_rt_pass,
                record_ctx,
                render_scene: ctx.render_scene,
                single_frame_image,
                single_frame_extent: record_ctx.frame_state.render_extent,
                debug_channel,
                sky_sampling_mode,
                sky_brightness,
                analytic_nee_enabled,
                sharc_mode: sharc_mode.shader_mode(),
                sharc_capacity: sharc_targets.capacity(),
                sharc_scene_scale,
                sharc_reset,
                gbuffer_a,
                gbuffer_b,
                gbuffer_c,
                depth,
                motion_vectors,
                rr_diffuse_albedo,
                rr_specular_albedo,
                rr_specular_hit_distance,
            },
        );

        let (source, source_extent) = dlss
            .add_pass(
                rg_builder,
                ctx.resource_ctx,
                DlssInputs {
                    color: single_frame_image,
                    depth,
                    motion_vectors,
                    rr: Some(DlssRrGuides {
                        diffuse_albedo: rr_diffuse_albedo,
                        specular_albedo: rr_specular_albedo,
                        normal_roughness: gbuffer_a,
                        specular_hit_distance: rr_specular_hit_distance,
                    }),
                },
            )
            .unwrap_or((single_frame_image, record_ctx.frame_state.render_extent));
        (
            Some(SdrPostProcessInput {
                source,
                destination: render_target,
                source_extent,
                destination_extent: record_ctx.frame_state.output_extent,
                channel: self.settings.debug_channel,
            }),
            commit,
        )
    }

    /// 返回 ImGui 选择器可见的稳定元数据，不暴露当前 FIF 的 GPU handle。
    pub fn debug_image_options() -> &'static [DebugImageOption]
    {
        &RT_DEBUG_IMAGE_OPTIONS
    }

    /// 根据稳定 ID 解析当前帧 debug image 及其跨 graph 稳定状态。
    ///
    /// compute 录制后从 DLSS 帧状态获取实际图像 layout，仅供当前 present graph 使用。
    fn debug_image_source(
        &self,
        frame_label: FrameLabel,
        dlss: &DlssFrame,
        has_tlas: bool,
        id: &str,
    ) -> Option<(ImageTarget, RgImageState)>
    {
        // 无 TLAS 的 compute 路径仅清理这三张图；非空 handle 不代表其余图像已有本帧内容。
        if !has_tlas && !matches!(id, "single-frame-rt" | "main-view-color" | "dlss-rr-specular-hit-distance") {
            return None;
        }
        let resources = self.resources();
        let rt_targets = &resources.rt_targets;
        let main_view_targets = &resources.main_view_targets;
        let dlss_sr_inputs = &resources.dlss_sr_inputs;
        let dlss_rr_inputs = &resources.dlss_rr_inputs;
        let gbuffer = &resources.gbuffer;

        let single_frame = rt_targets.single_frame_rt(frame_label);
        let main_view_color = main_view_targets.color(frame_label);
        let depth = dlss_sr_inputs.depth(frame_label);
        let motion_vectors = dlss_sr_inputs.motion_vectors(frame_label);
        let rr_diffuse_albedo = dlss_rr_inputs.diffuse_albedo(frame_label);
        let rr_specular_albedo = dlss_rr_inputs.specular_albedo(frame_label);
        let rr_specular_hit_distance = dlss_rr_inputs.specular_hit_distance(frame_label);
        let (gbuffer_a_image, gbuffer_a_view) = gbuffer.a_handle(frame_label);
        let (gbuffer_b_image, gbuffer_b_view) = gbuffer.b_handle(frame_label);
        let (gbuffer_c_image, gbuffer_c_view) = gbuffer.c_handle(frame_label);
        let sl_input_state = dlss.input_state(RgImageState::GENERAL);
        let rr_input_state = dlss.rr_guide_state(RgImageState::GENERAL);

        let source = match id {
            "single-frame-rt" => (single_frame, sl_input_state),
            "main-view-color" => (main_view_color, RgImageState::SHADER_READ_FRAGMENT),
            "dlss-output" => dlss.preview_output()?,
            "dlss-depth" => (depth, sl_input_state),
            "dlss-motion-vectors" => (motion_vectors, sl_input_state),
            "dlss-rr-diffuse-albedo" => (rr_diffuse_albedo, rr_input_state),
            "dlss-rr-specular-albedo" => (rr_specular_albedo, rr_input_state),
            "dlss-rr-specular-hit-distance" => (rr_specular_hit_distance, rr_input_state),
            "gbuffer-a" => (
                ImageTarget {
                    image: gbuffer_a_image,
                    view: gbuffer_a_view,
                    format: GBuffer::A_FORMAT,
                    extent: gbuffer.extent(),
                },
                rr_input_state,
            ),
            "gbuffer-b" => (
                ImageTarget {
                    image: gbuffer_b_image,
                    view: gbuffer_b_view,
                    format: GBuffer::B_FORMAT,
                    extent: gbuffer.extent(),
                },
                RgImageState::GENERAL,
            ),
            "gbuffer-c" => (
                ImageTarget {
                    image: gbuffer_c_image,
                    view: gbuffer_c_view,
                    format: GBuffer::C_FORMAT,
                    extent: gbuffer.extent(),
                },
                RgImageState::GENERAL,
            ),
            _ => return None,
        };

        (!source.0.image.is_null() && !source.0.view.is_null()).then_some(source)
    }

    pub fn contribute_present_passes<'a>(
        &'a self,
        rg_builder: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
        _common_settings: &PathTracingCommonSettings,
        selected_debug_image_id: Option<&str>,
        dlss: &DlssFrame,
    ) -> RtPresentGraphTargets
    {
        let resources = self.resources();
        let record_ctx = ctx.record_ctx;
        let frame_label = record_ctx.frame_timing.frame_label();
        let main_view_targets = &resources.main_view_targets;

        // present graph 只读取 compute graph 导出的主视图 color，再 resolve 到当前 swapchain image。
        // 这里重新 import 同一个 renderer-owned image，让两个 graph 之间的边界保持显式。
        let color_target = main_view_targets.color(frame_label);
        let render_target = rg_builder.import_image(
            "render-target",
            color_target.image,
            Some(color_target.view),
            color_target.format,
            RgImageState::SHADER_READ_FRAGMENT,
            None,
        );

        let present_target = ctx.present.import_current_target(rg_builder, frame_label);
        let present_image = present_target.image;
        let debug_image = selected_debug_image_id
            .and_then(|id| {
                self.debug_image_source(frame_label, dlss, ctx.render_scene.tlas_handle(frame_label).is_some(), id)
                    .map(|(source, final_state)| (id, source, final_state))
            })
            .map(|(id, source, final_state)| {
                // main view 已作为本 graph 的 resolve 输入导入；其它中间图像才创建新的 graph handle。
                let image = if source.image == color_target.image {
                    render_target
                } else {
                    rg_builder.import_image(id, source.image, Some(source.view), source.format, final_state, None)
                };
                rg_builder.export_image(image, final_state, None);
                ResolveDebugImage {
                    image,
                    source_extent: source.extent,
                }
            });

        rg_builder.add_pass(
            "resolve",
            ResolveRgPass {
                resolve_pass: &resources.resolve_pass,
                record_ctx,
                render_target,
                debug_image,
                swapchain_image: present_image,
                swapchain_extent: present_target.image_info.image_extent,
            },
        );

        RtPresentGraphTargets { present_image }
    }
}
