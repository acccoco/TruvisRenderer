//! 实时光追的 push descriptor、逐帧 surface set 与持久 SHARC set 布局。

use ash::vk;

use truvis_descriptor_layout_macro::DescriptorBinding;

#[derive(DescriptorBinding)]
pub(super) struct RealtimeRtDescriptorBinding
{
    #[binding = 0]
    #[descriptor_type = "ACCELERATION_STRUCTURE_KHR"]
    #[stage = "RAYGEN_KHR | CLOSEST_HIT_KHR | ANY_HIT_KHR | MISS_KHR"]
    #[count = 1]
    _tlas: (),

    /// 单帧 RT 输出
    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR | CLOSEST_HIT_KHR | ANY_HIT_KHR | MISS_KHR"]
    #[count = 1]
    _rt_single_frame_output: (),

    // ========== GBuffer 数据 ==========
    /// GBufferA：world-space forward/shading normal.xyz + 粗糙度 roughness
    #[binding = 2]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _gbuffer_a: (),

    /// GBufferB：世界位置 world_position.xyz + 线性深度 linear_depth
    #[binding = 3]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _gbuffer_b: (),

    /// GBufferC：反照率 albedo.rgb + 金属度 metallic
    #[binding = 4]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _gbuffer_c: (),

    /// DLSS SR depth。raygen 写 storage image，后续由 Streamline 作为 kBufferTypeDepth 读取。
    #[binding = 5]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _dlss_depth: (),

    /// DLSS SR motion vectors。保持 R32G32_SFLOAT，避免 Streamline 内部 mvec view 格式不匹配。
    #[binding = 6]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _dlss_motion_vectors: (),

    /// DLSS RR diffuse albedo。
    #[binding = 7]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _dlss_rr_diffuse_albedo: (),

    /// DLSS RR specular albedo。
    #[binding = 8]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _dlss_rr_specular_albedo: (),

    /// DLSS RR specular hit distance。
    #[binding = 9]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _dlss_rr_specular_hit_distance: (),

    /// ReSTIR DI initial reservoir。
    #[binding = 10]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_initial_a: (),
    #[binding = 11]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_initial_b: (),
    #[binding = 12]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_initial_c: (),
    #[binding = 13]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_initial_d: (),

    /// ReSTIR DI temporal reservoir。
    #[binding = 14]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_temporal_a: (),
    #[binding = 15]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_temporal_b: (),
    #[binding = 16]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_temporal_c: (),
    #[binding = 17]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_temporal_d: (),

    /// ReSTIR DI final reservoir。它只服务当前帧 spatial/final shade，不作为下一帧 temporal history。
    #[binding = 18]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_final_a: (),
    #[binding = 19]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_final_b: (),
    #[binding = 20]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_final_c: (),
    #[binding = 21]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_final_d: (),

    /// Previous frame ReSTIR DI temporal history reservoir。
    ///
    /// 绑定顺序必须与 shader API 保持一致；Rust 侧故意绑定上一帧 temporal reservoir，
    /// 避免 spatial final 的邻域样本跨帧反馈到 temporal reuse。
    #[binding = 22]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_a: (),
    #[binding = 23]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_b: (),
    #[binding = 24]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_c: (),
    #[binding = 25]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_d: (),
}

/// Surface key 单独使用 FIF regular set，保留完整几何法线且不增加 push descriptor 数量。
#[derive(DescriptorBinding)]
pub(super) struct RestirSurfaceDescriptorBinding
{
    #[binding = 0]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_surface_a: (),
    #[binding = 1]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_surface_b: (),
    #[binding = 2]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_surface_c: (),
    #[binding = 3]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_surface_d: (),
    #[binding = 4]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_surface_a: (),
    #[binding = 5]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_surface_b: (),
    #[binding = 6]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_surface_c: (),
    #[binding = 7]
    #[descriptor_type = "STORAGE_IMAGE"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _restir_history_surface_d: (),
}

/// SHARC 世界空间缓存 buffer 的独立 regular descriptor set。
/// 持久 buffer 与按 FIF 更新的 surface descriptor 分别管理；即使 Off 也绑定静态引用资源。
#[derive(DescriptorBinding)]
pub(super) struct SharcDescriptorBinding
{
    /// hash entry buffer（uint64 hash key）。
    #[binding = 0]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _sharc_hash_entries: (),
    /// accumulation buffer（本帧原子累积）。
    #[binding = 1]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _sharc_accumulation: (),
    /// resolved buffer（跨帧累积结果）。
    #[binding = 2]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _sharc_resolved: (),
    /// Resolve 快照，在独立 dispatch 中完整覆盖。
    #[binding = 3]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _sharc_resolve_hash_entries: (),
    #[binding = 4]
    #[descriptor_type = "STORAGE_BUFFER"]
    #[stage = "RAYGEN_KHR"]
    #[count = 1]
    _sharc_resolve_history: (),
}
