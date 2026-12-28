#include "abi/renderer/render_passes/picking/mod.slangi"
#include "lib/engine/scene/geometry_eval.slangi"
#include "lib/engine/scene/material_access.slangi"
#include "lib/engine/scene/scene_access.slangi"

[[vk::binding(0, renderer::render_passes::picking::SET_NUM)]]
RaytracingAccelerationStructure pick_tlas;

[[vk::binding(1, renderer::render_passes::picking::SET_NUM)]]
StructuredBuffer<renderer::render_passes::picking::PickQueryGpu> pick_queries;

[[vk::binding(2, renderer::render_passes::picking::SET_NUM)]]
RWStructuredBuffer<renderer::render_passes::picking::RawPickHit> pick_hits;

[[vk::push_constant]]
renderer::render_passes::picking::RayQueryPickPushConstants push_const;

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

/// 基于 Inline RayQuery 的异步 GPU 拾取（供实时光追与离线路径追踪共用）。
///
/// 相比独立 RT pipeline + SBT，单条 Compute Shader 即可处理 alpha cutout 穿透与亚像素精确射线。
[shader("compute")]
[numthreads(32, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    const uint query_idx = tid.x;
    if (query_idx >= push_const.query_count)
    {
        return;
    }

    const renderer::render_passes::picking::PickQueryGpu query = pick_queries[query_idx];
    const float dir_len_sq = dot(query.direction_ws, query.direction_ws);
    if (!all(isfinite(query.origin_ws)) || !all(isfinite(query.direction_ws)) ||
        !isfinite(dir_len_sq) || dir_len_sq <= 1e-12 ||
        !isfinite(query.t_min) || !isfinite(query.t_max) || query.t_min < 0.0 || query.t_min >= query.t_max)
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    RayDesc ray;
    ray.Origin = query.origin_ws;
    ray.Direction = normalize(query.direction_ws);
    ray.TMin = query.t_min;
    ray.TMax = query.t_max;

    RayQuery<RAY_FLAG_NONE> rq;
    rq.TraceRayInline(pick_tlas, RAY_FLAG_NONE, 0xFF, ray);
    while (rq.Proceed())
    {
        if (rq.CandidateType() == CANDIDATE_NON_OPAQUE_TRIANGLE)
        {
            const bool cutout = MaterialOpacity::is_candidate_cutout(
                rq.CandidateInstanceID(),
                rq.CandidateGeometryIndex(),
                rq.CandidatePrimitiveIndex(),
                rq.CandidateTriangleBarycentrics()
            );
            if (!cutout)
            {
                rq.CommitNonOpaqueTriangleHit();
            }
        }
    }

    if (rq.CommittedStatus() != COMMITTED_TRIANGLE_HIT)
    {
        pick_hits[query_idx] = make_miss();
        return;
    }

    const uint instance_slot = rq.CommittedInstanceID();
    const uint submesh_index = rq.CommittedGeometryIndex();
    const uint primitive_index = rq.CommittedPrimitiveIndex();
    const float2 bary = rq.CommittedTriangleBarycentrics();

    engine::scene::Instance* instance = SceneAccess::instance(instance_slot);
    engine::geometry::Geometry* geometry = SceneAccess::get_geometry(instance_slot, submesh_index);
    const uint3 triangle = GeometryEval::triangle(geometry, primitive_index);

    const float3 local_pos = GeometryEval::interp_position(geometry, triangle, bary);
    const float3 local_normal = GeometryEval::interp_normal(geometry, triangle, bary);
    const float2 uv = GeometryEval::interp_uv(geometry, triangle, bary);

    const float3 world_pos = mul(instance.model, float4(local_pos, 1.0)).xyz;
    const float3 raw_world_normal = mul(transpose(instance.inv_model), float4(local_normal, 0.0)).xyz;
    const float normal_len_sq = dot(raw_world_normal, raw_world_normal);
    const float3 world_normal = normal_len_sq > 1e-12
        ? faceforward(normalize(raw_world_normal), ray.Direction, normalize(raw_world_normal))
        : -ray.Direction;

    renderer::render_passes::picking::RawPickHit hit = {};
    hit.hit = 1;
    hit.instance_slot = instance_slot;
    hit.submesh_index = submesh_index;
    hit.primitive_index = primitive_index;
    hit.position_ws = world_pos;
    hit.hit_t = rq.CommittedRayT();
    hit.normal_ws = world_normal;
    hit.has_uv = 1;
    hit.uv = uv;
    pick_hits[query_idx] = hit;
}
