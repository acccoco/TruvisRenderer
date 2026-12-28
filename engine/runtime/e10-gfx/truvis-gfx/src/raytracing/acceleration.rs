//! Ray Tracing 所需的加速结构

use ash::{vk, vk::Handle};
use itertools::Itertools;

use crate::resources::special_buffers::acceleration_buffer::{
    GfxAccelerationInstanceBuffer, GfxAccelerationScratchBuffer, GfxAccelerationStructureBuffer,
};
use crate::{
    core::debug_messenger::DebugType, gfx::Gfx, query::query_pool::GfxQueryPool, resources::lifecycle::DestroyReason,
};

pub struct GfxAcceleration {
    /// 加速结构的核心对象
    ///
    /// 用于传递给 Gpu 的 device address，也是从该对象上获取到的
    acceleration_handle: vk::AccelerationStructureKHR,

    /// 这里的 buffer 仅仅是用于内存分配，实际的 Acceleration 相关的操作都是通过 acceleration_handle 来进行的
    buffer: Option<GfxAccelerationStructureBuffer>,
}
// 构造与销毁
impl GfxAcceleration {
    /// 创建用于外部 command buffer 录制 build 的 BLAS 和 scratch buffer。
    ///
    /// 该函数只分配 acceleration storage 和 scratch，不提交任何 GPU 工作。
    /// 调用方必须使用返回的 scratch buffer 录制 `cmd_build_acceleration_structures`，
    /// 并在 GPU build 完成后再释放 scratch buffer。
    pub fn new_blas_for_build(
        gfx: &Gfx,
        blas_inputs: &[GfxBlasInputInfo],
        build_flags: vk::BuildAccelerationStructureFlagsKHR,
        debug_name: impl AsRef<str>,
    ) -> (Self, GfxAccelerationScratchBuffer) {
        let debug_name = debug_name.as_ref();
        Self::validate_blas_counts(gfx, blas_inputs);
        let geometries = blas_inputs.iter().map(|blas_input| blas_input.geometry).collect_vec();
        let max_primitives = blas_inputs.iter().map(|blas_input| blas_input.range.primitive_count).collect_vec();

        let build_geometry_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
            .flags(build_flags | vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .geometries(&geometries)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD);

        let size_info = unsafe {
            let mut size_info = vk::AccelerationStructureBuildSizesInfoKHR::default();
            gfx.gfx_device().acceleration_structure.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build_geometry_info,
                &max_primitives,
                &mut size_info,
            );
            size_info
        };

        let acceleration = Self::new(
            gfx,
            size_info.acceleration_structure_size,
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            format!("{debug_name}-blas"),
        );
        let scratch_buffer = GfxAccelerationScratchBuffer::new(
            gfx,
            size_info.build_scratch_size,
            format!("{debug_name}-blas-scratch-buffer"),
        );

        (acceleration, scratch_buffer)
    }

    /// 同步构建 blas
    ///
    /// 需要指定每个 geometry 的信息，以及每个 geometry 拥有的 max primitives
    /// 数量 会自动添加 compact 和 trace 的 flag
    ///
    /// # 构建过程
    ///
    /// 1. 查询构建 blas 所需的尺寸
    /// 2. 构建 blas
    /// 3. 查询 blas 的 compact size
    /// 4. 将 BLAS 拷贝为 compact BLAS
    ///
    /// # 参数
    /// - primitives 每个 geometry 的 max primitives 数量
    pub fn build_blas_sync(
        gfx: &Gfx,
        blas_inputs: &[GfxBlasInputInfo],
        build_flags: vk::BuildAccelerationStructureFlagsKHR,
        debug_name: impl AsRef<str>,
    ) -> Self {
        let _span = tracy_client::span!("GfxAcceleration::build_blas_sync");

        let debug_name = debug_name.as_ref();

        let geometries = blas_inputs.iter().map(|blas_input| blas_input.geometry).collect_vec();
        let range_infos = blas_inputs.iter().map(|blas_input| blas_input.range).collect_vec();

        let mut build_geometry_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL)
            .flags(
                build_flags
                    | vk::BuildAccelerationStructureFlagsKHR::ALLOW_COMPACTION
                    | vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE,
            )
            .geometries(&geometries)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD);

        let (uncompact_acceleration, scratch_buffer) = Self::new_blas_for_build(
            gfx,
            blas_inputs,
            build_geometry_info.flags,
            format!("{debug_name}-uncompact"),
        );

        build_geometry_info.dst_acceleration_structure = uncompact_acceleration.acceleration_handle;
        build_geometry_info.scratch_data = vk::DeviceOrHostAddressKHR {
            device_address: scratch_buffer.device_address(),
        };

        let mut query_pool = GfxQueryPool::new(gfx, vk::QueryType::ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR, 1, "");
        query_pool.reset(gfx, 0, 1);

        gfx.one_time_exec(
            |cmd| {
                cmd.build_acceleration_structure(&build_geometry_info, &range_infos);
                cmd.memory_barrier(std::slice::from_ref(&vk::MemoryBarrier2 {
                    src_stage_mask: vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR,
                    dst_stage_mask: vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR,
                    src_access_mask: vk::AccessFlags2::ACCELERATION_STRUCTURE_WRITE_KHR,
                    dst_access_mask: vk::AccessFlags2::ACCELERATION_STRUCTURE_READ_KHR,
                    ..Default::default()
                }));
                cmd.write_acceleration_structure_properties(
                    &mut query_pool,
                    0,
                    std::slice::from_ref(&build_geometry_info.dst_acceleration_structure),
                );
            },
            "build-blas",
        );

        let compact_size = query_pool.get_query_result(gfx, 0, 1);
        let compact_acceleration = Self::new(
            gfx,
            compact_size[0],
            vk::AccelerationStructureTypeKHR::BOTTOM_LEVEL,
            format!("{debug_name}-compact-blas"),
        );

        gfx.one_time_exec(
            |cmd| {
                cmd.cmd_copy_acceleration_structure(
                    &vk::CopyAccelerationStructureInfoKHR::default()
                        .src(uncompact_acceleration.acceleration_handle)
                        .dst(compact_acceleration.acceleration_handle)
                        .mode(vk::CopyAccelerationStructureModeKHR::COMPACT),
                );
            },
            "compact-blas",
        );

        uncompact_acceleration.destroy(gfx, DestroyReason::ScopeDrop);
        query_pool.destroy(gfx);
        scratch_buffer.destroy(gfx, DestroyReason::ScopeDrop);

        compact_acceleration
    }

    /// 同步构建 tlas
    /// # 构建过程
    /// 1. 查询构建 tlas 所需的尺寸
    /// 2. 构建 tlas
    pub fn build_tlas_sync(
        gfx: &Gfx,
        instances: &[vk::AccelerationStructureInstanceKHR],
        build_flags: vk::BuildAccelerationStructureFlagsKHR,
        debug_name: impl AsRef<str>,
    ) -> Self {
        let _span = tracy_client::span!("GfxAcceleration::build_tlas_sync");

        let debug_name = debug_name.as_ref();

        assert!(!instances.is_empty(), "TLAS requires at least one instance");
        let instance_count = u32::try_from(instances.len()).expect("TLAS instance count exceeds u32");
        assert!(
            u64::from(instance_count) <= gfx.acceleration_structure_props().max_instance_count,
            "TLAS instance count exceeds device limit"
        );

        let mut acceleration_instance_buffer = GfxAccelerationInstanceBuffer::new(
            gfx,
            size_of_val(instances) as vk::DeviceSize,
            format!("{}-acceleration-instance-buffer", debug_name),
        );
        // ash 的 native union 不实现 NoUninit；只复制 Vulkan record，不构造宿主字节引用。
        acceleration_instance_buffer.transfer_data_sync2(
            gfx,
            size_of_val(instances) as vk::DeviceSize,
            |stage| unsafe {
                std::ptr::copy_nonoverlapping(
                    instances.as_ptr().cast::<u8>(),
                    stage.mapped_ptr(),
                    size_of_val(instances),
                );
            },
        );

        let geometry = vk::AccelerationStructureGeometryKHR::default()
            .geometry_type(vk::GeometryTypeKHR::INSTANCES)
            .geometry(vk::AccelerationStructureGeometryDataKHR {
                instances: vk::AccelerationStructureGeometryInstancesDataKHR::default()
                    .array_of_pointers(false)
                    .data(vk::DeviceOrHostAddressConstKHR {
                        device_address: acceleration_instance_buffer.device_address(),
                    }),
            });
        let range_info = vk::AccelerationStructureBuildRangeInfoKHR::default().primitive_count(instance_count);

        let mut build_geometry_info = vk::AccelerationStructureBuildGeometryInfoKHR::default()
            .ty(vk::AccelerationStructureTypeKHR::TOP_LEVEL)
            .mode(vk::BuildAccelerationStructureModeKHR::BUILD)
            .flags(build_flags | vk::BuildAccelerationStructureFlagsKHR::PREFER_FAST_TRACE)
            .geometries(std::slice::from_ref(&geometry));

        let size_info = unsafe {
            let mut size_info = vk::AccelerationStructureBuildSizesInfoKHR::default();
            gfx.gfx_device().acceleration_structure.get_acceleration_structure_build_sizes(
                vk::AccelerationStructureBuildTypeKHR::DEVICE,
                &build_geometry_info,
                &[instance_count],
                &mut size_info,
            );
            size_info
        };

        let acceleration = Self::new(
            gfx,
            size_info.acceleration_structure_size,
            vk::AccelerationStructureTypeKHR::TOP_LEVEL,
            format!("{debug_name}-tlas"),
        );

        let scratch_buffer = GfxAccelerationScratchBuffer::new(
            gfx,
            size_info.build_scratch_size,
            format!("{debug_name}-tlas-scratch-buffer"),
        );

        build_geometry_info.dst_acceleration_structure = acceleration.acceleration_handle;
        build_geometry_info.scratch_data.device_address = scratch_buffer.device_address();

        gfx.one_time_exec(
            |cmd| {
                // 上传与 build 使用同一队列；host wait 只证明完成，还需让 transfer 写入对 build 输入可见。
                cmd.memory_barrier(std::slice::from_ref(&vk::MemoryBarrier2 {
                    src_stage_mask: vk::PipelineStageFlags2::TRANSFER,
                    src_access_mask: vk::AccessFlags2::TRANSFER_WRITE,
                    dst_stage_mask: vk::PipelineStageFlags2::ACCELERATION_STRUCTURE_BUILD_KHR,
                    dst_access_mask: vk::AccessFlags2::SHADER_READ,
                    ..Default::default()
                }));
                cmd.build_acceleration_structure(&build_geometry_info, std::slice::from_ref(&range_info));
            },
            "build-tlas",
        );
        scratch_buffer.destroy(gfx, DestroyReason::ScopeDrop);
        acceleration_instance_buffer.destroy(gfx, DestroyReason::ScopeDrop);

        acceleration
    }

    /// 设备限制针对 BLAS 内所有 geometry 的总 primitive 数，而非单个 geometry。
    fn validate_blas_counts(gfx: &Gfx, inputs: &[GfxBlasInputInfo]) {
        let geometry_count = u32::try_from(inputs.len()).expect("BLAS geometry count exceeds u32");
        let limits = gfx.acceleration_structure_props();
        assert!(u64::from(geometry_count) <= limits.max_geometry_count, "BLAS geometry count exceeds device limit");
        let primitives: u64 = inputs.iter().map(|input| u64::from(input.range.primitive_count)).sum();
        assert!(primitives <= limits.max_primitive_count, "BLAS primitive count exceeds device limit");
    }

    /// 创建 AccelerationStructure 以及 buffer
    fn new(
        gfx: &Gfx,
        size: vk::DeviceSize,
        ty: vk::AccelerationStructureTypeKHR,
        debug_name: impl AsRef<str>,
    ) -> Self {
        let debug_name = debug_name.as_ref();
        let buffer = GfxAccelerationStructureBuffer::new(gfx, size, debug_name);

        let create_info = vk::AccelerationStructureCreateInfoKHR::default()
            .ty(ty)
            .size(size)
            .buffer(buffer.vk_buffer());

        let gfx_device = gfx.gfx_device();
        let acceleration_structure =
            unsafe { gfx_device.acceleration_structure.create_acceleration_structure(&create_info, None).unwrap() };

        let acc = Self {
            acceleration_handle: acceleration_structure,
            buffer: Some(buffer),
        };
        gfx_device.set_debug_name(&acc, debug_name);
        acc
    }

    #[inline]
    pub fn destroy(mut self, gfx: &Gfx, reason: DestroyReason) {
        self.destroy_mut(gfx, reason);
    }

    fn destroy_mut(&mut self, gfx: &Gfx, reason: DestroyReason) {
        if !self.acceleration_handle.is_null() {
            unsafe {
                gfx.gfx_device()
                    .acceleration_structure
                    .destroy_acceleration_structure(self.acceleration_handle, None);
            }
            self.acceleration_handle = vk::AccelerationStructureKHR::null();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy(gfx, reason);
        }
    }
}
// 访问器
impl GfxAcceleration {
    #[inline]
    pub fn handle(&self) -> vk::AccelerationStructureKHR {
        self.acceleration_handle
    }

    #[inline]
    pub fn device_address(&self, gfx: &Gfx) -> vk::DeviceAddress {
        unsafe {
            gfx.gfx_device().acceleration_structure.get_acceleration_structure_device_address(
                &vk::AccelerationStructureDeviceAddressInfoKHR::default()
                    .acceleration_structure(self.acceleration_handle),
            )
        }
    }
}
impl Drop for GfxAcceleration {
    fn drop(&mut self) {
        debug_assert!(
            self.acceleration_handle.is_null() && self.buffer.is_none(),
            "GfxAcceleration dropped without explicit destroy"
        );
    }
}
impl DebugType for GfxAcceleration {
    fn debug_type_name() -> &'static str {
        "GfxAcceleration"
    }
    fn vk_handle(&self) -> impl vk::Handle {
        self.acceleration_handle
    }
}

/// 用于构建 Blas 的输入信息
///
/// 包含 geometry 的 buffer 信息，以及图元的描述信息
pub struct GfxBlasInputInfo<'a> {
    pub geometry: vk::AccelerationStructureGeometryKHR<'a>,
    pub range: vk::AccelerationStructureBuildRangeInfoKHR,
}
