use std::sync::LazyLock;

use ash::vk;
use enum_map::{Enum, EnumMap, enum_map};
use imgui::TextureId;
use itertools::Itertools;

use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::descriptors::DescriptorBinding;
use truvis_gfx::descriptors::descriptor::GfxDescriptorSetLayout;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::{
    graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo},
    shader::GfxShaderStageInfo,
};
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::{FrameLabel, GfxImageRegistry, GfxImageViewHandle};
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;

use super::gui_mesh::GuiMesh;
use super::gui_vertex_layout::ImGuiVertexLayoutAoS;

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
            path: ShaderArtifactPath::resolve("renderer", "ui/imgui.slang"),
        },
        ShaderStage::Fragment => GfxShaderStageInfo {
            stage: vk::ShaderStageFlags::FRAGMENT,
            entry_point: c"psmain",
            path: ShaderArtifactPath::resolve("renderer", "ui/imgui.slang"),
        },
    }
});

#[derive(DescriptorBinding)]
struct GuiDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "FRAGMENT"]
    #[count = 1]
    _texture: (),
}

/// `GfxGraphicsPipeline` 已独占 `vk::PipelineLayout`。
pub(super) struct GuiPass {
    color_format: vk::Format,
    pipeline: GfxGraphicsPipeline,
    descriptor_set_layout: GfxDescriptorSetLayout<GuiDescriptorBinding>,
}

impl GuiPass {
    pub(super) fn new(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets, color_format: vk::Format) -> Self {
        let descriptor_set_layout = GfxDescriptorSetLayout::<GuiDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "ui-pass-local-descriptor-layout",
        );
        let mut descriptor_set_layouts = global_descriptor_sets.global_set_layouts();
        assert_eq!(gpu::renderer::kit::ui_imgui::SET_NUM, descriptor_set_layouts.len() as u32);
        descriptor_set_layouts.push(descriptor_set_layout.handle());

        let color_blend_attachments = vec![
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B
                        | vk::ColorComponentFlags::A,
                )
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .src_alpha_blend_factor(vk::BlendFactor::ONE)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .alpha_blend_op(vk::BlendOp::ADD),
        ];

        let mut create_info = GfxGraphicsPipelineCreateInfo::default();
        create_info
            .descriptor_set_layouts(&descriptor_set_layouts)
            .push_constant_range(vk::PushConstantRange {
                stage_flags: vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                offset: 0,
                size: size_of::<gpu::renderer::kit::ui_imgui::PushConstant>() as u32,
            })
            .shader_stages(SHADER_STAGES.values().cloned().collect_vec())
            .vertex_attribute(ImGuiVertexLayoutAoS::vertex_input_attributes())
            .vertex_binding(ImGuiVertexLayoutAoS::vertex_input_bindings())
            .cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::CLOCKWISE)
            .color_blend(color_blend_attachments, [0.0; 4])
            .depth_test(Some(vk::CompareOp::ALWAYS), false, false)
            .attach_info(vec![color_format], None, None);

        let pipeline = GfxGraphicsPipeline::new(gfx, &create_info, "uipass");

        Self {
            color_format,
            pipeline,
            descriptor_set_layout,
        }
    }

    pub(super) fn destroy(self, gfx: &Gfx) {
        self.pipeline.destroy(gfx);
        self.descriptor_set_layout.destroy(gfx);
    }

    pub(super) fn rebuild_for_format(
        &mut self,
        gfx: &Gfx,
        global_descriptor_sets: &GlobalDescriptorSets,
        color_format: vk::Format,
    ) {
        if self.color_format == color_format {
            return;
        }
        let replacement = Self::new(gfx, global_descriptor_sets, color_format);
        let old = std::mem::replace(self, replacement);
        old.destroy(gfx);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &self,
        frame_label: FrameLabel,
        global_descriptor_sets: &GlobalDescriptorSets,
        images: &GfxImageRegistry,
        canvas_color_view: vk::ImageView,
        canvas_extent: vk::Extent2D,
        cmd: &GfxCommandBuffer,
        gui_mesh: &GuiMesh,
        draw_data: &imgui::DrawData,
        tex_slots: &[(TextureId, GfxImageViewHandle)],
    ) {
        let color_attach_info = vk::RenderingAttachmentInfo::default()
            .image_view(canvas_color_view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE);

        let render_info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(canvas_extent.into())
            .color_attachments(std::slice::from_ref(&color_attach_info));

        let viewport = vk::Viewport {
            width: draw_data.framebuffer_scale[0] * draw_data.display_size[0],
            height: draw_data.framebuffer_scale[1] * draw_data.display_size[1],
            min_depth: 0.0,
            ..Default::default()
        };

        let layout = self.pipeline.layout();
        cmd.cmd_begin_rendering(&render_info);
        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.pipeline.handle());
        cmd.cmd_set_viewport(0, std::slice::from_ref(&viewport));

        let push_constant = gpu::renderer::kit::ui_imgui::PushConstant {
            ortho: glam::Mat4::orthographic_rh(
                0.0,
                draw_data.display_size[0],
                0.0,
                draw_data.display_size[1],
                -1.0,
                1.0,
            )
            .into(),
        };

        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &global_descriptor_sets.global_sets(frame_label),
            None,
        );
        cmd.cmd_push_constants(
            layout,
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            BytesConvert::bytes_of(&push_constant),
        );

        cmd.cmd_bind_index_buffer(&gui_mesh.index_buffer, 0);
        cmd.cmd_bind_vertex_buffers(0, &[gui_mesh.vertex_buffer.vk_buffer()], &[0]);

        let mut index_offset = 0;
        let mut vertex_offset = 0;
        let mut last_texture_id: Option<TextureId> = None;
        let clip_offset = draw_data.display_pos;
        let clip_scale = draw_data.framebuffer_scale;

        for draw_list in draw_data.draw_lists() {
            for command in draw_list.commands() {
                match command {
                    imgui::DrawCmd::Elements {
                        count,
                        cmd_params:
                            imgui::DrawCmdParams {
                                clip_rect,
                                texture_id,
                                vtx_offset,
                                idx_offset,
                            },
                    } => {
                        let clip_left = ((clip_rect[0] - clip_offset[0]) * clip_scale[0]).max(0.0);
                        let clip_top = ((clip_rect[1] - clip_offset[1]) * clip_scale[1]).max(0.0);
                        let clip_right =
                            ((clip_rect[2] - clip_offset[0]) * clip_scale[0]).min(canvas_extent.width as f32);
                        let clip_bottom =
                            ((clip_rect[3] - clip_offset[1]) * clip_scale[1]).min(canvas_extent.height as f32);
                        if clip_right <= clip_left || clip_bottom <= clip_top {
                            continue;
                        }

                        let scissors = [vk::Rect2D {
                            offset: vk::Offset2D {
                                x: clip_left as i32,
                                y: clip_top as i32,
                            },
                            extent: vk::Extent2D {
                                width: (clip_right - clip_left) as u32,
                                height: (clip_bottom - clip_top) as u32,
                            },
                        }];
                        cmd.cmd_set_scissor(0, &scissors);

                        if Some(texture_id) != last_texture_id {
                            let Some((_, view_handle)) = tex_slots.iter().find(|(id, _)| *id == texture_id) else {
                                log::warn!("GuiPass: missing texture id {texture_id:?}");
                                continue;
                            };
                            let Some(image_view) = images.get_image_view(*view_handle) else {
                                log::warn!("GuiPass: missing image view for texture id {texture_id:?}");
                                continue;
                            };
                            let descriptor_writes = [GuiDescriptorBinding::texture().write_image(
                                vk::DescriptorSet::null(),
                                0,
                                vec![
                                    vk::DescriptorImageInfo::default()
                                        .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                                        .image_view(image_view.handle()),
                                ],
                            )];
                            cmd.push_descriptor_set(
                                vk::PipelineBindPoint::GRAPHICS,
                                layout,
                                gpu::renderer::kit::ui_imgui::SET_NUM,
                                &descriptor_writes,
                            );
                            last_texture_id = Some(texture_id);
                        }

                        cmd.draw_indexed(
                            count as u32,
                            index_offset + idx_offset as u32,
                            1,
                            0,
                            vertex_offset + vtx_offset as i32,
                        );
                    }
                    imgui::DrawCmd::ResetRenderState => {
                        log::warn!("imgui reset render state");
                    }
                    imgui::DrawCmd::RawCallback { .. } => {
                        log::warn!("imgui raw callback");
                    }
                }
            }

            index_offset += draw_list.idx_buffer().len() as u32;
            vertex_offset += draw_list.vtx_buffer().len() as i32;
        }
        cmd.end_rendering();
    }
}
