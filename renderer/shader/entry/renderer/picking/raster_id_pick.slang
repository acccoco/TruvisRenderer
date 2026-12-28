#include "abi/renderer/render_passes/picking/mod.slangi"

[[vk::binding(0, renderer::render_passes::picking::SET_NUM)]]
Texture2D<uint2> pick_id_tex;

[[vk::binding(1, renderer::render_passes::picking::SET_NUM)]]
Texture2D<float> pick_depth_tex;

[[vk::binding(2, renderer::render_passes::picking::SET_NUM)]]
Texture2D<float4> pick_normal_tex;

[[vk::binding(3, renderer::render_passes::picking::SET_NUM)]]
StructuredBuffer<renderer::render_passes::picking::PickQueryGpu> pick_queries;

[[vk::binding(4, renderer::render_passes::picking::SET_NUM)]]
RWStructuredBuffer<renderer::render_passes::picking::RawPickHit> pick_hits;

[[vk::push_constant]]
renderer::render_passes::picking::RasterIdPickPushConstants push_const;

renderer::render_passes::picking::RawPickHit make_miss()
{
    renderer::render_passes::picking::RawPickHit raw = {};
    raw.hit = 0;
    raw.instance_slot = renderer::render_passes::picking::INVALID_INDEX;
    raw.submesh_index = renderer::render_passes::picking::INVALID_INDEX;
    raw.primitive_index = renderer::render_passes::picking::INVALID_INDEX;
    raw.position_ws = float3(0.0);
    raw.hit_t = 0.0;
    raw.normal_ws = float3(0.0);
    raw.has_uv = 0;
    raw.uv = float2(0.0);
    return raw;
}

/// 基于光栅 GBuffer ID + Depth 联合读取的异步拾取。
///
/// 相机采用 infinite perspective_rh，因此必须先过滤 `id.x == 0 || depth >= 1.0`，
/// 避免对远平面做 inv_projection 反投影时出现 w=0 导致的 NaN。
[shader("compute")]
[numthreads(32, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    const uint query_idx = tid.x;
    if (query_idx >= push_const.query_count)
    {
        return;
    }

    if (push_const.image_size.x == 0 || push_const.image_size.y == 0)
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    const renderer::render_passes::picking::PickQueryGpu query = pick_queries[query_idx];
    if (!all(isfinite(query.uv_norm)))
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    const int2 max_px = int2(push_const.image_size) - int2(1, 1);
    const int2 px = clamp(int2(floor(query.uv_norm * float2(push_const.image_size))), int2(0, 0), max_px);

    const uint2 id = pick_id_tex.Load(int3(px, 0));
    const float depth = pick_depth_tex.Load(int3(px, 0));
    if (id.x == 0 || !isfinite(depth) || depth < 0.0 || depth >= 1.0)
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    const float2 uv = (float2(px) + float2(0.5, 0.5)) / float2(push_const.image_size);
    const float4 ndc = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    const float4 view_h = mul(engine::binding::per_frame_data.inv_projection, ndc);
    if (!all(isfinite(view_h)) || abs(view_h.w) <= 1e-7)
    {
        pick_hits[query_idx] = make_miss();
        return;
    }
    const float3 view_pos = view_h.xyz / view_h.w;
    const float3 world_pos = mul(engine::binding::per_frame_data.inv_view, float4(view_pos, 1.0)).xyz;
    if (!all(isfinite(world_pos)))
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    const float3 raw_normal = pick_normal_tex.Load(int3(px, 0)).xyz;
    const float normal_len_sq = dot(raw_normal, raw_normal);
    const float3 normal_ws = normal_len_sq > 1e-12 ? normalize(raw_normal) : float3(0.0, 1.0, 0.0);

    renderer::render_passes::picking::RawPickHit hit = {};
    hit.hit = 1;
    hit.instance_slot = id.x - 1u;
    hit.submesh_index = id.y;
    hit.primitive_index = renderer::render_passes::picking::INVALID_INDEX;
    hit.position_ws = world_pos;
    hit.hit_t = length(world_pos - engine::binding::per_frame_data.camera_pos);
    hit.normal_ws = normal_ws;
    hit.has_uv = 0;
    hit.uv = float2(0.0);
    pick_hits[query_idx] = hit;
}
