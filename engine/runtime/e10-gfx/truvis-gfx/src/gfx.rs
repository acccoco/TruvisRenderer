use std::ffi::CStr;

use ash::vk;
use truvis_streamline_binding::StreamlineRuntime;

use crate::gfx_core::{GfxCore, VulkanEntrySource};
use crate::{
    commands::{
        command_buffer::GfxCommandBuffer,
        command_pool::GfxCommandPool,
        command_queue::{GfxCommandQueue, GfxQueueFamily},
        submit_info::GfxSubmitInfo,
    },
    core::{
        device::GfxDevice, instance::GfxInstance, physical_device::GfxPhysicalDevice, vmem_allocator::VMemAllocator,
    },
};

/// Vulkan 图形上下文 root owner。
///
/// 管理所有 Vulkan 核心资源，包括实例、设备、队列、内存分配器以及可选的 Streamline runtime。
/// 子资源创建、使用和销毁统一显式传入 `&Gfx`。
pub struct Gfx {
    pub(crate) gfx_core: GfxCore,
    pub(crate) vm_allocator: VMemAllocator,

    /// 临时的 graphics command pool，主要用于同步 one-time command 执行。
    pub(crate) temp_graphics_command_pool: GfxCommandPool,

    /// Streamline 是进程级 runtime。Gfx 负责让它先于 Vulkan root 初始化，并在 Vulkan root 销毁前关闭。
    streamline_runtime: Option<StreamlineRuntime>,
}

// 创建与销毁
impl Gfx {
    const ENGINE_NAME: &'static str = "DruvisIII";

    /// 创建 Vulkan root owner。
    ///
    /// 当 `enable_streamline` 为 `true` 时，先初始化进程级 Streamline runtime 并通过
    /// `sl.interposer.dll` 创建 Vulkan entry，使后续 Vulkan 调用链都在 interposer 可见范围内；
    /// 当为 `false` 时，直接加载系统 Vulkan loader。
    pub fn new(app_name: String, instance_extra_exts: Vec<&'static CStr>, enable_streamline: bool) -> Self {
        if enable_streamline {
            let streamline_runtime = StreamlineRuntime::init_default().unwrap_or_else(|err| {
                log::error!("Gfx failed to initialize Streamline before Vulkan startup: {}", err);
                panic!("Gfx failed to initialize Streamline before Vulkan startup: {err}");
            });
            let vulkan_loader_path = streamline_runtime.vulkan_loader_path();
            log::info!(
                "Gfx Streamline enabled: plugin_dir={}, vulkan_loader={}, log_dir={}",
                streamline_runtime.plugin_dir().display(),
                vulkan_loader_path.display(),
                streamline_runtime.log_dir().display()
            );

            Self::new_internal(
                app_name,
                instance_extra_exts,
                VulkanEntrySource::DllPath(vulkan_loader_path),
                Some(streamline_runtime),
            )
        } else {
            Self::new_internal(app_name, instance_extra_exts, VulkanEntrySource::System, None)
        }
    }

    fn new_internal(
        app_name: String,
        instance_extra_exts: Vec<&'static CStr>,
        entry_source: VulkanEntrySource,
        streamline_runtime: Option<StreamlineRuntime>,
    ) -> Self {
        let _span = tracy_client::span!("Gfx::new");
        match &entry_source {
            VulkanEntrySource::System => {
                log::info!("Gfx loading Vulkan entry from system loader.");
            }
            VulkanEntrySource::DllPath(path) => {
                log::info!("Gfx loading Vulkan entry from DLL: {}", path.display());
            }
        }

        let gfx_core =
            GfxCore::new_with_entry_source(app_name, Self::ENGINE_NAME.to_string(), instance_extra_exts, entry_source);

        let gfx_command_pool = GfxCommandPool::new_internal(
            gfx_core.gfx_device.clone(),
            gfx_core.physical_device.gfx_queue_family.clone(),
            vk::CommandPoolCreateFlags::empty(),
            "render_context-graphics",
        );

        let allocator = VMemAllocator::new(
            &gfx_core.instance.ash_instance,
            gfx_core.physical_device.vk_handle,
            &gfx_core.gfx_device,
        );

        Self {
            gfx_core,
            vm_allocator: allocator,
            temp_graphics_command_pool: gfx_command_pool,
            streamline_runtime,
        }
    }

    /// 销毁 Gfx root owner。调用者必须先显式释放所有子 GPU 资源。
    pub fn destroy(self) {
        let Self {
            gfx_core,
            vm_allocator,
            temp_graphics_command_pool,
            streamline_runtime,
        } = self;

        // Gfx 自己的 command pool / allocator 仍是 Vulkan device child，先释放它们；
        // Streamline SDK 要求 slShutdown 发生在 VkDevice / VkInstance 等 root 销毁前。
        temp_graphics_command_pool.destroy_internal(&gfx_core.gfx_device);
        vm_allocator.destroy();
        if streamline_runtime.is_some() {
            log::info!("Gfx shutting down Streamline before Vulkan root destruction.");
        }
        drop(streamline_runtime);
        gfx_core.destroy();
    }
}

// 访问器
impl Gfx {
    #[inline]
    pub fn vk_core(&self) -> &GfxCore {
        &self.gfx_core
    }

    #[inline]
    pub fn instance(&self) -> &GfxInstance {
        &self.gfx_core.instance
    }

    #[inline]
    pub fn gfx_device(&self) -> &GfxDevice {
        &self.gfx_core.gfx_device
    }

    #[inline]
    pub(crate) fn gfx_device_rc(&self) -> std::rc::Rc<GfxDevice> {
        self.gfx_core.gfx_device.clone()
    }

    #[inline]
    pub fn allocator(&self) -> &VMemAllocator {
        &self.vm_allocator
    }

    #[inline]
    pub fn physical_device(&self) -> &GfxPhysicalDevice {
        &self.gfx_core.physical_device
    }

    #[inline]
    pub fn acceleration_structure_props(&self) -> &vk::PhysicalDeviceAccelerationStructurePropertiesKHR<'static> {
        &self.gfx_core.physical_device._acc_struct_props
    }

    #[inline]
    pub fn gfx_queue_family(&self) -> GfxQueueFamily {
        self.gfx_core.physical_device.gfx_queue_family.clone()
    }

    #[inline]
    pub fn transfer_queue_family(&self) -> GfxQueueFamily {
        self.gfx_core.physical_device.transfer_queue_family.as_ref().unwrap().clone()
    }

    #[inline]
    pub fn gfx_queue(&self) -> &GfxCommandQueue {
        &self.gfx_core.gfx_queue
    }

    #[inline]
    pub fn transfer_queue(&self) -> &GfxCommandQueue {
        &self.gfx_core.transfer_queue
    }

    #[inline]
    pub fn sl_available(&self) -> bool {
        self.streamline_runtime.is_some()
    }

    /// 当 uniform buffer 的 descriptor 在更新时，其 offset 必须是这个值的整数倍。
    ///
    /// 注：这个值一定是 2 的幂。
    #[inline]
    pub fn min_ubo_offset_align(&self) -> vk::DeviceSize {
        self.gfx_core.physical_device.basic_props.limits.min_uniform_buffer_offset_alignment
    }

    #[inline]
    pub fn rt_pipeline_props(&self) -> &vk::PhysicalDeviceRayTracingPipelinePropertiesKHR<'static> {
        &self.gfx_core.physical_device.rt_pipeline_props
    }

    /// `[width, 1, 1]` 光追派发的宽度上限，同时约束 X 维度和总 invocation 数。
    /// 使用 u64 计算两个 u32 限制的乘积，最后由 u32 invocation 上限约束转换。
    #[inline]
    pub fn max_ray_dispatch_width(&self) -> u32 {
        let limits = self.physical_device().basic_props.limits;
        let width_limit = u64::from(limits.max_compute_work_group_count[0])
            * u64::from(limits.max_compute_work_group_size[0]);
        u64::from(self.rt_pipeline_props().max_ray_dispatch_invocation_count).min(width_limit) as u32
    }
}

// 工具函数
impl Gfx {
    /// 根据给定的格式，返回支持的格式。
    pub fn find_supported_format(
        &self,
        candidates: &[vk::Format],
        tiling: vk::ImageTiling,
        features: vk::FormatFeatureFlags,
    ) -> Vec<vk::Format> {
        candidates
            .iter()
            .filter(|f| {
                let props = unsafe {
                    self.instance()
                        .ash_instance
                        .get_physical_device_format_properties(self.physical_device().vk_handle, **f)
                };
                match tiling {
                    vk::ImageTiling::LINEAR => props.linear_tiling_features.contains(features),
                    vk::ImageTiling::OPTIMAL => props.optimal_tiling_features.contains(features),
                    _ => panic!("not supported tiling."),
                }
            })
            .copied()
            .collect()
    }

    /// 立即执行某个 command，并同步等待执行结果。
    ///
    /// 闭包只录制：不能自行提交、释放 command，或让其 alias 逃逸。
    pub fn one_time_exec<F, R>(&self, func: F, name: impl AsRef<str>) -> R
    where
        F: FnOnce(&GfxCommandBuffer) -> R,
    {
        let name = name.as_ref();
        let command = GfxCommandBuffer::new_with_device(
            self.gfx_device_rc(),
            &self.temp_graphics_command_pool,
            &format!("one-time-{name}"),
        );

        command.begin(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT, name);
        let result = func(&command);
        command.end();

        self.gfx_queue().submit(vec![GfxSubmitInfo::new(std::slice::from_ref(&command))], None);
        self.gfx_queue().wait_idle();
        unsafe {
            self.gfx_device().free_command_buffers(self.temp_graphics_command_pool.handle(), &[command.vk_handle()]);
        }

        result
    }

    pub fn wait_idle(&self) {
        self.gfx_device().wait_idle();
    }
}
