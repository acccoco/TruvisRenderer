use ash::vk;
use ash::vk::Handle;

use crate::core::debug_messenger::DebugType;
use crate::gfx::Gfx;

/// 描述符池
///
/// 一个 pool 可分配不同布局的 set；类型容量、set 数量和 GPU 使用期由 pool owner 保证。
pub struct GfxDescriptorPool {
    handle: vk::DescriptorPool,
    name: String,
}
impl GfxDescriptorPool {
    #[inline]
    pub fn new(
        gfx: &Gfx,
        flags: vk::DescriptorPoolCreateFlags,
        max_sets: u32,
        pool_sizes: &[vk::DescriptorPoolSize],
        name: impl AsRef<str>,
    ) -> Self {
        let name = name.as_ref().to_owned();
        let ci = vk::DescriptorPoolCreateInfo::default().flags(flags).max_sets(max_sets).pool_sizes(pool_sizes);
        let gfx_device = gfx.gfx_device();
        let handle = unsafe { gfx_device.create_descriptor_pool(&ci, None).unwrap() };
        let pool = Self { handle, name };
        gfx_device.set_debug_name(&pool, &pool.name);
        pool
    }

    #[inline]
    pub fn handle(&self) -> vk::DescriptorPool {
        self.handle
    }

    #[inline]
    pub fn destroy(mut self, gfx: &Gfx) {
        if self.handle.is_null() {
            return;
        }
        unsafe { gfx.gfx_device().destroy_descriptor_pool(self.handle, None) };
        self.handle = vk::DescriptorPool::null();
    }
}
impl Drop for GfxDescriptorPool {
    /// 仅诊断遗漏的显式释放，不在 Drop 调用 Vulkan。
    fn drop(&mut self) {
        debug_assert!(self.handle.is_null(), "GfxDescriptorPool '{}' dropped without explicit destroy", self.name);
    }
}
impl DebugType for GfxDescriptorPool {
    fn debug_type_name() -> &'static str {
        "GfxDescriptorPool"
    }

    fn vk_handle(&self) -> impl vk::Handle {
        self.handle
    }
}
