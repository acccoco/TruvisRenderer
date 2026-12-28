use std::mem::size_of;
use std::rc::Rc;

use ash::vk;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::GfxDeviceCtx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo, GfxPipelineLayout};
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::assets::mesh_geometry::GpuGeometry;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::GbufferPushConstants;
use truvis_shader_manifest::ShaderArtifactPath;

use crate::render_world::RasterDrawItem;
use crate::targets::RasterTargets;

/// GBuffer MRT 填充 Pass：在一次光栅化中同时写出 Albedo/Metallic、Normal/Roughness、Emissive、PickID 与 Depth。
pub struct GbufferPass {
    pipeline: GfxGraphicsPipeline,
}

impl GbufferPass {
    pub fn new(ctx: GfxDeviceCtx<'_>, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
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
        // 负高度翻转视口在 VK_KHR_maintenance1 下反转绕序，且场景几何与 RT 同样为双面语义。
        ci.cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE);
        ci.depth_test(Some(vk::CompareOp::LESS_OR_EQUAL), true, false);
        // 4 个 MRT（尤其 R32G32_UINT 整数 PickID 附件）必须全部关闭 color blend。
        let no_blend_rgba = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let no_blend_rg = vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(false)
            .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G);
        ci.color_blend(vec![no_blend_rgba, no_blend_rgba, no_blend_rgba, no_blend_rg], [0.0; 4]);

        let layout = Rc::new(GfxPipelineLayout::new(
            ctx,
            &global_descriptor_sets.global_set_layouts(),
            &[vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<GbufferPushConstants>() as u32)],
            "raster-gbuffer-pass",
        ));
        Self {
            pipeline: GfxGraphicsPipeline::new(ctx, &ci, layout, "raster-gbuffer-pass"),
        }
    }

    pub fn destroy(self, ctx: GfxDeviceCtx<'_>) {
        self.pipeline.destroy(ctx);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        cmd: &GfxCommandBuffer,
        record_ctx: &RenderPassRecordCtx<'_>,
        albedo_view: vk::ImageView,
        normal_view: vk::ImageView,
        emissive_view: vk::ImageView,
        pick_id_view: vk::ImageView,
        depth_view: vk::ImageView,
        extent: vk::Extent2D,
        opaque_draws: &[RasterDrawItem],
        alpha_mask_draws: &[RasterDrawItem],
    ) {
        let zero_float = vk::ClearValue {
            color: vk::ClearColorValue { float32: [0.0; 4] },
        };
        let zero_uint = vk::ClearValue {
            color: vk::ClearColorValue { uint32: [0; 4] },
        };
        let color_attachments = [
            vk::RenderingAttachmentInfo::default()
                .image_view(albedo_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(normal_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(emissive_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_float),
            vk::RenderingAttachmentInfo::default()
                .image_view(pick_id_view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(zero_uint),
        ];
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
            .render_area(extent.into())
            .color_attachments(&color_attachments)
            .depth_attachment(&depth_attachment);

        cmd.cmd_begin_rendering(&render_info);
        if !opaque_draws.is_empty() || !alpha_mask_draws.is_empty() {
            let frame_label = record_ctx.frame_timing.frame_label();
            cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.pipeline.handle());
            cmd.cmd_set_viewport(
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: extent.height as f32,
                    width: extent.width as f32,
                    height: -(extent.height as f32),
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            cmd.cmd_set_scissor(
                0,
                &[vk::Rect2D {
                    offset: vk::Offset2D::default(),
                    extent,
                }],
            );
            cmd.bind_descriptor_sets(
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline.layout(),
                0,
                &record_ctx.shader_bindings.global_sets(frame_label),
                None,
            );

            for draws in [opaque_draws, alpha_mask_draws] {
                for draw in draws {
                    let push = GbufferPushConstants {
                        instance_idx: draw.instance_slot,
                        submesh_idx: draw.submesh_idx,
                        _padding_0: 0,
                        _padding_1: 0,
                    };
                    cmd.cmd_push_constants(
                        self.pipeline.layout(),
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        BytesConvert::bytes_of(&push),
                    );
                    let vb = draw.vertex_buffer;
                    cmd.cmd_bind_vertex_buffers(
                        0,
                        &[vb, vb, vb, vb],
                        &[draw.pos_offset, draw.normal_offset, draw.tangent_offset, draw.uv_offset],
                    );
                    cmd.cmd_bind_index_buffer_raw(draw.index_buffer, 0, GpuGeometry::index_type());
                    cmd.draw_indexed(draw.index_count, 0, 1, 0, 0);
                }
            }
        }
        cmd.end_rendering();
    }
}

pub struct GbufferRgPass<'a> {
    pub pass: &'a GbufferPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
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
        self.pass.draw(
            ctx.cmd,
            &self.record_ctx,
            ctx.get_image_view(self.albedo_metallic).unwrap().handle(),
            ctx.get_image_view(self.normal_roughness).unwrap().handle(),
            ctx.get_image_view(self.emissive).unwrap().handle(),
            ctx.get_image_view(self.pick_id).unwrap().handle(),
            ctx.get_image_view(self.depth).unwrap().handle(),
            self.extent,
            self.opaque_draws,
            self.alpha_mask_draws,
        );
    }
}
