use std::sync::LazyLock;

use ash::vk;
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::descriptors::DescriptorBinding;
use truvis_gfx::descriptors::descriptor::GfxDescriptorSetLayout;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo};
use truvis_gfx::pipelines::rendering_info::GfxRenderingInfo;
use truvis_gfx::pipelines::shader::GfxShaderStageInfo;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

#[derive(Debug, Clone, Copy, Enum)]
enum ShaderStage {
    Vertex,
    Fragment,
}

static SHADER_STAGES: LazyLock<EnumMap<ShaderStage, GfxShaderStageInfo>> = LazyLock::new(|| {
    enum_map! {
        ShaderStage::Vertex => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::VERTEX,
            entry_point: c"vsmain",
            path: ShaderArtifactPath::resolve("renderer", "post/resolve.slang"),
        },
        ShaderStage::Fragment => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::FRAGMENT,
            entry_point: c"psmain",
            path: ShaderArtifactPath::resolve("renderer", "post/resolve.slang"),
        },
    }
});

#[derive(DescriptorBinding)]
struct ResolveDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "FRAGMENT"]
    #[count = 1]
    _src_texture: (),
}

/// 公用 Resolve Pass：将公用 SDR target 与可选 Debug 缩略图合成到 swapchain image。
pub(crate) struct ResolvePass {
    color_format: vk::Format,
    pipeline: GfxGraphicsPipeline,
    descriptor_set_layout: GfxDescriptorSetLayout<ResolveDescriptorBinding>,
}

impl ResolvePass {
    const DEBUG_IMAGE_MARGIN_PX: u32 = 16;
    const DEBUG_IMAGE_MAX_WIDTH_PX: u32 = 320;
    const DEBUG_IMAGE_MAX_HEIGHT_PX: u32 = 240;

    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets, color_format: vk::Format) -> Self {
        let descriptor_set_layout = GfxDescriptorSetLayout::<ResolveDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "resolve-pass-local-descriptor-layout",
        );
        let pipeline = Self::create_pipeline(gfx, global_descriptor_sets, &descriptor_set_layout, color_format);
        Self {
            color_format,
            pipeline,
            descriptor_set_layout,
        }
    }

    fn create_pipeline(
        gfx: &Gfx,
        global_descriptor_sets: &GlobalDescriptorSets,
        descriptor_set_layout: &GfxDescriptorSetLayout<ResolveDescriptorBinding>,
        color_format: vk::Format,
    ) -> GfxGraphicsPipeline {
        let mut pipeline_ci = GfxGraphicsPipelineCreateInfo::default();
        pipeline_ci.shader_stages(SHADER_STAGES.values().cloned().collect_vec());
        pipeline_ci.attach_info(vec![color_format], None, Some(vk::Format::UNDEFINED));
        pipeline_ci.vertex_binding(vec![]);
        pipeline_ci.vertex_attribute(vec![]);
        pipeline_ci.color_blend(
            vec![
                vk::PipelineColorBlendAttachmentState::default()
                    .blend_enable(true)
                    .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                    .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                    .color_blend_op(vk::BlendOp::ADD)
                    .src_alpha_blend_factor(vk::BlendFactor::ONE)
                    .dst_alpha_blend_factor(vk::BlendFactor::ZERO)
                    .alpha_blend_op(vk::BlendOp::ADD)
                    .color_write_mask(vk::ColorComponentFlags::RGBA),
            ],
            [0.0; 4],
        );

        let mut descriptor_set_layouts = global_descriptor_sets.global_set_layouts();
        assert_eq!(gpu::renderer::render_passes::resolve::SET_NUM, descriptor_set_layouts.len() as u32);
        descriptor_set_layouts.push(descriptor_set_layout.handle());
        pipeline_ci.descriptor_set_layouts(&descriptor_set_layouts);
        pipeline_ci.push_constant_range(
            vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<gpu::renderer::render_passes::resolve::PushConstant>() as u32),
        );

        GfxGraphicsPipeline::new(gfx, &pipeline_ci, "resolve-pipeline")
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.pipeline.destroy(gfx);
        self.descriptor_set_layout.destroy(gfx);
    }

    /// 仅在 GPU idle 后调用；attachment 格式变化时重建 pipeline。
    pub(crate) fn rebuild_for_format(
        &mut self,
        gfx: &Gfx,
        global_descriptor_sets: &GlobalDescriptorSets,
        color_format: vk::Format,
    ) {
        if self.color_format == color_format {
            return;
        }
        let replacement = Self::create_pipeline(gfx, global_descriptor_sets, &self.descriptor_set_layout, color_format);
        let old = std::mem::replace(&mut self.pipeline, replacement);
        old.destroy(gfx);
        self.color_format = color_format;
    }

    fn draw_image(
        &self,
        cmd: &GfxCommandBuffer,
        target_extent: vk::Extent2D,
        src_view: vk::ImageView,
        offset: glam::Vec2,
        size: glam::Vec2,
    ) {
        let descriptor_writes = [ResolveDescriptorBinding::src_texture().write_image(
            vk::DescriptorSet::null(),
            0,
            vec![
                vk::DescriptorImageInfo::default()
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .image_view(src_view),
            ],
        )];
        cmd.push_descriptor_set(
            vk::PipelineBindPoint::GRAPHICS,
            self.pipeline.layout(),
            gpu::renderer::render_passes::resolve::SET_NUM,
            &descriptor_writes,
        );
        let push_constant = gpu::renderer::render_passes::resolve::PushConstant {
            offset: offset.into(),
            size: size.into(),
            target_size: glam::vec2(target_extent.width as f32, target_extent.height as f32).into(),
            _padding_0: glam::Vec2::ZERO.into(),
        };
        cmd.cmd_push_constants(
            self.pipeline.layout(),
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            BytesConvert::bytes_of(&push_constant),
        );
        cmd.cmd_draw(6, 1, 0, 0);
    }

    fn debug_image_rect(source_extent: vk::Extent2D, target_extent: vk::Extent2D) -> Option<(glam::Vec2, glam::Vec2)> {
        if source_extent.width == 0 || source_extent.height == 0 {
            return None;
        }
        let double_margin = Self::DEBUG_IMAGE_MARGIN_PX * 2;
        let available_width = target_extent.width.saturating_sub(double_margin);
        let available_height = target_extent.height.saturating_sub(double_margin);
        let max_width = Self::DEBUG_IMAGE_MAX_WIDTH_PX.min(available_width);
        let max_height = Self::DEBUG_IMAGE_MAX_HEIGHT_PX.min(available_height);
        if max_width == 0 || max_height == 0 {
            return None;
        }
        let source_width = source_extent.width as f32;
        let source_height = source_extent.height as f32;
        let scale = (max_width as f32 / source_width).min(max_height as f32 / source_height).min(1.0);
        let width = (source_width * scale).floor().max(1.0);
        let height = (source_height * scale).floor().max(1.0);
        let offset = glam::vec2(
            target_extent.width as f32 - Self::DEBUG_IMAGE_MARGIN_PX as f32 - width,
            (target_extent.height as f32 - height) * 0.5,
        );
        Some((offset, glam::vec2(width, height)))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ResolveDebugImage {
    pub image: RgImageHandle,
    pub source_extent: vk::Extent2D,
}

pub(crate) struct ResolveRgPass<'a> {
    pub resolve_pass: &'a ResolvePass,
    pub frame: RenderFrameCtx<'a>,
    pub render_target: RgImageHandle,
    pub debug_image: Option<ResolveDebugImage>,
    pub swapchain_image: RgImageHandle,
    pub swapchain_extent: vk::Extent2D,
}

impl RgPass for ResolveRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.render_target, RgImageState::SHADER_READ_FRAGMENT);
        if let Some(debug_image) = self.debug_image.filter(|debug_image| debug_image.image != self.render_target) {
            builder.read_image(debug_image.image, RgImageState::SHADER_READ_FRAGMENT);
        }
        builder.write_image(self.swapchain_image, RgImageState::COLOR_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let swapchain_view = ctx.get_image_view(self.swapchain_image).expect("ResolvePass: swapchain not found").handle();
        let main_view = ctx.get_image_view(self.render_target).expect("ResolvePass: render_target not found").handle();

        let rendering_info = GfxRenderingInfo::new(
            vec![swapchain_view],
            None,
            vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: self.swapchain_extent,
            },
        );
        ctx.cmd.cmd_begin_rendering2(&rendering_info);
        ctx.cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.resolve_pass.pipeline.handle());
        ctx.cmd.cmd_set_viewport(
            0,
            &[vk::Viewport {
                x: 0.0,
                y: self.swapchain_extent.height as f32,
                width: self.swapchain_extent.width as f32,
                height: -(self.swapchain_extent.height as f32),
                min_depth: 0.0,
                max_depth: 1.0,
            }],
        );
        ctx.cmd.cmd_set_scissor(
            0,
            &[vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: self.swapchain_extent,
            }],
        );
        ctx.cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::GRAPHICS,
            self.resolve_pass.pipeline.layout(),
            0,
            &self.frame.global_descriptors.global_sets(self.frame.frame_timing.frame_label()),
            None,
        );

        self.resolve_pass.draw_image(
            ctx.cmd,
            self.swapchain_extent,
            main_view,
            glam::Vec2::ZERO,
            glam::vec2(self.swapchain_extent.width as f32, self.swapchain_extent.height as f32),
        );
        if let Some(debug_image) = self.debug_image {
            if let Some((offset, size)) = ResolvePass::debug_image_rect(debug_image.source_extent, self.swapchain_extent) {
                let debug_view = ctx.get_image_view(debug_image.image).expect("ResolvePass: debug image not found").handle();
                self.resolve_pass.draw_image(ctx.cmd, self.swapchain_extent, debug_view, offset, size);
            }
        }
        ctx.cmd.end_rendering();
    }
}
