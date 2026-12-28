use std::sync::LazyLock;

use ash::vk;
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;

use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::{
    graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo},
    rendering_info::GfxRenderingInfo,
    shader::GfxShaderStageInfo,
};
use truvis_gfx::resources::image_view::GfxImageView;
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
            path: ShaderArtifactPath::resolve("sample-hello-triangle", "triangle.slang"),
        },
        ShaderStage::Fragment => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::FRAGMENT,
            entry_point: c"psmain",
            path: ShaderArtifactPath::resolve("sample-hello-triangle", "triangle.slang"),
        },
    }
});

pub struct TrianglePass {
    color_format: vk::Format,
    pipeline: GfxGraphicsPipeline,
}

impl TrianglePass {
    pub fn new(gfx: &Gfx, color_format: vk::Format) -> Self {
        let mut pipeline_ci = GfxGraphicsPipelineCreateInfo::default();
        pipeline_ci.shader_stages(SHADER_STAGES.values().cloned().collect_vec());
        pipeline_ci.attach_info(vec![color_format], None, Some(vk::Format::UNDEFINED));
        pipeline_ci.color_blend(
            vec![
                vk::PipelineColorBlendAttachmentState::default()
                    .blend_enable(false)
                    .color_write_mask(vk::ColorComponentFlags::RGBA),
            ],
            [0.0; 4],
        );

        let pipeline = GfxGraphicsPipeline::new(gfx, &pipeline_ci, "hello-triangle-pipeline");
        Self {
            color_format,
            pipeline,
        }
    }

    pub fn destroy(self, gfx: &Gfx) {
        self.pipeline.destroy(gfx);
    }

    pub fn rebuild_for_format(&mut self, gfx: &Gfx, color_format: vk::Format) {
        if self.color_format == color_format {
            return;
        }
        let replacement = Self::new(gfx, color_format);
        let old = std::mem::replace(self, replacement);
        old.destroy(gfx);
    }

    pub fn draw(&self, cmd: &GfxCommandBuffer, canvas_view: &GfxImageView, canvas_extent: vk::Extent2D) {
        let rendering_info = GfxRenderingInfo::new(
            vec![canvas_view.handle()],
            None,
            vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: canvas_extent,
            },
        );

        cmd.cmd_begin_rendering2(&rendering_info);
        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.pipeline.handle());
        cmd.cmd_set_viewport(
            0,
            &[vk::Viewport {
                x: 0.0,
                y: canvas_extent.height as f32,
                width: canvas_extent.width as f32,
                height: -(canvas_extent.height as f32),
                min_depth: 0.0,
                max_depth: 1.0,
            }],
        );
        cmd.cmd_set_scissor(
            0,
            &[vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: canvas_extent,
            }],
        );
        cmd.cmd_draw(6, 1, 0, 0);
        cmd.end_rendering();
    }
}
