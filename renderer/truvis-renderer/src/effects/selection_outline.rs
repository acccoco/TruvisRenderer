//! 解耦于 `GpuScene` 的公用选中描边（直接读取 `GameWorld` 变换与 `GpuAssetSystem` 几何）。

use std::mem::size_of;

use ash::vk;

use renderer_kit::picking::WorldSubmeshSelection;
use renderer_kit::targets::{PerFrameImageSet, TargetImageDesc};
use truvis_gfx::basic::bytes::BytesConvert;
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::descriptors::DescriptorBinding;
use truvis_gfx::descriptors::descriptor::GfxDescriptorSetLayout;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo};
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::GfxImageRegistry;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::assets::GpuAssetSystem;
use truvis_render_runtime::assets::mesh_geometry::GpuGeometry;
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx};
use truvis_renderer_shader_binding::gpu;
use truvis_shader_manifest::ShaderArtifactPath;
use truvis_world::{GameWorld, NodeHandle};

/// 描边目标：支持单个 submesh 或整个 node 的全部 submesh。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutlineTarget {
    Submesh(WorldSubmeshSelection),
    Node(NodeHandle),
}

struct SelectionMaskDraw {
    model: glam::Mat4,
    vertex_buffer: vk::Buffer,
    pos_offset: vk::DeviceSize,
    index_buffer: vk::Buffer,
    index_count: u32,
}

#[derive(DescriptorBinding)]
struct SelectionOutlineCompositeDescriptorBinding {
    #[binding = 0]
    #[descriptor_type = "SAMPLED_IMAGE"]
    #[stage = "FRAGMENT"]
    #[count = 1]
    _mask_texture: (),
}

/// 跨模式公用的选中高亮描边（构造即就绪，无内部 `Option`）。
pub(crate) struct SelectionOutline {
    mask_pipeline: GfxGraphicsPipeline,
    composite_pipeline: GfxGraphicsPipeline,
    composite_descriptor_set_layout: GfxDescriptorSetLayout<SelectionOutlineCompositeDescriptorBinding>,
    present_format: vk::Format,
    masks: PerFrameImageSet,
    draws: Vec<SelectionMaskDraw>,
}

impl SelectionOutline {
    pub(crate) const MASK_FORMAT: vk::Format = vk::Format::R8_UNORM;
    const OUTLINE_RADIUS_PX: f32 = 2.0;
    const OUTLINE_COLOR: [f32; 4] = [0.08, 0.92, 1.0, 0.88];

    pub(crate) fn new(ctx: &mut GpuResourceCtx<'_>) -> Self {
        let info = ctx.present.swapchain_image_info();
        let global_sets = ctx.bindings.global_descriptor_sets();
        let mask_pipeline = Self::create_mask_pipeline(ctx.gfx, global_sets);
        let composite_descriptor_set_layout = GfxDescriptorSetLayout::<SelectionOutlineCompositeDescriptorBinding>::new(
            ctx.gfx,
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR,
            "selection-outline-composite-local-descriptor-layout",
        );
        let composite_pipeline =
            Self::create_composite_pipeline(ctx.gfx, info.image_format, global_sets, &composite_descriptor_set_layout);
        let masks = PerFrameImageSet::new(
            ctx.gfx,
            ctx.images,
            TargetImageDesc {
                name_prefix: "selection-outline-mask",
                format: Self::MASK_FORMAT,
                extent: info.image_extent,
                usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            },
            ctx.frame_timing.frame_id(),
        );
        Self {
            mask_pipeline,
            composite_pipeline,
            composite_descriptor_set_layout,
            present_format: info.image_format,
            masks,
            draws: Vec::new(),
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let info = ctx.present.swapchain_image_info();
        if self.present_format != info.image_format {
            let new_pipeline = Self::create_composite_pipeline(
                ctx.gfx,
                info.image_format,
                ctx.bindings.global_descriptor_sets(),
                &self.composite_descriptor_set_layout,
            );
            let old = std::mem::replace(&mut self.composite_pipeline, new_pipeline);
            old.destroy(ctx.gfx);
            self.present_format = info.image_format;
        }
        self.masks.destroy(ctx.gfx, ctx.images, DestroyReason::Resize);
        self.masks = PerFrameImageSet::new(
            ctx.gfx,
            ctx.images,
            TargetImageDesc {
                name_prefix: "selection-outline-mask",
                format: Self::MASK_FORMAT,
                extent: info.image_extent,
                usage: vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            },
            ctx.frame_timing.frame_id(),
        );
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.draws.clear();
        self.masks.destroy(gfx, images, DestroyReason::Shutdown);
        self.mask_pipeline.destroy(gfx);
        self.composite_pipeline.destroy(gfx);
        self.composite_descriptor_set_layout.destroy(gfx);
    }

    pub(crate) fn prepare_draws(&mut self, world: &GameWorld, gpu_assets: &GpuAssetSystem, target: Option<OutlineTarget>) {
        self.draws.clear();
        let Some(target) = target else {
            return;
        };
        let push_geom = |draws: &mut Vec<SelectionMaskDraw>, model: glam::Mat4, geom: &GpuGeometry| {
            draws.push(SelectionMaskDraw {
                model,
                vertex_buffer: geom.vertex_buffer.vk_buffer(),
                pos_offset: VertexLayoutSoA3D::pos_offset(geom.vertex_buffer.vertex_cnt()),
                index_buffer: geom.index_buffer.vk_buffer(),
                index_count: geom.index_cnt(),
            });
        };

        match target {
            OutlineTarget::Submesh(sel) => {
                let (Some(node), Some(binding)) = (world.node(sel.node), world.mesh_binding(sel.node)) else {
                    return;
                };
                if binding.mesh != sel.mesh {
                    return;
                }
                let Some(geoms) = gpu_assets.mesh_geometries(binding.mesh) else {
                    return;
                };
                if let Some(geom) = geoms.get(sel.submesh_index as usize) {
                    push_geom(&mut self.draws, node.world_transform, geom);
                }
            }
            OutlineTarget::Node(node_handle) => {
                let (Some(node), Some(binding)) = (world.node(node_handle), world.mesh_binding(node_handle)) else {
                    return;
                };
                let Some(geoms) = gpu_assets.mesh_geometries(binding.mesh) else {
                    return;
                };
                for geom in geoms {
                    push_geom(&mut self.draws, node.world_transform, geom);
                }
            }
        }
    }

    pub(crate) fn contribute_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &RenderFrameCtx<'a>,
        present_image: RgImageHandle,
        present_extent: vk::Extent2D,
    ) {
        if self.draws.is_empty() {
            return;
        }
        let frame_label = frame.frame_timing.frame_label();
        let mask_target = self.masks.target(frame_label);
        let mask_image = graph.import_image(
            "selection-outline-mask",
            mask_target.image,
            Some(mask_target.view),
            mask_target.format,
            RgImageState::UNDEFINED_TOP,
            None,
        );
        graph.add_pass(
            "selection-outline-mask",
            SelectionOutlineMaskRgPass {
                outline: self,
                frame: *frame,
                mask_image,
                extent: present_extent,
            },
        );
        graph.add_pass(
            "selection-outline-composite",
            SelectionOutlineCompositeRgPass {
                outline: self,
                frame: *frame,
                mask_image,
                present_image,
                extent: present_extent,
            },
        );
    }

    fn set_fullscreen_viewport(cmd: &GfxCommandBuffer, extent: vk::Extent2D) {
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
    }

    fn draw_mask(&self, cmd: &GfxCommandBuffer, frame: &RenderFrameCtx<'_>, view: vk::ImageView, extent: vk::Extent2D) {
        let color_attachment = vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue {
                color: vk::ClearColorValue { float32: [0.0; 4] },
            });
        let render_info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(extent.into())
            .color_attachments(std::slice::from_ref(&color_attachment));

        let frame_label = frame.frame_timing.frame_label();
        cmd.cmd_begin_rendering(&render_info);
        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.mask_pipeline.handle());
        Self::set_fullscreen_viewport(cmd, extent);
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::GRAPHICS,
            self.mask_pipeline.layout(),
            0,
            &frame.global_descriptors.global_sets(frame_label),
            None,
        );
        for draw in &self.draws {
            let push = gpu::renderer::render_passes::selection_outline::MaskPushConstant {
                model: draw.model.into(),
            };
            cmd.cmd_push_constants(
                self.mask_pipeline.layout(),
                vk::ShaderStageFlags::VERTEX,
                0,
                BytesConvert::bytes_of(&push),
            );
            cmd.cmd_bind_vertex_buffers(0, &[draw.vertex_buffer], &[draw.pos_offset]);
            cmd.cmd_bind_index_buffer_raw(draw.index_buffer, 0, GpuGeometry::index_type());
            cmd.draw_indexed(draw.index_count, 0, 1, 0, 0);
        }
        cmd.end_rendering();
    }

    fn draw_composite(
        &self,
        cmd: &GfxCommandBuffer,
        frame: &RenderFrameCtx<'_>,
        mask_view: vk::ImageView,
        present_view: vk::ImageView,
        extent: vk::Extent2D,
    ) {
        let frame_label = frame.frame_timing.frame_label();
        let descriptor_writes = [SelectionOutlineCompositeDescriptorBinding::mask_texture().write_image(
            vk::DescriptorSet::null(),
            0,
            vec![
                vk::DescriptorImageInfo::default()
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                    .image_view(mask_view),
            ],
        )];
        let push_constants = gpu::renderer::render_passes::selection_outline::CompositePushConstant {
            target_size: glam::vec2(extent.width as f32, extent.height as f32).into(),
            _padding_0: glam::Vec2::ZERO.into(),
            color: glam::Vec4::from_array(Self::OUTLINE_COLOR).into(),
            radius_px: Self::OUTLINE_RADIUS_PX,
            _padding_1: 0.0,
            _padding_2: 0.0,
            _padding_3: 0.0,
        };

        let color_attachment = vk::RenderingAttachmentInfo::default()
            .image_view(present_view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE);
        let render_info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(extent.into())
            .color_attachments(std::slice::from_ref(&color_attachment));

        cmd.cmd_begin_rendering(&render_info);
        cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.composite_pipeline.handle());
        cmd.push_descriptor_set(
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline.layout(),
            gpu::renderer::render_passes::selection_outline::SET_NUM,
            &descriptor_writes,
        );
        Self::set_fullscreen_viewport(cmd, extent);
        cmd.bind_descriptor_sets(
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline.layout(),
            0,
            &frame.global_descriptors.global_sets(frame_label),
            None,
        );
        cmd.cmd_push_constants(
            self.composite_pipeline.layout(),
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            BytesConvert::bytes_of(&push_constants),
        );
        cmd.cmd_draw(6, 1, 0, 0);
        cmd.end_rendering();
    }

    fn create_mask_pipeline(gfx: &Gfx, global_descriptor_sets: &GlobalDescriptorSets) -> GfxGraphicsPipeline {
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        ci.vertex_shader_stage(&ShaderArtifactPath::resolve("renderer", "selection_outline/mask.vs.slang"), c"main");
        ci.fragment_shader_stage(&ShaderArtifactPath::resolve("renderer", "selection_outline/mask.ps.slang"), c"main");
        ci.vertex_binding(vec![vk::VertexInputBindingDescription {
            binding: 0,
            stride: size_of::<glam::Vec3>() as u32,
            input_rate: vk::VertexInputRate::VERTEX,
        }]);
        ci.vertex_attribute(vec![vk::VertexInputAttributeDescription {
            binding: 0,
            location: 0,
            format: vk::Format::R32G32B32_SFLOAT,
            offset: 0,
        }]);
        ci.attach_info(vec![Self::MASK_FORMAT], None, None);
        ci.cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE);
        ci.depth_test(None, false, false);
        ci.color_blend(
            vec![
                vk::PipelineColorBlendAttachmentState::default()
                    .blend_enable(false)
                    .color_write_mask(vk::ColorComponentFlags::R),
            ],
            [0.0; 4],
        );
        ci.descriptor_set_layouts(&global_descriptor_sets.global_set_layouts());
        ci.push_constant_range(
            vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX)
                .offset(0)
                .size(size_of::<gpu::renderer::render_passes::selection_outline::MaskPushConstant>() as u32),
        );
        GfxGraphicsPipeline::new(gfx, &ci, "selection-outline-mask")
    }

    fn create_composite_pipeline(
        gfx: &Gfx,
        present_format: vk::Format,
        global_descriptor_sets: &GlobalDescriptorSets,
        descriptor_set_layout: &GfxDescriptorSetLayout<SelectionOutlineCompositeDescriptorBinding>,
    ) -> GfxGraphicsPipeline {
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        ci.vertex_shader_stage(
            &ShaderArtifactPath::resolve("renderer", "selection_outline/composite.slang"),
            c"vsmain",
        );
        ci.fragment_shader_stage(
            &ShaderArtifactPath::resolve("renderer", "selection_outline/composite.slang"),
            c"psmain",
        );
        ci.vertex_binding(vec![]);
        ci.vertex_attribute(vec![]);
        ci.attach_info(vec![present_format], None, None);
        ci.cull_mode(vk::CullModeFlags::NONE, vk::FrontFace::COUNTER_CLOCKWISE);
        ci.depth_test(None, false, false);
        ci.color_blend(
            vec![
                vk::PipelineColorBlendAttachmentState::default()
                    .blend_enable(true)
                    .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                    .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                    .color_blend_op(vk::BlendOp::ADD)
                    .src_alpha_blend_factor(vk::BlendFactor::ONE)
                    .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                    .alpha_blend_op(vk::BlendOp::ADD)
                    .color_write_mask(vk::ColorComponentFlags::RGBA),
            ],
            [0.0; 4],
        );
        let mut descriptor_set_layouts = global_descriptor_sets.global_set_layouts();
        assert_eq!(gpu::renderer::render_passes::selection_outline::SET_NUM, descriptor_set_layouts.len() as u32);
        descriptor_set_layouts.push(descriptor_set_layout.handle());
        ci.descriptor_set_layouts(&descriptor_set_layouts);
        ci.push_constant_range(
            vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
                .offset(0)
                .size(size_of::<gpu::renderer::render_passes::selection_outline::CompositePushConstant>() as u32),
        );
        GfxGraphicsPipeline::new(gfx, &ci, "selection-outline-composite")
    }
}

struct SelectionOutlineMaskRgPass<'a> {
    outline: &'a SelectionOutline,
    frame: RenderFrameCtx<'a>,
    mask_image: RgImageHandle,
    extent: vk::Extent2D,
}

impl RgPass for SelectionOutlineMaskRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.write_image(self.mask_image, RgImageState::COLOR_ATTACHMENT_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let mask_view = ctx.get_image_view(self.mask_image).expect("SelectionOutlineMask: mask image not found").handle();
        self.outline.draw_mask(ctx.cmd, &self.frame, mask_view, self.extent);
    }
}

struct SelectionOutlineCompositeRgPass<'a> {
    outline: &'a SelectionOutline,
    frame: RenderFrameCtx<'a>,
    mask_image: RgImageHandle,
    present_image: RgImageHandle,
    extent: vk::Extent2D,
}

impl RgPass for SelectionOutlineCompositeRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_image(self.mask_image, RgImageState::SHADER_READ_FRAGMENT);
        builder.read_write_image(self.present_image, RgImageState::COLOR_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let mask_view = ctx.get_image_view(self.mask_image).expect("SelectionOutlineComposite: mask image not found").handle();
        let present_view =
            ctx.get_image_view(self.present_image).expect("SelectionOutlineComposite: present not found").handle();
        self.outline.draw_composite(ctx.cmd, &self.frame, mask_view, present_view, self.extent);
    }
}
