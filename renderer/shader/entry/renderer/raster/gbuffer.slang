#include "abi/renderer/render_passes/raster/mod.slangi"
#include "lib/engine/core/bindless.slangi"
#include "lib/engine/scene/material_access.slangi"
#include "lib/engine/scene/scene_access.slangi"

/// 光栅化 GBuffer 填充 pass：同时输出 Albedo/Metallic、Normal/Roughness、Emissive 与 PickID。
struct VsInput
{
    [[vk::location(0)]]
    float3 pos : LOCAL_POS;

    [[vk::location(1)]]
    float3 normal : NORMAL;

    [[vk::location(2)]]
    float4 tangent : TANGENT;

    [[vk::location(3)]]
    float2 uv : TEXCOORD0;
};

struct VsOutput
{
    float4 pos : SV_POSITION;

    [[vk::location(0)]]
    float3 world_pos : WORLD_POS;

    [[vk::location(1)]]
    float3 world_normal : WORLD_NORMAL;

    [[vk::location(2)]]
    float4 world_tangent : WORLD_TANGENT;

    [[vk::location(3)]]
    float2 uv : TEXCOORD0;
};

struct PsOutput
{
    /// RGBA16F: base_color.rgb + metallic
    [[vk::location(0)]]
    float4 albedo_metallic : SV_TARGET0;

    /// RGBA16F: shading_normal_ws.xyz + roughness
    [[vk::location(1)]]
    float4 normal_roughness : SV_TARGET1;

    /// RGBA16F: emissive.rgb + 1.0
    [[vk::location(2)]]
    float4 emissive : SV_TARGET2;

    /// RG32U: (instance_slot + 1, submesh_index)，0 表示背景 miss
    [[vk::location(3)]]
    uint2 pick_id : SV_TARGET3;
};

[[vk::push_constant]]
renderer::render_passes::raster::GbufferPushConstants push_const;

[shader("vertex")]
VsOutput vsmain(VsInput input)
{
    engine::scene::Instance* instance = SceneAccess::instance(push_const.instance_idx);
    const float4 world_pos = mul(instance.model, float4(input.pos, 1.0));
    const float4x4 mvp = mul(engine::binding::per_frame_data.projection, mul(engine::binding::per_frame_data.view, instance.model));
    const float det_sign = determinant((float3x3)instance.model) < 0.0 ? -1.0 : 1.0;

    VsOutput output = (VsOutput)0;
    output.pos = mul(mvp, float4(input.pos, 1.0));
    output.world_pos = world_pos.xyz;
    output.world_normal = mul(transpose(instance.inv_model), float4(input.normal, 0.0)).xyz;
    output.world_tangent = float4(mul(instance.model, float4(input.tangent.xyz, 0.0)).xyz, input.tangent.w * det_sign);
    output.uv = input.uv;
    return output;
}

[shader("pixel")]
PsOutput psmain(VsOutput input)
{
    engine::material::PbrMaterial* mat = SceneAccess::get_material(push_const.instance_idx, push_const.submesh_idx);

    const float4 base_rgba = MaterialAccess::base_color_rgba(mat, input.uv);
    if (mat.coverage_mode == engine::material::COVERAGE_ALPHA_MASK && base_rgba.w < mat.alpha_cutoff)
    {
        discard;
    }

    const float n_len_sq = dot(input.world_normal, input.world_normal);
    float3 normal = n_len_sq > 1e-12 ? normalize(input.world_normal) : float3(0.0, 1.0, 0.0);

    const engine::material::MaterialTexture normal_slot = mat.textures[engine::material::TEXTURE_NORMAL];
    if (BindlessSrv::is_valid(normal_slot.image))
    {
        const float2 normal_uv = MaterialAccess::transform_uv(normal_slot, input.uv);
        float4 tangent = input.world_tangent;
        if (dot(tangent.xyz, tangent.xyz) < 1e-12)
        {
            tangent = MaterialAccess::tangent_from_derivatives(
                normal,
                ddx(input.world_pos),
                ddy(input.world_pos),
                ddx(normal_uv),
                ddy(normal_uv)
            );
        }
        const float3 sampled_normal = MaterialAccess::sample(normal_slot, input.uv, float4(0.5, 0.5, 1.0, 1.0)).xyz;
        normal = MaterialAccess::normal_from_sample(normal, tangent, sampled_normal, mat.normal_scale);
    }

    // 与双面 RT 几何语义保持一致，确保法线朝向观察方向。
    const float3 to_cam = engine::binding::per_frame_data.camera_pos - input.world_pos;
    if (dot(normal, to_cam) < 0.0)
    {
        normal = -normal;
    }

    const float4 mr = MaterialAccess::sample(mat.textures[engine::material::TEXTURE_METALLIC_ROUGHNESS], input.uv, float4(1.0));
    const float metallic = saturate(mat.metallic * mr.b);
    const float roughness = saturate(mat.roughness * mr.g);
    const float3 emissive = MaterialAccess::emission(mat, input.uv);

    PsOutput output = (PsOutput)0;
    output.albedo_metallic = float4(base_rgba.rgb, metallic);
    output.normal_roughness = float4(normal, roughness);
    output.emissive = float4(emissive, 1.0);
    output.pick_id = uint2(push_const.instance_idx + 1u, push_const.submesh_idx);
    return output;
}
