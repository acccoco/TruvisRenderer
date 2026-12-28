use std::sync::LazyLock;

use ash::vk;
use bytemuck::{Pod, Zeroable};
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
use truvis_render_runtime::state::frame_timing::FrameTiming;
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
            entry_point: c"main",
            path: ShaderArtifactPath::resolve("sample-shader-toy", "main.vert"),
        },
        ShaderStage::Fragment => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::FRAGMENT,
            entry_point: c"main",
            path: ShaderArtifactPath::resolve("sample-shader-toy", "main.frag"),
        },
    }
});

#[repr(C)]
#[derive(Pod, Zeroable, Copy, Clone)]
pub struct PushConstants {
    mouse: glam::Vec4,
    resolution: glam::Vec2,
    time: f32,
    delta_time: f32,
    frame: i32,
    frame_rate: f32,
    __padding__: [f32; 2],
}

pub struct ShaderToyPass {
    color_format: vk::Format,
    pipeline: GfxGraphicsPipeline,
}

impl ShaderToyPass {
    pub fn new(gfx: &Gfx, color_format: vk::Format) -> Self {
        let mut pipeline_ci = GfxGraphicsPipelineCreateInfo::default();
        pipeline_ci
            .push_constant_range(vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: size_of::<PushConstants>() as u32,
            })
            .shader_stages(SHADER_STAGES.values().cloned().collect_vec())
            .attach_info(vec![color_format], None, Some(vk::Format::UNDEFINED))
            .color_blend(
                vec![
                    vk::PipelineColorBlendAttachmentState::default()
                        .blend_enable(false)
                        .color_write_mask(vk::ColorComponentFlags::RGBA),
                ],
                [0.0; 4],
            );

        let pipeline = GfxGraphicsPipeline::new(gfx, &pipeline_ci, "shader-toy");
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

    pub fn draw(
        &self,
        frame_timing: &FrameTiming,
        cmd: &GfxCommandBuffer,
        canvas: &GfxImageView,
        canvas_extent: vk::Extent2D,
    ) {
        let delta_time_s = frame_timing.delta_time_s();
        let push_constants = PushConstants {
            time: frame_timing.total_time_s(),
            delta_time: delta_time_s,
            frame: frame_timing.frame_id() as i32,
            frame_rate: 1.0 / delta_time_s,
            resolution: glam::Vec2::new(canvas_extent.width as f32, canvas_extent.height as f32),
            mouse: glam::Vec4::new(0.2 * (canvas_extent.width as f32), 0.2 * (canvas_extent.height as f32), 0.0, 0.0),
            __padding__: [0.0, 0.0],
        };

        let rendering_info = GfxRenderingInfo::new(
            vec![canvas.handle()],
            None,
            vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: canvas_extent,
            },
        );

        cmd.cmd_push_constants(
            self.pipeline.layout(),
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            bytemuck::bytes_of(&push_constants),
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
