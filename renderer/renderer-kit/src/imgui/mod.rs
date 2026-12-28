//! Renderer 共用的 ImGui Vulkan 后端与基础诊断控件。

pub mod widgets;

mod gui_mesh;
mod gui_pass;
mod gui_vertex_layout;

use ash::vk;
use imgui::{DrawData, TextureId, Ui};

use truvis_gfx::basic::color::LabelColor;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::image_view::GfxImageViewDesc;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_path::TruvisPath;
use truvis_render_graph::render_graph::{
    RenderGraphBuilder, RgImageHandle, RgImageState, RgPass, RgPassBuilder, RgPassContext,
};
use truvis_render_graph::{FrameLabel, GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};
use truvis_render_loop::input_event::{ElementState, InputEvent, MouseButton};
use truvis_render_runtime::bindings::global_descriptor_sets::GlobalDescriptorSets;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx};

use self::gui_mesh::GuiMesh;
use self::gui_pass::GuiPass;

const FONT_TEXTURE_ID: usize = 0;

/// 构造即就绪的 ImGui GPU 渲染器（消除原内部二阶段 `Option` 与每帧 `HashMap` 分配）。
pub struct ImGuiRenderer {
    imgui_ctx: imgui::Context,
    hidpi_factor: f64,
    draw_data: Option<*const DrawData>,
    gui_pass: GuiPass,
    gui_meshes: [GuiMesh; FrameLabel::COUNT],
    tex_slots: Vec<(TextureId, GfxImageViewHandle)>,
    fonts_image_handle: GfxImageHandle,
    fonts_image_view_handle: GfxImageViewHandle,
}

impl ImGuiRenderer {
    pub fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        global_descriptor_sets: &GlobalDescriptorSets,
        color_format: vk::Format,
        display_size: [u32; 2],
        hidpi_factor: f64,
    ) -> Self {
        assert!(hidpi_factor.is_finite() && hidpi_factor > 0.0, "invalid ImGui scale factor");
        let mut imgui_ctx = imgui::Context::create();
        imgui_ctx.set_ini_filename(None);
        {
            let style = imgui_ctx.style_mut();
            style.use_dark_colors();
            style.colors[imgui::StyleColor::WindowBg as usize] = [0.1, 0.1, 0.1, 0.9];
        }
        imgui_ctx.io_mut().display_size = [display_size[0] as f32, display_size[1] as f32];

        let gui_pass = GuiPass::new(gfx, global_descriptor_sets, color_format);
        let gui_meshes = FrameLabel::ALL.map(|label| GuiMesh::new(gfx, label));
        let (fonts_image_handle, fonts_image_view_handle) = Self::build_font_atlas(&mut imgui_ctx, hidpi_factor, gfx, images);

        Self {
            imgui_ctx,
            hidpi_factor,
            draw_data: None,
            gui_pass,
            gui_meshes,
            tex_slots: vec![(TextureId::new(FONT_TEXTURE_ID), fonts_image_view_handle)],
            fonts_image_handle,
            fonts_image_view_handle,
        }
    }

    pub fn captures_mouse(&self) -> bool {
        self.imgui_ctx.io().want_capture_mouse
    }

    pub fn set_display_size(&mut self, physical_size: [u32; 2]) {
        self.imgui_ctx.io_mut().display_size = [physical_size[0] as f32, physical_size[1] as f32];
    }

    pub fn rebuild_fonts(&mut self, factor: f64, ctx: &mut GpuResourceCtx<'_>) {
        assert!(factor.is_finite() && factor > 0.0, "invalid ImGui scale factor");
        self.hidpi_factor = factor;
        self.draw_data = None;
        let (new_image, new_view) = Self::build_font_atlas(&mut self.imgui_ctx, factor, ctx.gfx, ctx.images);
        let old_image = std::mem::replace(&mut self.fonts_image_handle, new_image);
        self.fonts_image_view_handle = new_view;
        self.tex_slots.clear();
        self.tex_slots.push((TextureId::new(FONT_TEXTURE_ID), new_view));
        ctx.images.release_image_immediate(ctx.gfx, old_image, DestroyReason::ImmediateRelease);
    }

    pub fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        let info = ctx.present.swapchain_image_info();
        self.set_display_size([info.image_extent.width, info.image_extent.height]);
        self.gui_pass.rebuild_for_format(ctx.gfx, ctx.bindings.global_descriptor_sets(), info.image_format);
    }

    pub fn on_input(&mut self, event: &InputEvent) -> bool {
        let io = self.imgui_ctx.io_mut();
        let captured = match event {
            InputEvent::Resized {
                physical_width,
                physical_height,
            } => {
                io.display_size = [*physical_width as f32, *physical_height as f32];
                false
            }
            InputEvent::MouseMoved { physical_position } => {
                io.add_mouse_pos_event([physical_position[0] as f32, physical_position[1] as f32]);
                io.want_capture_mouse
            }
            InputEvent::MouseButtonInput { button, state } => {
                if let Some(mouse_button) = match button {
                    MouseButton::Left => Some(imgui::MouseButton::Left),
                    MouseButton::Right => Some(imgui::MouseButton::Right),
                    MouseButton::Middle => Some(imgui::MouseButton::Middle),
                    _ => None,
                } {
                    io.add_mouse_button_event(mouse_button, *state == ElementState::Pressed);
                }
                io.want_capture_mouse
            }
            InputEvent::MouseWheel { delta } => {
                io.add_mouse_wheel_event([0.0, *delta as f32]);
                io.want_capture_mouse
            }
            InputEvent::KeyboardInput { .. } => io.want_capture_keyboard,
            InputEvent::Focused(focused) => {
                if !focused {
                    for button in [
                        imgui::MouseButton::Left,
                        imgui::MouseButton::Right,
                        imgui::MouseButton::Middle,
                    ] {
                        io.add_mouse_button_event(button, false);
                    }
                }
                false
            }
            InputEvent::ScaleFactorChanged { .. } | InputEvent::Other => false,
        };
        captured && !event.updates_state()
    }

    pub fn build_frame(&mut self, delta_time: std::time::Duration, build_ui: impl FnOnce(&Ui)) {
        self.draw_data = None;
        self.imgui_ctx.io_mut().update_delta_time(delta_time);
        let ui = self.imgui_ctx.new_frame();
        build_ui(ui);
        self.draw_data = Some(self.imgui_ctx.render() as *const DrawData);
    }

    pub fn prepare_render_data(&mut self, frame: &RenderFrameCtx<'_>) {
        let draw_data = self
            .draw_data
            .map(|ptr| unsafe { &*ptr })
            .expect("ImGuiRenderer::prepare_render_data called before build_frame");
        let frame_label = frame.frame_timing.frame_label();

        frame.gfx.gfx_queue().begin_label("[ui-pass]create-mesh", LabelColor::COLOR_STAGE);
        {
            let mesh = &mut self.gui_meshes[*frame_label];
            mesh.grow_if_needed(frame.gfx, draw_data);
            mesh.fill_vertex_buffer(frame.gfx, draw_data);
            mesh.fill_index_buffer(frame.gfx, draw_data);
        }
        frame.gfx.gfx_queue().end_label();

        self.tex_slots.clear();
        self.tex_slots.push((TextureId::new(FONT_TEXTURE_ID), self.fonts_image_view_handle));
    }

    pub fn contribute_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &'a RenderFrameCtx<'a>,
        canvas_color: RgImageHandle,
        canvas_extent: vk::Extent2D,
    ) {
        let frame_label = frame.frame_timing.frame_label();
        graph.add_pass(
            "gui",
            GuiRenderGraphPass {
                gui_pass: &self.gui_pass,
                frame: *frame,
                ui_draw_data: self.draw_data(),
                gui_mesh: &self.gui_meshes[*frame_label],
                tex_slots: &self.tex_slots,
                canvas_color,
                canvas_extent,
            },
        );
    }

    pub fn destroy(mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        self.draw_data = None;
        self.tex_slots.clear();
        images.release_image_immediate(gfx, self.fonts_image_handle, DestroyReason::Shutdown);
        for mesh in &mut self.gui_meshes {
            mesh.destroy_mut(gfx);
        }
        self.gui_pass.destroy(gfx);
    }

    fn draw_data(&self) -> &DrawData {
        self.draw_data.map(|ptr| unsafe { &*ptr }).expect("ImGuiRenderer draw data requested before build_frame")
    }

    fn build_font_atlas(
        imgui_ctx: &mut imgui::Context,
        hidpi_factor: f64,
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
    ) -> (GfxImageHandle, GfxImageViewHandle) {
        let font_size = (10.0 * hidpi_factor) as f32;
        assert!(font_size.is_finite() && font_size > 0.0, "unrepresentable ImGui font size");
        let font_data = std::fs::read(TruvisPath::resources("mplus-1p-regular.ttf")).unwrap();

        imgui_ctx.fonts().clear();
        imgui_ctx.fonts().add_font(&[
            imgui::FontSource::DefaultFontData {
                config: Some(imgui::FontConfig {
                    size_pixels: font_size,
                    ..Default::default()
                }),
            },
            imgui::FontSource::TtfData {
                data: font_data.as_ref(),
                size_pixels: font_size,
                config: Some(imgui::FontConfig {
                    rasterizer_multiply: 1.75,
                    glyph_ranges: imgui::FontGlyphRanges::japanese(),
                    ..Default::default()
                }),
            },
        ]);
        imgui_ctx.fonts().tex_id = TextureId::new(FONT_TEXTURE_ID);
        let io = imgui_ctx.io_mut();
        io.font_global_scale = 1.0;
        io.config_flags |= imgui::ConfigFlags::DOCKING_ENABLE;

        let atlas = imgui_ctx.fonts().build_rgba32_texture();
        let fonts_image = GfxImage::from_rgba8(gfx, atlas.width, atlas.height, atlas.data, "imgui-fonts");
        let image_handle = images.register_image(fonts_image);
        let view_handle = images.get_or_create_image_view(
            gfx,
            image_handle,
            GfxImageViewDesc::new_2d(vk::Format::R8G8B8A8_UNORM, vk::ImageAspectFlags::COLOR),
            "imgui-fonts",
        );
        (image_handle, view_handle)
    }
}

struct GuiRenderGraphPass<'a> {
    gui_pass: &'a GuiPass,
    frame: RenderFrameCtx<'a>,
    ui_draw_data: &'a DrawData,
    gui_mesh: &'a GuiMesh,
    tex_slots: &'a [(TextureId, GfxImageViewHandle)],
    canvas_color: RgImageHandle,
    canvas_extent: vk::Extent2D,
}

impl RgPass for GuiRenderGraphPass<'_> {
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        builder.read_write_image(self.canvas_color, RgImageState::COLOR_ATTACHMENT_READ_WRITE);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        if self.ui_draw_data.total_vtx_count == 0 {
            return;
        }
        let canvas_color_view = ctx.get_image_view(self.canvas_color).expect("GuiPass: canvas_color not found");
        self.gui_pass.draw(
            self.frame.frame_timing.frame_label(),
            self.frame.global_descriptors,
            ctx.images,
            canvas_color_view.handle(),
            self.canvas_extent,
            ctx.cmd,
            self.gui_mesh,
            self.ui_draw_data,
            self.tex_slots,
        );
    }
}
