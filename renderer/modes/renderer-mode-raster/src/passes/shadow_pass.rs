use std::mem::size_of;
use std::rc::Rc;

use ash::vk;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::GfxDeviceCtx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo, GfxPipelineLayout};
use truvis_render_graph::render_graph::{RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::RenderPassRecordCtx;
use truvis_render_runtime::assets::mesh_geometry::GpuGeometry;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::ShadowPushConstants;
use truvis_shader_manifest::ShaderArtifactPath;

use crate::render_world::{RasterDrawItem, ShadowPlan};
use crate::targets::RasterTargets;

/// 主光源阴影深度图光栅化 Pass。
pub struct ShadowPass {
    pipeline: GfxGraphicsPipeline,
}

impl ShadowPass {
    pub fn new(ctx: GfxDeviceCtx<'_>, global_descriptor_sets: &GlobalDescriptorSets) -> Self {
        let shader = ShaderArtifactPath::resolve("renderer", "raster/shadow.slang");
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        ci.vertex_shader_stage(&shader, c"vsmain");
        ci.fragment_shader_stage(&shader, c"psmain");
        // shadow.slang 仅消费 location 0 (pos) 与 location 3 (uv)，只声明这两个绑定避免验证层未使用属性告警。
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

        let layout = Rc::new(GfxPipelineLayout::new(
            ctx,
            &global_descriptor_sets.global_set_layouts(),
            &[vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<ShadowPushConstants>() as u32)],
            "raster-shadow-pass",
        ));
        Self {
            pipeline: GfxGraphicsPipeline::new(ctx, &ci, layout, "raster-shadow-pass"),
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
        depth_view: vk::ImageView,
        extent: vk::Extent2D,
        plan: ShadowPlan,
        opaque_draws: &[RasterDrawItem],
        alpha_mask_draws: &[RasterDrawItem],
    ) {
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
            .depth_attachment(&depth_attachment);

        cmd.cmd_begin_rendering(&render_info);
        if plan.enabled && (!opaque_draws.is_empty() || !alpha_mask_draws.is_empty()) {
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

            let light_vp: truvis_renderer_shader_binding::gpu::Float4x4 = plan.light_view_proj.into();
            for (draws, alpha_test) in [(opaque_draws, 0u32), (alpha_mask_draws, 1u32)] {
                for draw in draws {
                    let push = ShadowPushConstants {
                        light_view_proj: light_vp,
                        instance_idx: draw.instance_slot,
                        submesh_idx: draw.submesh_idx,
                        alpha_test_enabled: alpha_test,
                        _padding_0: 0,
                    };
                    cmd.cmd_push_constants(
                        self.pipeline.layout(),
                        vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                        0,
                        BytesConvert::bytes_of(&push),
                    );
                    cmd.cmd_bind_vertex_buffers(
                        0,
                        &[draw.vertex_buffer, draw.vertex_buffer],
                        &[draw.pos_offset, draw.uv_offset],
                    );
                    cmd.cmd_bind_index_buffer_raw(draw.index_buffer, 0, GpuGeometry::index_type());
                    cmd.draw_indexed(draw.index_count, 0, 1, 0, 0);
                }
            }
        }
        cmd.end_rendering();
    }
}

pub struct ShadowRgPass<'a> {
    pub pass: &'a ShadowPass,
    pub record_ctx: RenderPassRecordCtx<'a>,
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
        let depth_view = ctx.get_image_view(self.shadow_map).expect("ShadowRgPass: shadow_map view not found");
        self.pass.draw(
            ctx.cmd,
            &self.record_ctx,
            depth_view.handle(),
            self.extent,
            self.plan,
            self.opaque_draws,
            self.alpha_mask_draws,
        );
    }
}
