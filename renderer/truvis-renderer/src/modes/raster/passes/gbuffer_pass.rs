use std::mem::size_of;

use ash::vk;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo};
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderFrameCtx;
use truvis_render_runtime::assets::mesh_geometry::GpuGeometry;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::GbufferPushConstants;
use truvis_shader_manifest::ShaderArtifactPath;

use super::super::draw_list::RasterDrawItem;
use super::super::targets::RasterTargets;

/// GBuffer MRT 填充 Pass。
pub(crate) struct GbufferPass {
    pipeline: GfxGraphicsPipeline,
}

impl GbufferPass {
    pub(crate) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let shader = ShaderArtifactPath::resolve("renderer", "raster/gbuffer.slang");
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        ci.vertex_shader_stage(&shader, c"vsmain");
        ci.fragment_shader_stage(&shader, c"psmain");
        ci.vertex_binding(VertexLayoutSoA3D::vertex_input_bindings());
        ci.vertex_attribute(VertexLayoutSoA3D::vertex_input_attributes());
        ci.attach_info(
            vec![
                RasterTargets::ALBEDO_FORMAT,
                RasterTargets::NORMAL_FORMAT,
                RasterTargets::EMISSIVE_FORMAT,
                RasterTargets::PICK_ID_FORMAT,
            ],
            Some(RasterTargets::DEPTH_FORMAT),
            None,
        );
        ci.cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE);
        ci.depth_test(Some(vk::CompareOp::LESS_OR_EQUAL), true, false);
        let no_blend_rgba = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let no_blend_rg = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G);
        ci.color_blend(vec![no_blend_rgba, no_blend_rgba, no_blend_rgba, no_blend_rg], [0.0; 4]);
        ci.descriptor_set_layouts(&global_descriptor_sets.global_set_layouts());
        ci.push_constant_range(
            vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<GbufferPushConstants>() as u32),
        );

        Self {
            pipeline: GfxGraphicsPipeline::new(gfx, &ci, "raster-gbuffer-pass"),
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx) {
        self.pipeline.destroy(gfx);
    }
}

pub(crate) struct GbufferRgPass<'a> {
    pub pass: &'a GbufferPass,
    pub frame: RenderFrameCtx<'a>,
    pub albedo_metallic: RgImageHandle,
    pub normal_roughness: RgImageHandle,
    pub emissive: RgImageHandle,
    pub pick_id: RgImageHandle,
    pub depth: RgImageHandle,
    pub extent: vk::Extent2D,
    pub opaque_draws: &'a [RasterDrawItem],
    pub alpha_mask_draws: &'a [RasterDrawItem],
}

impl RgPass for GbufferRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.albedo_metallic, RgImageState::COLOR_ATTACHMENT_WRITE);
        builder.write_image(self.normal_roughness, RgImageState::COLOR_ATTACHMENT_WRITE);
        builder.write_image(self.emissive, RgImageState::COLOR_ATTACHMENT_WRITE);
        builder.write_image(self.pick_id, RgImageState::COLOR_ATTACHMENT_WRITE);
        builder.write_image(self.depth, RgImageState::DEPTH_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let zero_float = vk::ClearValue {
            color: vk::ClearColorValue { float32: [0.0; 4] },
        };
        let zero_uint = vk::ClearValue {
            color: vk::ClearColorValue { uint32: [0; 4] },
        };
        let color_attachments = [
            vk::RenderingAttachmentInfo::default()
                .image_view(ctx.get_image_view(self.albedo_metallic).unwrap().handle())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(ctx.get_image_view(self.normal_roughness).unwrap().handle())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(ctx.get_image_view(self.emissive).unwrap().handle())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(ctx.get_image_view(self.pick_id).unwrap().handle())
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_uint),
        ];
        let depth_attachment = vk::RenderingAttachmentInfo::default()
            .image_view(ctx.get_image_view(self.depth).unwrap().handle())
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
            .color_attachments(&color_attachments)
            .depth_attachment(&depth_attachment);

        ctx.cmd.cmd_begin_rendering(&render_info);
        if !self.opaque_draws.is_empty() || !self.alpha_mask_draws.is_empty() {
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

            for draws in [self.opaque_draws, self.alpha_mask_draws] {
                for draw in draws {
                    let push = GbufferPushConstants {
                        instance_idx: draw.instance_slot,
                        submesh_idx: draw.submesh_idx,
                        _padding_0: 0,
                        _padding_1: 0,
                    };
                    ctx.cmd.cmd_push_constants(
                        self.pass.pipeline.layout(),
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        BytesConvert::bytes_of(&push),
                    );
                    let vb = draw.vertex_buffer;
                    ctx.cmd.cmd_bind_vertex_buffers(
                        0,
                        &[vb, vb, vb, vb],
                        &[draw.pos_offset, draw.normal_offset, draw.tangent_offset, draw.uv_offset],
                    );
                    ctx.cmd.cmd_bind_index_buffer_raw(draw.index_buffer, 0, GpuGeometry::index_type());
                    ctx.cmd.draw_indexed(draw.index_count, 0, 1, 0, 0);
                }
            }
        }
        ctx.cmd.end_rendering();
    }
}
