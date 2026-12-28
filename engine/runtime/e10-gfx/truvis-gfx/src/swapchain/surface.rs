use ash::vk;
use ash::vk::Handle;

use crate::core::debug_messenger::DebugType;
use crate::gfx::Gfx;

pub struct GfxSurface {
    pub(crate) handle: vk::SurfaceKHR,
    pub(crate) pf: ash::khr::surface::Instance,
}

impl GfxSurface {
    pub fn new(
        gfx: &Gfx,
        raw_display_handle: raw_window_handle::RawDisplayHandle,
        raw_window_handle: raw_window_handle::RawWindowHandle,
    ) -> Self {
        let gfx_core = gfx.vk_core();
        let surface_pf = ash::khr::surface::Instance::new(&gfx_core.vk_entry, &gfx_core.instance.ash_instance);

        let surface = unsafe {
            ash_window::create_surface(
                &gfx_core.vk_entry,
                &gfx_core.instance.ash_instance,
                raw_display_handle,
                raw_window_handle,
                None,
            )
            .unwrap()
        };

        let surface = GfxSurface {
            handle: surface,
            pf: surface_pf,
        };
        gfx_core.gfx_device.set_debug_name(&surface, "main");

        surface
    }
}

// 访问器
impl GfxSurface {
    /// 当前 swapchain 固定在 graphics family 使用，必须在窗口 surface 创建后验证 present 支持。
    pub(crate) fn supports_graphics_queue(&self, gfx: &Gfx) -> bool {
        unsafe {
            self.pf
                .get_physical_device_surface_support(
                    gfx.physical_device().vk_handle,
                    gfx.physical_device().gfx_queue_family.queue_family_index,
                    self.handle,
                )
                .unwrap()
        }
    }

    /// 实时获取 surface 的能力信息
    pub fn get_capabilities(&self, gfx: &Gfx) -> vk::SurfaceCapabilitiesKHR {
        unsafe {
            self.pf.get_physical_device_surface_capabilities(gfx.physical_device().vk_handle, self.handle).unwrap()
        }
    }

    /// 查询当前 surface 支持的颜色格式。
    pub fn supported_formats(&self, gfx: &Gfx) -> Vec<vk::SurfaceFormatKHR> {
        unsafe { self.pf.get_physical_device_surface_formats(gfx.physical_device().vk_handle, self.handle).unwrap() }
    }

    /// 查询当前 surface 支持的 present mode。
    pub fn supported_present_modes(&self, gfx: &Gfx) -> Vec<vk::PresentModeKHR> {
        unsafe {
            self.pf.get_physical_device_surface_present_modes(gfx.physical_device().vk_handle, self.handle).unwrap()
        }
    }

    pub fn destroy(mut self) {
        if self.handle.is_null() {
            return;
        }
        unsafe {
            self.pf.destroy_surface(self.handle, None);
        }
        self.handle = vk::SurfaceKHR::null();
    }
}

impl Drop for GfxSurface {
    fn drop(&mut self) {
        debug_assert!(self.handle.is_null(), "GfxSurface dropped without explicit destroy");
    }
}

impl DebugType for GfxSurface {
    fn debug_type_name() -> &'static str {
        "GfxSurface"
    }
    fn vk_handle(&self) -> impl vk::Handle {
        self.handle
    }
}
