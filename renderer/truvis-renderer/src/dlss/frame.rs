//! SR/RR 在现有 RenderGraph command buffer 中录制（无 `Cell` 内部可变性）。

use ash::vk::{self, Handle};
use renderer_kit::targets::ImageTarget;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::render_graph::{
    RenderGraphBuilder, RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext,
};
use truvis_streamline_binding::dlss;

use super::{DlssFeature, VIEWPORT_ID, temporal::DlssSrFrameConstants};

/// Streamline 输入资源在 evaluate 前的稳定状态。
pub(crate) const SL_INPUT_READ: RgImageState = RgImageState::new(
    vk::PipelineStageFlags2::ALL_COMMANDS,
    vk::AccessFlags2::MEMORY_READ,
    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
);

/// Streamline 输出由内部命令写入，后续 `hdr-to-sdr` 仍按 storage image 读取。
const SL_WRITE: RgImageState = RgImageState::new(
    vk::PipelineStageFlags2::ALL_COMMANDS,
    vk::AccessFlags2::from_raw(vk::AccessFlags2::MEMORY_READ.as_raw() | vk::AccessFlags2::MEMORY_WRITE.as_raw()),
    vk::ImageLayout::GENERAL,
);

/// RT 生产者导入的本帧低分辨率输入。
#[derive(Clone, Copy)]
pub(crate) struct DlssInputs {
    pub color: RgImageHandle,
    pub depth: RgImageHandle,
    pub motion_vectors: RgImageHandle,
    pub rr: DlssRrGuides,
}

/// RR guides 与 depth 对应同一可见表面。normal.xyz 和 roughness.w 打包在同一图像。
#[derive(Clone, Copy)]
pub(crate) struct DlssRrGuides {
    pub diffuse_albedo: RgImageHandle,
    pub specular_albedo: RgImageHandle,
    pub normal_roughness: RgImageHandle,
    pub specular_hit_distance: RgImageHandle,
}

/// 不可变的单帧 DLSS evaluate 数据快照。
#[derive(Clone, Copy)]
pub(crate) struct DlssFrame {
    pub(super) frame_index: u32,
    pub(crate) feature: Option<DlssFeature>,
    pub(super) constants: DlssSrFrameConstants,
    pub(super) output: ImageTarget,
    pub(super) exposure: ImageTarget,
}

impl DlssFrame {
    /// 若当前启用了 DLSS feature，向 RenderGraph 添加 SR/RR pass 并返回输出与实际调度的 feature。
    pub(crate) fn add_pass<'a>(
        self,
        graph: &mut RenderGraphBuilder<'a>,
        gfx: &'a Gfx,
        inputs: DlssInputs,
    ) -> Option<(RgImageHandle, vk::Extent2D, DlssFeature)> {
        let feature = self.feature?;
        let output = graph.import_image(
            "dlss-output",
            self.output.image,
            Some(self.output.view),
            self.output.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        match feature {
            DlssFeature::SuperResolution => {
                let exposure = graph.import_image(
                    "dlss-sr-exposure",
                    self.exposure.image,
                    Some(self.exposure.view),
                    self.exposure.format,
                    SL_INPUT_READ,
                    None,
                );
                graph.add_pass(
                    "dlss-sr",
                    DlssSrPass {
                        frame: self,
                        gfx,
                        inputs,
                        output,
                        exposure,
                    },
                );
            }
            DlssFeature::RayReconstruction => {
                graph.add_pass(
                    "dlss-rr",
                    DlssRrPass {
                        frame: self,
                        gfx,
                        inputs,
                        output,
                        guides: inputs.rr,
                    },
                );
            }
        }
        Some((output, self.output.extent, feature))
    }

    fn image_resource(
        ctx: &RgPassContext<'_>,
        gfx: &Gfx,
        handle: RgImageHandle,
        state: RgImageState,
    ) -> dlss::ImageResource {
        let (image, view) = ctx.get_image_and_view(handle).expect("DLSS graph image or view missing");
        let extent = image.extent();
        dlss::ImageResource {
            image: image.handle().as_raw(),
            memory: image.device_memory(gfx).as_raw(),
            image_view: view.handle().as_raw(),
            layout: state.layout.as_raw() as u32,
            format: image.format().as_raw() as u32,
            width: extent.width,
            height: extent.height,
            mip_levels: 1,
            array_layers: 1,
            flags: image.flags().as_raw(),
            usage: image.usage().as_raw(),
        }
    }
}

impl DlssInputs {
    fn declare(&self, builder: &mut RgPassBuilder, output: RgImageHandle) {
        builder.read_image(self.color, SL_INPUT_READ);
        builder.read_image(self.depth, SL_INPUT_READ);
        builder.read_image(self.motion_vectors, SL_INPUT_READ);
        builder.write_image(output, SL_WRITE);
    }
}

struct DlssSrPass<'a> {
    frame: DlssFrame,
    gfx: &'a Gfx,
    inputs: DlssInputs,
    output: RgImageHandle,
    exposure: RgImageHandle,
}

impl RgPass for DlssSrPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        self.inputs.declare(builder, self.output);
        builder.read_image(self.exposure, SL_INPUT_READ);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let read = |handle| DlssFrame::image_resource(ctx, self.gfx, handle, SL_INPUT_READ);
        let desc = dlss::DlssEvaluateDesc {
            frame_index: self.frame.frame_index,
            viewport_id: VIEWPORT_ID,
            command_buffer: ctx.cmd.vk_handle().as_raw(),
            constants: self.frame.constants.to_streamline(),
            input_color: read(self.inputs.color),
            output_color: DlssFrame::image_resource(ctx, self.gfx, self.output, SL_WRITE),
            depth_or_linear_depth: read(self.inputs.depth),
            motion_vectors: read(self.inputs.motion_vectors),
            exposure: read(self.exposure),
            use_linear_depth: false,
        };
        ctx.cmd.begin_label("DLSS SR", glam::vec4(0.25, 0.6, 1.0, 1.0));
        // SAFETY: RenderThread 串行录制，graph 已转换 layout，各 owner 保留图像至 GPU 使用完成。
        if let Err(err) = unsafe { dlss::evaluate(desc) } {
            log::error!("DLSS SR evaluate failed: {err}");
            panic!("DLSS SR evaluate failed: {err}");
        }
        ctx.cmd.end_label();
    }
}

struct DlssRrPass<'a> {
    frame: DlssFrame,
    gfx: &'a Gfx,
    inputs: DlssInputs,
    output: RgImageHandle,
    guides: DlssRrGuides,
}

impl RgPass for DlssRrPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        self.inputs.declare(builder, self.output);
        builder.read_image(self.guides.diffuse_albedo, SL_INPUT_READ);
        builder.read_image(self.guides.specular_albedo, SL_INPUT_READ);
        builder.read_image(self.guides.normal_roughness, SL_INPUT_READ);
        builder.read_image(self.guides.specular_hit_distance, SL_INPUT_READ);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let read = |handle| DlssFrame::image_resource(ctx, self.gfx, handle, SL_INPUT_READ);
        let desc = dlss::DlssRrEvaluateDesc {
            frame_index: self.frame.frame_index,
            viewport_id: VIEWPORT_ID,
            command_buffer: ctx.cmd.vk_handle().as_raw(),
            constants: self.frame.constants.to_streamline(),
            input_color: read(self.inputs.color),
            output_color: DlssFrame::image_resource(ctx, self.gfx, self.output, SL_WRITE),
            depth_or_linear_depth: read(self.inputs.depth),
            motion_vectors: read(self.inputs.motion_vectors),
            diffuse_albedo: read(self.guides.diffuse_albedo),
            specular_albedo: read(self.guides.specular_albedo),
            normal_roughness: read(self.guides.normal_roughness),
            specular_hit_distance: read(self.guides.specular_hit_distance),
            use_linear_depth: false,
        };
        ctx.cmd.begin_label("DLSS RR", glam::vec4(0.35, 0.95, 0.75, 1.0));
        // SAFETY: 除 SR 的录制契约外，本帧已提交与 view 和 packed guides 配套的 RR options。
        if let Err(err) = unsafe { dlss::evaluate_rr(desc) } {
            log::error!("DLSS RR evaluate failed: {err}");
            panic!("DLSS RR evaluate failed: {err}");
        }
        ctx.cmd.end_label();
    }
}

impl DlssSrFrameConstants {
    fn to_streamline(self) -> dlss::Constants {
        dlss::Constants {
            camera_view_to_clip: self.camera_view_to_clip,
            clip_to_camera_view: self.clip_to_camera_view,
            clip_to_prev_clip: self.clip_to_prev_clip,
            prev_clip_to_clip: self.prev_clip_to_clip,
            jitter_offset: self.jitter_offset,
            mvec_scale: self.mvec_scale,
            camera_pos: self.camera_pos,
            camera_up: self.camera_up,
            camera_right: self.camera_right,
            camera_fwd: self.camera_fwd,
            camera_near: self.camera_near,
            camera_far: self.camera_far,
            camera_fov: self.camera_fov,
            camera_aspect_ratio: self.camera_aspect_ratio,
            motion_vectors_invalid_value: self.motion_vectors_invalid_value,
            depth_inverted: self.depth_inverted,
            camera_motion_included: self.camera_motion_included,
            motion_vectors_3d: self.motion_vectors_3d,
            reset: self.reset,
        }
    }
}
