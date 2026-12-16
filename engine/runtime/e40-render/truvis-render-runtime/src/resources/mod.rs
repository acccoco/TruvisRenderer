//! manager-owned GPU 资源与命令生命周期 owner。

pub mod cmd_allocator;
pub mod gfx_resource_registry;
pub(crate) mod transfer_upload_queue;
