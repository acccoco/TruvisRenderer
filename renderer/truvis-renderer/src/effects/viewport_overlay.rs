//! 合并后的无深度 Viewport Overlay 渲染器（构造即就绪，无内部 `Option`）。

use std::mem::{offset_of, size_of};

use ash::vk;

use truvis_gfx::gfx::Gfx;
use truvis_gfx::pipelines::graphics_pipeline::{GfxGraphicsPipeline, GfxGraphicsPipelineCreateInfo};
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::vertex_buffer::GfxVertexBuffer;
use truvis_render_graph::FrameLabel;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext};
use truvis_render_runtime::{RenderFrameCtx, RenderView};
use truvis_shader_manifest::ShaderArtifactPath;
use truvis_world::LightTarget;

pub(crate) use truvis_renderer_shader_binding::gpu::renderer::render_passes::viewport_overlay::Vertex as ViewportOverlayVertex;

use crate::overlay::geometry::OverlayGeometry;
use crate::overlay::light::LightOverlay;
use crate::transform_gizmo::TransformGizmo;

pub(crate) struct ViewportOverlayVertexLayout;

impl GfxVertexLayout for ViewportOverlayVertexLayout {
    fn vertex_input_bindings() -> Vec<vk::VertexInputBindingDescription> {
        vec![
            vk::VertexInputBindingDescription::default()
                .binding(0)
                .stride(size_of::<ViewportOverlayVertex>() as u32)
                .input_rate(vk::VertexInputRate::VERTEX),
        ]
    }

    fn vertex_input_attributes() -> Vec<vk::VertexInputAttributeDescription> {
        vec![
            vk::VertexInputAttributeDescription::default()
                .binding(0)
                .location(0)
                .format(vk::Format::R32G32B32A32_SFLOAT)
                .offset(offset_of!(ViewportOverlayVertex, position) as u32),
            vk::VertexInputAttributeDescription::default()
                .binding(0)
                .location(1)
                .format(vk::Format::R32G32B32A32_SFLOAT)
                .offset(offset_of!(ViewportOverlayVertex, color) as u32),
        ]
    }

    fn buffer_size(vertex_cnt: usize) -> usize {
        vertex_cnt * size_of::<ViewportOverlayVertex>()
    }
}

/// 所有 viewport 辅助图形（灯光图标、Gizmo、坐标轴）的唯一 GPU owner。
pub(crate) struct ViewportOverlay {
    pipeline: GfxGraphicsPipeline,
    format: vk::Format,
    /// 当前 frame label 已由 Runtime 等待；只写或扩容该副本，不改仍在飞行中的 buffer。
    buffers: [GfxVertexBuffer<ViewportOverlayVertexLayout>; FrameLabel::COUNT],
    vertices: Vec<ViewportOverlayVertex>,
    vertex_count: u32,
}

impl ViewportOverlay {
    pub(crate) fn new(gfx: &Gfx, format: vk::Format) -> Self {
        Self {
            pipeline: Self::create_pipeline(gfx, format),
            format,
            buffers: FrameLabel::ALL.map(|label| Self::new_buffer(gfx, label, 2048)),
            vertices: Vec::new(),
            vertex_count: 0,
        }
    }

    pub(crate) fn on_resize(&mut self, gfx: &Gfx, format: vk::Format) {
        if self.format != format {
            let old = std::mem::replace(&mut self.pipeline, Self::create_pipeline(gfx, format));
            old.destroy(gfx);
            self.format = format;
        }
    }

    pub(crate) fn destroy(mut self, gfx: &Gfx) {
        self.vertices.clear();
        for buffer in &mut self.buffers {
            buffer.destroy_mut(gfx, DestroyReason::Shutdown);
        }
        self.pipeline.destroy(gfx);
    }

    pub(crate) fn prepare_render(
        &mut self,
        frame: &RenderFrameCtx<'_>,
        view: &RenderView,
        lights: &LightOverlay,
        gizmo: &TransformGizmo,
        selected: Option<LightTarget>,
    ) {
        self.vertices.clear();
        self.vertex_count = 0;
        let extent = frame.present.swapchain_image_info().image_extent;
        if extent.width == 0 || extent.height == 0 {
            return;
        }
        let viewport = glam::vec2(extent.width as f32, extent.height as f32);
        let mut geometry = OverlayGeometry::new(viewport, &mut self.vertices);
        lights.append_geometry(&mut geometry, selected);
        gizmo.append_geometry(&mut geometry);
        geometry.coordinate_gizmo(view);

        self.vertex_count = self.vertices.len() as u32;
        if self.vertex_count == 0 {
            return;
        }
        let label = frame.frame_timing.frame_label();
        let buffer = &mut self.buffers[*label];
        if buffer.vertex_cnt() < self.vertices.len() {
            let capacity = self.vertices.len().next_power_of_two();
            log::debug!("Viewport overlay buffer {label}: {} -> {capacity} vertices", buffer.vertex_cnt());
            buffer.destroy_mut(frame.gfx, DestroyReason::ImmediateRelease);
            *buffer = Self::new_buffer(frame.gfx, label, capacity);
        }
        buffer.transfer_data_by_mmap(frame.gfx, &self.vertices);
    }

    pub(crate) fn contribute_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &RenderFrameCtx<'a>,
        present_image: RgImageHandle,
    ) {
        let extent = frame.present.swapchain_image_info().image_extent;
        if self.vertex_count == 0 || extent.width == 0 || extent.height == 0 {
            return;
        }
        let label = frame.frame_timing.frame_label();
        graph.add_pass(
            "viewport-overlay",
            ViewportOverlayRgPass {
                pipeline: &self.pipeline,
                present_image,
                extent,
                vertices: self.buffers[*label].vk_buffer(),
                vertex_count: self.vertex_count,
            },
        );
    }

    fn create_pipeline(gfx: &Gfx, format: vk::Format) -> GfxGraphicsPipeline {
        let mut ci = GfxGraphicsPipelineCreateInfo::default();
        let shader = ShaderArtifactPath::resolve("renderer", "ui/viewport_overlay.slang");
        ci.vertex_shader_stage(&shader, c"vsmain");
        ci.fragment_shader_stage(&shader, c"psmain");
        ci.vertex_binding(ViewportOverlayVertexLayout::vertex_input_bindings());
        ci.vertex_attribute(ViewportOverlayVertexLayout::vertex_input_attributes());
        ci.attach_info(vec![format], None, None);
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
        GfxGraphicsPipeline::new(gfx, &ci, "viewport-overlay")
    }

    fn new_buffer(gfx: &Gfx, label: FrameLabel, capacity: usize) -> GfxVertexBuffer<ViewportOverlayVertexLayout> {
        GfxVertexBuffer::new(gfx, capacity, true, format!("viewport-overlay-{label}"))
    }
}

struct ViewportOverlayRgPass<'a> {
    pipeline: &'a GfxGraphicsPipeline,
    present_image: RgImageHandle,
    extent: vk::Extent2D,
    vertices: vk::Buffer,
    vertex_count: u32,
}

impl RgPass for ViewportOverlayRgPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_write_image(self.present_image, RgImageState::COLOR_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        let attachment = vk::RenderingAttachmentInfo::default()
            .image_view(ctx.get_image_view(self.present_image).expect("viewport overlay present target").handle())
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE);
        let rect = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: self.extent,
        };
        let info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(rect)
            .color_attachments(std::slice::from_ref(&attachment));
        ctx.cmd.cmd_begin_rendering(&info);
        ctx.cmd.cmd_bind_pipeline(vk::PipelineBindPoint::GRAPHICS, self.pipeline.handle());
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
        ctx.cmd.cmd_set_scissor(0, &[rect]);
        ctx.cmd.cmd_bind_vertex_buffers(0, &[self.vertices], &[0]);
        ctx.cmd.cmd_draw(self.vertex_count, 1, 0, 0);
        ctx.cmd.end_rendering();
    }
}
