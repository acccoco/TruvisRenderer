use ash::vk;
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use truvis_gfx::commands::semaphore::GfxSemaphore;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::image_view::GfxImageViewDesc;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::swapchain::surface::GfxSurface;
use truvis_gfx::swapchain::swapchain::{GfxSwapchain, GfxSwapchainAcquireResult, GfxSwapchainImageInfo};
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState, RgSemaphoreInfo};
use truvis_render_graph::{FrameLabel, GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};

use crate::runtime_defaults::DefaultRenderRuntimeSettings;

/// 已导入 RenderGraph 的当前窗口 present target。
pub struct ImportedPresentTarget {
    pub image: RgImageHandle,
    pub image_info: GfxSwapchainImageInfo,
}

/// `SwapchainPresenter` 的阶段化只读视图。
#[derive(Copy, Clone)]
pub struct PresentView<'a> {
    presenter: &'a SwapchainPresenter,
}

impl<'a> PresentView<'a> {
    pub fn import_current_target(
        self,
        graph: &mut RenderGraphBuilder<'_>,
        frame_label: FrameLabel,
    ) -> ImportedPresentTarget {
        let (image_handle, view_handle) = self.presenter.current_image_and_view();
        let image_info = self.swapchain_image_info();
        let present_image = graph.import_image(
            "present-image",
            image_handle,
            Some(view_handle),
            image_info.image_format,
            RgImageState::UNDEFINED_BOTTOM,
            Some(RgSemaphoreInfo::binary(
                self.presenter.current_present_complete_semaphore(frame_label).handle(),
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
            )),
        );
        graph.export_image(
            present_image,
            RgImageState::PRESENT_BOTTOM,
            Some(RgSemaphoreInfo::binary(
                self.presenter.current_render_compute_semaphore().handle(),
                vk::PipelineStageFlags2::BOTTOM_OF_PIPE,
            )),
        );

        ImportedPresentTarget {
            image: present_image,
            image_info,
        }
    }

    pub fn swapchain_image_info(self) -> GfxSwapchainImageInfo {
        self.presenter.swapchain_image_info()
    }
}

/// 窗口 surface、swapchain image/view 和 present 同步对象的 owner。
pub(crate) struct SwapchainPresenter {
    surface: GfxSurface,
    swapchain: Option<GfxSwapchain>,
    swapchain_images: Vec<GfxImageHandle>,
    swapchain_image_views: Vec<GfxImageViewHandle>,
    present_complete_semaphores: Vec<GfxSemaphore>,
    render_complete_semaphores: Vec<GfxSemaphore>,
    current_image_acquired: bool,
    window_physical_extent: vk::Extent2D,
    need_resize: bool,
    force_resize: bool,
}

impl SwapchainPresenter {
    pub fn new(
        gfx: &Gfx,
        images: &mut GfxImageRegistry,
        raw_display_handle: RawDisplayHandle,
        raw_window_handle: RawWindowHandle,
        window_physical_extent: vk::Extent2D,
    ) -> Self {
        let surface = GfxSurface::new(gfx, raw_display_handle, raw_window_handle);
        let mut presenter = Self {
            surface,
            swapchain: None,
            swapchain_images: Vec::new(),
            swapchain_image_views: Vec::new(),
            present_complete_semaphores: Vec::new(),
            render_complete_semaphores: Vec::new(),
            current_image_acquired: false,
            window_physical_extent,
            need_resize: false,
            force_resize: false,
        };
        presenter.swapchain = Some(GfxSwapchain::new(
            gfx,
            &presenter.surface,
            DefaultRenderRuntimeSettings::DEFAULT_PRESENT_MODE,
            DefaultRenderRuntimeSettings::DEFAULT_SURFACE_FORMAT,
            window_physical_extent,
            None,
        ));
        let swapchain = presenter.swapchain.as_ref().unwrap();
        (presenter.swapchain_images, presenter.swapchain_image_views) =
            Self::create_swapchain_images_and_views(gfx, swapchain, images);
        for frame_label in FrameLabel::ALL {
            presenter
                .present_complete_semaphores
                .push(GfxSemaphore::new(gfx, &format!("window-present-complete-{frame_label}")));
        }
        presenter.ensure_render_complete_capacity(gfx);

        presenter
    }

    fn ensure_render_complete_capacity(&mut self, gfx: &Gfx) {
        let image_count = self.swapchain.as_ref().unwrap().image_infos().image_cnt;
        for index in self.render_complete_semaphores.len()..image_count {
            self.render_complete_semaphores.push(GfxSemaphore::new(gfx, &format!("window-render-complete-{index}")));
        }
    }

    fn create_swapchain_images_and_views(
        gfx: &Gfx,
        swapchain: &GfxSwapchain,
        images: &mut GfxImageRegistry,
    ) -> (Vec<GfxImageHandle>, Vec<GfxImageViewHandle>) {
        let mut image_handles = Vec::new();
        let mut image_view_handles = Vec::new();
        let info = swapchain.image_infos();

        for (image_idx, vk_image) in swapchain.present_images().iter().enumerate() {
            let image = GfxImage::from_external(
                gfx,
                *vk_image,
                info.image_extent.into(),
                info.image_format,
                info.image_usage,
                info.image_flags,
                format!("swapchain-image-{image_idx}"),
            );
            let image_handle = images.register_image(image);
            image_handles.push(image_handle);

            let view_handle = images.get_or_create_image_view(
                gfx,
                image_handle,
                GfxImageViewDesc::new_2d(info.image_format, vk::ImageAspectFlags::COLOR),
                format!("swapchain-{image_idx}"),
            );
            image_view_handles.push(view_handle);
        }

        (image_handles, image_view_handles)
    }

    #[inline]
    pub fn view(&self) -> PresentView<'_> {
        PresentView { presenter: self }
    }

    #[inline]
    pub fn extent(&self) -> vk::Extent2D {
        self.swapchain.as_ref().unwrap().extent()
    }

    fn current_image_and_view(&self) -> (GfxImageHandle, GfxImageViewHandle) {
        assert!(self.current_image_acquired, "Present target requested before a successful swapchain acquire");
        let image_idx = self.swapchain.as_ref().unwrap().current_image_index();
        (self.swapchain_images[image_idx], self.swapchain_image_views[image_idx])
    }

    #[inline]
    pub fn swapchain_image_info(&self) -> GfxSwapchainImageInfo {
        self.swapchain.as_ref().unwrap().image_infos()
    }

    #[inline]
    fn current_render_compute_semaphore(&self) -> &GfxSemaphore {
        assert!(self.current_image_acquired, "Render-complete semaphore requested before acquire");
        let image_idx = self.swapchain.as_ref().unwrap().current_image_index();
        &self.render_complete_semaphores[image_idx]
    }

    #[inline]
    fn current_present_complete_semaphore(&self, frame_label: FrameLabel) -> &GfxSemaphore {
        &self.present_complete_semaphores[*frame_label]
    }

    #[inline]
    pub fn current_image_acquired(&self) -> bool {
        self.current_image_acquired
    }

    #[inline]
    pub fn has_pending_resize(&self) -> bool {
        self.need_resize
    }

    #[inline]
    pub fn update_window_size(&mut self, window_physical_extent: [u32; 2]) {
        self.window_physical_extent.width = window_physical_extent[0];
        self.window_physical_extent.height = window_physical_extent[1];
        self.need_resize = true;
    }

    pub fn need_resize(&mut self, gfx: &Gfx) -> bool {
        if !self.need_resize {
            return false;
        }
        if self.force_resize {
            return true;
        }
        let surface_capabilities = self.surface.get_capabilities(gfx);
        let expect_swapchain_extent =
            GfxSwapchain::calculate_swapchain_extent(&surface_capabilities, self.window_physical_extent);
        if expect_swapchain_extent == self.swapchain.as_ref().unwrap().extent() {
            self.need_resize = false;
        }
        self.need_resize
    }

    pub fn rebuild_after_resized(&mut self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        assert!(!self.current_image_acquired, "present the acquired image before rebuilding the swapchain");
        gfx.wait_idle();

        self.swapchain_image_views.clear();
        self.need_resize = true;
        self.force_resize = true;
        while let Some(image_handle) = self.swapchain_images.pop() {
            images.release_image_immediate(gfx, image_handle, DestroyReason::Resize);
        }
        let old_swapchain = self.swapchain.take();
        self.swapchain = Some(GfxSwapchain::new(
            gfx,
            &self.surface,
            DefaultRenderRuntimeSettings::DEFAULT_PRESENT_MODE,
            DefaultRenderRuntimeSettings::DEFAULT_SURFACE_FORMAT,
            self.window_physical_extent,
            old_swapchain,
        ));
        (self.swapchain_images, self.swapchain_image_views) =
            Self::create_swapchain_images_and_views(gfx, self.swapchain.as_ref().unwrap(), images);
        self.ensure_render_complete_capacity(gfx);
        self.current_image_acquired = false;
        self.need_resize = false;
        self.force_resize = false;
    }

    pub fn acquire_image(&mut self, gfx: &Gfx, frame_label: FrameLabel) -> bool {
        let swapchain = self.swapchain.as_mut().unwrap();
        let timeout_ns = 10 * 1000 * 1000 * 1000;
        let acquire_result = swapchain.acquire_next_image(
            gfx,
            Some(&self.present_complete_semaphores[*frame_label]),
            None,
            timeout_ns,
        );
        self.current_image_acquired = matches!(acquire_result, GfxSwapchainAcquireResult::Acquired { .. });
        if acquire_result.need_resize() {
            self.need_resize = true;
            self.force_resize = true;
        }
        if !self.current_image_acquired {
            log::warn!("skip current render frame because swapchain acquire did not return an image");
        }
        self.current_image_acquired
    }

    pub fn present_image(&mut self, gfx: &Gfx) {
        if !self.current_image_acquired {
            log::warn!("skip swapchain present because current frame has no acquired image");
            return;
        }
        let swapchain = self.swapchain.as_mut().unwrap();
        let wait = &self.render_complete_semaphores[swapchain.current_image_index()];
        if swapchain.present_image(gfx, gfx.gfx_queue(), std::slice::from_ref(wait)) {
            self.need_resize = true;
            self.force_resize = true;
        }
        self.current_image_acquired = false;
    }

    pub fn destroy(self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        for semaphore in self.present_complete_semaphores {
            semaphore.destroy(gfx);
        }
        for semaphore in self.render_complete_semaphores {
            semaphore.destroy(gfx);
        }
        for image_handle in self.swapchain_images {
            images.release_image_immediate(gfx, image_handle, DestroyReason::Shutdown);
        }
        if let Some(swapchain) = self.swapchain {
            swapchain.destroy(gfx);
        }
        self.surface.destroy();
    }
}
