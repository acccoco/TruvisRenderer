use ash::vk;
use ash::vk::Handle;

use crate::core::debug_messenger::DebugType;
use crate::descriptors::{DescriptorBindingLayout, descriptor_pool::GfxDescriptorPool};
use crate::gfx::Gfx;

/// 描述符集布局
///
/// 使用泛型参数 T 来关联具体的绑定布局类型，
/// derive 可以检查声明语法和重复 binding，但不能自动证明与 shader ABI 或设备限制一致。
pub struct GfxDescriptorSetLayout<T: DescriptorBindingLayout> {
    /// Vulkan 描述符集布局句柄
    layout: vk::DescriptorSetLayout,
    /// 用于在编译时关联泛型参数 T
    phantom_data: std::marker::PhantomData<T>,
}
impl<T: DescriptorBindingLayout> GfxDescriptorSetLayout<T> {
    pub fn new(gfx: &Gfx, flags: vk::DescriptorSetLayoutCreateFlags, debug_name: impl AsRef<str>) -> Self {
        let debug_name = debug_name.as_ref();
        let (bindings, binding_flags) = T::get_vk_bindings();
        let mut bind_flags_ci = vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&binding_flags);

        let create_info =
            vk::DescriptorSetLayoutCreateInfo::default().flags(flags).bindings(&bindings).push_next(&mut bind_flags_ci);

        let gfx_device = gfx.gfx_device();
        let layout = unsafe { gfx_device.create_descriptor_set_layout(&create_info, None).unwrap() };
        let layout = Self {
            layout,
            phantom_data: std::marker::PhantomData,
        };
        gfx_device.set_debug_name(&layout, debug_name);
        layout
    }

    #[inline]
    pub fn handle(&self) -> vk::DescriptorSetLayout {
        self.layout
    }

    #[inline]
    pub fn destroy(mut self, gfx: &Gfx) {
        if self.layout.is_null() {
            return;
        }
        unsafe {
            gfx.gfx_device().destroy_descriptor_set_layout(self.layout, None);
        }
        self.layout = vk::DescriptorSetLayout::null();
    }
}
impl<T: DescriptorBindingLayout> Drop for GfxDescriptorSetLayout<T> {
    fn drop(&mut self) {
        debug_assert!(self.layout.is_null(), "GfxDescriptorSetLayout dropped without explicit destroy");
    }
}
impl<T: DescriptorBindingLayout> DebugType for GfxDescriptorSetLayout<T> {
    fn debug_type_name() -> &'static str {
        "GfxDescriptorSetLayout"
    }

    fn vk_handle(&self) -> impl vk::Handle {
        self.layout
    }
}

/// 描述符集
///
/// 跟随 descriptor pool 一起销毁。
pub struct GfxDescriptorSet<T: DescriptorBindingLayout> {
    /// Vulkan 描述符集句柄
    handle: vk::DescriptorSet,
    /// 用于在编译时关联泛型参数 T
    phantom_data: std::marker::PhantomData<T>,
}
impl<T: DescriptorBindingLayout> GfxDescriptorSet<T> {
    pub fn new(
        gfx: &Gfx,
        descriptor_pool: &GfxDescriptorPool,
        layout: &GfxDescriptorSetLayout<T>,
        debug_name: impl AsRef<str>,
    ) -> Self {
        let debug_name = debug_name.as_ref();
        let alloc_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(descriptor_pool.handle())
            .set_layouts(std::slice::from_ref(&layout.layout));
        let gfx_device = gfx.gfx_device();
        let descriptor_set = unsafe { gfx_device.allocate_descriptor_sets(&alloc_info).unwrap()[0] };
        let set = Self {
            handle: descriptor_set,
            phantom_data: std::marker::PhantomData,
        };
        gfx_device.set_debug_name(&set, debug_name);
        set
    }

    #[inline]
    pub fn handle(&self) -> vk::DescriptorSet {
        self.handle
    }
}
impl<T: DescriptorBindingLayout> DebugType for GfxDescriptorSet<T> {
    fn debug_type_name() -> &'static str {
        "GfxDescriptorSet"
    }

    fn vk_handle(&self) -> impl vk::Handle {
        self.handle
    }
}
