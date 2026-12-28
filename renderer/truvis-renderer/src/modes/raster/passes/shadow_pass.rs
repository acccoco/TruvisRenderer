use std::mem::size_of;

use ash::vk;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo};
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;
use truvis_render_runtime::assets::mesh_geometry::GpuGeometry;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::ShadowPushConstants;
use truvis_shader_manifest::ShaderArtifactPath;

use super::super::draw_list::{RasterDrawItem, ShadowPlan};
use super::super::targets::RasterTargets;

/// 主光源阴影深度图光栅化 Pass。
pub(crate) struct ShadowPass {
    pipeline: GfxGraphicsPipeline,
}

impl ShadowPass {
    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let shader = ShaderArtifactPath::resolve("renderer", "raster/shadow.slang");
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        ci.vertex_shader_stage(&shader, c"vsmain");
        ci.fragment_shader_stage(&shader, c"psmain");
        ci.vertex_binding(vec![
            vk::VertexInputBindingDescription {
                binding: 0,
                stride: size_of::<glam::Vec3>() as u32,
                input_rate: vk::VertexInputRate::VERTEX,
            },
            vk::VertexInputBindingDescription {
                binding: 1,
                stride: size_of::<glam::Vec2>() as u32,
                input_rate: vk::VertexInputRate::VERTEX,
            },
        ]);
        ci.vertex_attribute(vec![
            vk::VertexInputAttributeDescription {
                binding: 0,
                location: 0,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 0,
            },
            vk::VertexInputAttributeDescription {
                binding: 1,
                location: 3,
                format: vk::Format::R32G32_SFLOAT,
                offset: 0,
            },
        ]);
        ci.attach_info(vec![], Some(RasterTargets::DEPTH_FORMAT), None);
        ci.cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE);
        ci.depth_test(Some(vk::CompareOp::LESS_OR_EQUAL), true, false);
        ci.color_blend(vec![], [0.0; 4]);
        ci.descriptor_set_layouts(&global_descriptor_sets.global_set_layouts());
        ci.push_constant_range(
            vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<ShadowPushConstants>() as u32),
        );

        Self {
            pipeline: GfxGraphicsPipeline::new(gfx, &ci, "raster-shadow-pass"),
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.pipeline.destroy(gfx);
    }
}

pub(crate) struct ShadowRgPass<'a> {
    pub pass: &'a ShadowPass,
    pub frame: RenderFrameCtx<'a>,
    pub shadow_map: RgImageHandle,
    pub extent: vk::Extent2D,
    pub plan: ShadowPlan,
    pub opaque_draws: &'a [RasterDrawItem],
    pub alpha_mask_draws: &'a [RasterDrawItem],
}

impl RgPass for ShadowRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.shadow_map, RgImageState::DEPTH_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let depth_view = ctx.get_image_view(self.shadow_map).expect("ShadowRgPass: shadow_map view not found").handle();
        let depth_attachment = vk::RenderingAttachmentInfo::default()
            .image_view(depth_view)
            .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                },
            });
        let render_info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(self.extent.into())
            .depth_attachment(&depth_attachment);

        ctx.cmd.cmd_begin_rendering(&render_info);
        if self.plan.enabled && (!self.opaque_draws.is_empty() || !self.alpha_mask_draws.is_empty()) {
            let frame_label = self.frame.frame_timing.frame_label();
            ctx.cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.pass.pipeline.handle());
            ctx.cmd.cmd_set_viewport(
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: self.extent.height as f32,
                    width: self.extent.width as f32,
                    height: -(self.extent.height as f32),
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            ctx.cmd.cmd_set_scissor(
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent: self.extent,
                }],
            );
            ctx.cmd.bind_descriptor_sets(
                vk::PipelineBindPoint::GRAPHICS,
                self.pass.pipeline.layout(),
                0,
                &self.frame.global_descriptors.global_sets(frame_label),
                None,
            );

            let light_vp: truvis_renderer_shader_binding::gpu::Float4x4 = self.plan.light_view_proj.into();
            for (draws, alpha_test) in [(self.opaque_draws, 0u32), (self.alpha_mask_draws, 1u32)] {
                for draw in draws {
                    let push = ShadowPushConstants {
                        light_view_proj: light_vp,
                        instance_idx: draw.instance_slot,
                        submesh_idx: draw.submesh_idx,
                        alpha_test_enabled: alpha_test,
                        _padding_0: 0,
                    };
                    ctx.cmd.cmd_push_constants(
                        self.pass.pipeline.layout(),
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        BytesConvert::bytes_of(&push),
                    );
                    ctx.cmd.cmd_bind_vertex_buffers(
                        0,
                        &[draw.vertex_buffer, draw.vertex_buffer],
                        &[draw.pos_offset, draw.uv_offset],
                    );
                    ctx.cmd.cmd_bind_index_buffer_raw(draw.index_buffer, 0, GpuGeometry::index_type());
                    ctx.cmd.draw_indexed(draw.index_count, 0, 1, 0, 0);
                }
            }
        }
        ctx.cmd.end_rendering();
    }
}
