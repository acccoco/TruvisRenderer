use truvis_shader_binding::gpu;

use crate::bindings::bindless_manager::BindlessSrvHandle;

/// scene root buffer 写入的 sky 绑定。
#[derive(Clone, Copy)]
pub(crate) struct EnvironmentSkyBinding {
    pub(crate) srv_handle: BindlessSrvHandle,
    pub(crate) sampler: gpu::engine::bindless::ESamplerType,
    pub(crate) distribution_device_address: u64,
    pub(crate) distribution_width: u32,
    pub(crate) distribution_height: u32,
    pub(crate) distribution_enabled: u32,
    pub(crate) distribution_version: u32,
}
