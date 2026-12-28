#include "abi/renderer/render_passes/raster/mod.slangi"
#include "lib/engine/core/bindless.slangi"
#include "lib/engine/core/common.slangi"
#include "lib/engine/lighting/pbr.slangi"

[[vk::binding(0, renderer::render_passes::raster::SET_NUM)]]
Texture2D<float4> gbuffer_albedo_metallic;

[[vk::binding(1, renderer::render_passes::raster::SET_NUM)]]
Texture2D<float4> gbuffer_normal_roughness;

[[vk::binding(2, renderer::render_passes::raster::SET_NUM)]]
Texture2D<float4> gbuffer_emissive;

[[vk::binding(3, renderer::render_passes::raster::SET_NUM)]]
Texture2D<uint2> pick_id_tex;

[[vk::binding(4, renderer::render_passes::raster::SET_NUM)]]
Texture2D<float> depth_tex;

[[vk::binding(5, renderer::render_passes::raster::SET_NUM)]]
Texture2D<float> shadow_map_tex;

[[vk::binding(6, renderer::render_passes::raster::SET_NUM)]]
RWTexture2D<float4> out_hdr_color;

[[vk::push_constant]]
renderer::render_passes::raster::LightingPushConstants push_const;

/// 与 RT `EnvMap::dir_to_uv` 保持一致的等距柱状投影 UV（避免依赖 realtime_rt push_const）。
float2 sky_dir_to_uv(const float3 dir)
{
    const float phi = atan2(dir.x, dir.z);
    const float polar_angle = atan2(length(dir.xz), dir.y);
    return float2(phi / M_PI * 0.5f + 0.5f, polar_angle / M_PI);
}

float3 sample_sky(const float3 dir)
{
    const float2 uv = sky_dir_to_uv(normalize(dir));
    return BindlessSrv::sample_level(
        engine::binding::gpu_scene.sky,
        uv,
        engine::binding::gpu_scene.sky_sampler_type,
        0.0f
    ).xyz * push_const.sky_brightness;
}

/// 半径 0.005 m 的解析球面光源对着色点张开的球冠立体角（与 RT 光源物理单位完全一致）。
float analytic_sphere_solid_angle(const float center_distance)
{
    const float radius = 0.005f;
    if (!isfinite(center_distance) || center_distance <= radius + 1e-4f)
    {
        return 0.0f;
    }
    const float sin_max = min(radius / center_distance, 0.9999f);
    const float sin_max2 = sin_max * sin_max;
    const float one_minus_cos = sin_max2 / (1.0f + sqrt(max(1.0f - sin_max2, 0.0f)));
    return 2.0f * M_PI * one_minus_cos;
}

float spot_cone_falloff(const engine::light::SpotLight spot, const float3 light_to_surface_dir)
{
    const float dir_len = length(spot.dir);
    if (!isfinite(dir_len) || dir_len <= 1e-6f)
    {
        return 0.0f;
    }
    const float cos_theta = dot(spot.dir / dir_len, light_to_surface_dir);
    const float cos_inner = cos(spot.inner_angle);
    const float cos_outer = cos(spot.outer_angle);
    if (spot.inner_angle == spot.outer_angle || cos_inner == cos_outer)
    {
        return cos_theta >= cos_outer ? 1.0f : 0.0f;
    }
    return clamp((cos_theta - cos_outer) / (cos_inner - cos_outer), 0.0f, 1.0f);
}

float eval_shadow_pcf(const float3 world_pos, const float3 normal_ws, const float3 light_dir)
{
    if (push_const.shadow_enabled == 0 || push_const.shadow_map_size.x == 0 || push_const.shadow_map_size.y == 0)
    {
        return 1.0f;
    }

    const float ndotl = max(dot(normal_ws, light_dir), 0.0f);
    const float bias = push_const.shadow_bias * (1.0f + (1.0f - ndotl) * 2.0f);
    const float4 clip = mul(push_const.shadow_view_proj, float4(world_pos + normal_ws * bias * 4.0f, 1.0f));
    if (!all(isfinite(clip)) || clip.w <= 1e-6f)
    {
        return 1.0f;
    }

    const float3 ndc = clip.xyz / clip.w;
    // shadow pass 使用 Y 翻转视口，与主视角保持相同 NDC -> 纹素坐标映射。
    const float2 uv = float2(ndc.x * 0.5f + 0.5f, 0.5f - ndc.y * 0.5f);
    if (uv.x < 0.0f || uv.x > 1.0f || uv.y < 0.0f || uv.y > 1.0f || ndc.z < 0.0f || ndc.z > 1.0f)
    {
        return 1.0f;
    }

    const int2 map_size = int2(push_const.shadow_map_size);
    const int2 center = clamp(int2(uv * float2(map_size)), int2(0, 0), map_size - int2(1, 1));
    float lit = 0.0f;
    for (int dy = -1; dy <= 1; ++dy)
    {
        for (int dx = -1; dx <= 1; ++dx)
        {
            const int2 px = clamp(center + int2(dx, dy), int2(0, 0), map_size - int2(1, 1));
            const float stored_depth = shadow_map_tex.Load(int3(px, 0));
            lit += (ndc.z - bias <= stored_depth) ? 1.0f : 0.0f;
        }
    }
    return lit / 9.0f;
}

float3 eval_pbr_lobe(
    const float3 base_color,
    const float metallic,
    const float roughness_alpha,
    const float3 normal_ws,
    const float3 view_dir,
    const float3 light_dir
)
{
    const float ndotl = dot(normal_ws, light_dir);
    if (ndotl <= 0.0f)
    {
        return float3(0.0f);
    }

    const float3 f0 = lerp(float3(0.04f), base_color, metallic);
    const float3 diffuse_color = base_color * (1.0f - metallic);
    const float3 half_vec_raw = view_dir + light_dir;
    const float half_len_sq = dot(half_vec_raw, half_vec_raw);
    const float3 half_vec = half_len_sq > 1e-12f ? normalize(half_vec_raw) : normal_ws;

    SpecularBrdf spec = SpecularBrdf(f0, roughness_alpha, normal_ws, view_dir, half_vec);
    const float3 diffuse = diffuse_color * DiffuseBrdf::brdf();
    // SpecularBrdf 内部用 h 镜像 v 得到 light；直接用真实传入的 ndotl 以对齐面光源近似方向。
    return (diffuse + spec.brdf()) * ndotl;
}

float3 eval_ambient_ibl(
    const float3 base_color,
    const float metallic,
    const float roughness,
    const float3 normal_ws,
    const float3 view_dir
)
{
    if (push_const.ambient_ibl_scale <= 0.0f || push_const.sky_brightness <= 0.0f)
    {
        return float3(0.0f);
    }

    // 构造切线基做轻量化半球多方向漫反射环境采样。
    const float3 up_ref = abs(normal_ws.y) < 0.99f ? float3(0.0f, 1.0f, 0.0f) : float3(1.0f, 0.0f, 0.0f);
    const float3 t = normalize(cross(up_ref, normal_ws));
    const float3 b = cross(normal_ws, t);

    float3 irr = sample_sky(normal_ws) * 2.0f;
    irr += sample_sky(normalize(normal_ws + t * 0.85f));
    irr += sample_sky(normalize(normal_ws - t * 0.85f));
    irr += sample_sky(normalize(normal_ws + b * 0.85f));
    irr += sample_sky(normalize(normal_ws - b * 0.85f));
    irr *= (1.0f / 6.0f);

    const float ndotv = saturate(dot(normal_ws, view_dir));
    const float3 f0 = lerp(float3(0.04f), base_color, metallic);
    const float f_term = pow(1.0f - ndotv, 5.0f);
    const float3 fresnel_rough = f0 + (max(float3(1.0f - roughness), f0) - f0) * f_term;
    const float3 kd = (float3(1.0f) - fresnel_rough) * (1.0f - metallic);

    const float3 refl_dir = reflect(-view_dir, normal_ws);
    const float3 spec_dir = normalize(lerp(refl_dir, normal_ws, roughness * roughness));
    const float3 spec_env = lerp(sample_sky(spec_dir), irr, roughness * roughness);

    return (kd * base_color * irr + fresnel_rough * spec_env * (1.0f - roughness * 0.5f)) * push_const.ambient_ibl_scale;
}

float3 instance_debug_color(const uint instance_slot, const uint submesh_idx)
{
    uint h = (instance_slot * 747796405u) ^ (submesh_idx * 2891336453u) ^ 277803737u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    h = (h >> 22u) ^ h;
    return float3(
        float((h) & 0xFFu) / 255.0f,
        float((h >> 8u) & 0xFFu) / 255.0f,
        float((h >> 16u) & 0xFFu) / 255.0f
    );
}

[shader("compute")]
[numthreads(8, 8, 1)]
void main(uint3 tid : SV_DispatchThreadID)
{
    if (tid.x >= push_const.image_size.x || tid.y >= push_const.image_size.y)
    {
        return;
    }

    const int2 px = int2(tid.xy);
    const float2 uv = (float2(px) + float2(0.5f, 0.5f)) / float2(push_const.image_size);
    const uint2 pick_id = pick_id_tex.Load(int3(px, 0));
    const float depth = depth_tex.Load(int3(px, 0));

    if (pick_id.x == 0 || !isfinite(depth) || depth < 0.0f || depth >= 1.0f)
    {
        if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_FINAL)
        {
            const float4 target_vs = mul(
                engine::binding::per_frame_data.inv_projection,
                float4(uv.x * 2.0f - 1.0f, 1.0f - uv.y * 2.0f, 1.0f, 1.0f)
            );
            const float3 ray_dir = mul(
                engine::binding::per_frame_data.inv_view,
                float4(normalize(target_vs.xyz), 0.0f)
            ).xyz;
            out_hdr_color[px] = float4(sample_sky(ray_dir), 1.0f);
        }
        else if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_DEPTH)
        {
            out_hdr_color[px] = float4(1.0f, 1.0f, 1.0f, 1.0f);
        }
        else
        {
            out_hdr_color[px] = float4(0.0f, 0.0f, 0.0f, 1.0f);
        }
        return;
    }

    const float4 albedo_metallic = gbuffer_albedo_metallic.Load(int3(px, 0));
    const float4 normal_roughness = gbuffer_normal_roughness.Load(int3(px, 0));
    const float3 emissive = gbuffer_emissive.Load(int3(px, 0)).rgb;

    const float3 base_color = albedo_metallic.rgb;
    const float metallic = saturate(albedo_metallic.a);
    const float3 normal_ws = normalize(normal_roughness.xyz);
    const float roughness = saturate(normal_roughness.a);
    const float roughness_alpha = max(roughness * roughness, 0.002f);

    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_BASE_COLOR)
    {
        out_hdr_color[px] = float4(base_color, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_WORLD_NORMAL)
    {
        out_hdr_color[px] = float4(normal_ws * 0.5f + 0.5f, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_METALLIC)
    {
        out_hdr_color[px] = float4(metallic.xxx, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_ROUGHNESS)
    {
        out_hdr_color[px] = float4(roughness.xxx, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_EMISSIVE)
    {
        out_hdr_color[px] = float4(emissive, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_DEPTH)
    {
        const float linear_vis = pow(saturate(depth), 8.0f);
        out_hdr_color[px] = float4(linear_vis.xxx, 1.0f);
        return;
    }
    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_INSTANCE_ID)
    {
        out_hdr_color[px] = float4(instance_debug_color(pick_id.x - 1u, pick_id.y), 1.0f);
        return;
    }

    const float4 ndc = float4(uv.x * 2.0f - 1.0f, 1.0f - uv.y * 2.0f, depth, 1.0f);
    const float4 view_h = mul(engine::binding::per_frame_data.inv_projection, ndc);
    const float3 view_pos = view_h.xyz / max(view_h.w, 1e-7f);
    const float3 world_pos = mul(engine::binding::per_frame_data.inv_view, float4(view_pos, 1.0f)).xyz;
    const float3 view_dir = normalize(engine::binding::per_frame_data.camera_pos - world_pos);

    if (push_const.debug_channel == renderer::render_passes::raster::DEBUG_CHANNEL_SHADOW)
    {
        float3 main_light_dir = float3(0.0f, 1.0f, 0.0f);
        if (push_const.shadowed_spot_index != renderer::render_passes::raster::INVALID_SHADOW_LIGHT_INDEX &&
            push_const.shadowed_spot_index < engine::binding::gpu_scene.spot_light_count)
        {
            const engine::light::SpotLight spot = engine::binding::gpu_scene.spot_lights[push_const.shadowed_spot_index];
            main_light_dir = normalize(spot.pos - world_pos);
        }
        else if (engine::binding::gpu_scene.area_light_count > 0)
        {
            const engine::light::AreaLight area = engine::binding::gpu_scene.area_lights[0];
            main_light_dir = normalize(area.center - world_pos);
        }
        const float shadow = eval_shadow_pcf(world_pos, normal_ws, main_light_dir);
        out_hdr_color[px] = float4(shadow.xxx, 1.0f);
        return;
    }

    float3 color = emissive + eval_ambient_ibl(base_color, metallic, roughness, normal_ws, view_dir);

    if (push_const.direct_lighting_enabled != 0)
    {
        // Point lights：color 为半径 0.005 m 球面 radiance，按球冠立体角积分。
        for (uint i = 0; i < engine::binding::gpu_scene.point_light_count; ++i)
        {
            const engine::light::PointLight light = engine::binding::gpu_scene.point_lights[i];
            const float3 to_light = light.pos - world_pos;
            const float dist = length(to_light);
            const float solid_angle = analytic_sphere_solid_angle(dist);
            if (solid_angle <= 0.0f)
            {
                continue;
            }
            const float3 light_dir = to_light / dist;
            color += light.color * solid_angle * eval_pbr_lobe(base_color, metallic, roughness_alpha, normal_ws, view_dir, light_dir);
        }

        // Spot lights：同样按半径 0.005 m 球面 radiance + 锥角衰减，主聚光灯应用 PCF 阴影。
        for (uint i = 0; i < engine::binding::gpu_scene.spot_light_count; ++i)
        {
            const engine::light::SpotLight light = engine::binding::gpu_scene.spot_lights[i];
            const float3 to_light = light.pos - world_pos;
            const float dist = length(to_light);
            const float solid_angle = analytic_sphere_solid_angle(dist);
            if (solid_angle <= 0.0f)
            {
                continue;
            }
            const float3 light_dir = to_light / dist;
            const float falloff = spot_cone_falloff(light, -light_dir);
            if (falloff <= 0.0f)
            {
                continue;
            }
            const float shadow = (i == push_const.shadowed_spot_index)
                ? eval_shadow_pcf(world_pos, normal_ws, light_dir)
                : 1.0f;
            color += light.color * (solid_angle * falloff * shadow) *
                eval_pbr_lobe(base_color, metallic, roughness_alpha, normal_ws, view_dir, light_dir);
        }

        // Area lights：单面矩形光源 2x2 分块数值积分；无聚光灯阴影时主阴影贴图作用于首个面光源。
        for (uint i = 0; i < engine::binding::gpu_scene.area_light_count; ++i)
        {
            const engine::light::AreaLight light = engine::binding::gpu_scene.area_lights[i];
            const float3 n_raw = cross(light.half_u, light.half_v);
            const float n_len = length(n_raw);
            if (!isfinite(n_len) || n_len <= 1e-6f)
            {
                continue;
            }
            const float3 area_normal = n_raw / n_len;
            const float sub_area = n_len; // (4 * n_len) / 4 块 = n_len

            const float shadow = (i == 0 && push_const.shadowed_spot_index == renderer::render_passes::raster::INVALID_SHADOW_LIGHT_INDEX)
                ? eval_shadow_pcf(world_pos, normal_ws, normalize(light.center - world_pos))
                : 1.0f;

            float3 area_contrib = float3(0.0f);
            const float2 offsets[4] = {
                float2(-0.5f, -0.5f),
                float2(0.5f, -0.5f),
                float2(-0.5f, 0.5f),
                float2(0.5f, 0.5f),
            };
            for (uint s = 0; s < 4; ++s)
            {
                const float3 sample_pos = light.center + light.half_u * offsets[s].x + light.half_v * offsets[s].y;
                const float3 to_light = sample_pos - world_pos;
                const float dist_sq = dot(to_light, to_light);
                if (!isfinite(dist_sq) || dist_sq <= 1e-4f)
                {
                    continue;
                }
                const float dist = sqrt(dist_sq);
                const float3 light_dir = to_light / dist;
                const float light_cos = dot(area_normal, -light_dir);
                if (light_cos <= 0.0f)
                {
                    continue;
                }
                const float solid_angle = sub_area * light_cos / dist_sq;
                area_contrib += light.radiance * solid_angle *
                    eval_pbr_lobe(base_color, metallic, roughness_alpha, normal_ws, view_dir, light_dir);
            }
            color += area_contrib * shadow;
        }
    }

    out_hdr_color[px] = float4(max(color, float3(0.0f)), 1.0f);
}
