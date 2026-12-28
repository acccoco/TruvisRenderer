#include "abi/renderer/render_passes/raster/mod.slangi"
#include "lib/engine/scene/material_access.slangi"
#include "lib/engine/scene/scene_access.slangi"

struct VsInput
{
    [[vk::location(0)]]
    float3 pos : LOCAL_POS;

    [[vk::location(3)]]
    float2 uv : TEXCOORD0;
};

struct VsOutput
{
    float4 pos : SV_POSITION;

    [[vk::location(0)]]
    float2 uv : TEXCOORD0;
};

[[vk::push_constant]]
renderer::render_passes::raster::ShadowPushConstants push_const;

[shader("vertex")]
VsOutput vsmain(VsInput input)
{
    engine::scene::Instance* instance = SceneAccess::instance(push_const.instance_idx);
    const float4 world_pos = mul(instance.model, float4(input.pos, 1.0));

    VsOutput output = (VsOutput)0;
    output.pos = mul(push_const.light_view_proj, world_pos);
    output.uv = input.uv;
    return output;
}

[shader("pixel")]
void psmain(VsOutput input)
{
    if (push_const.alpha_test_enabled != 0)
    {
        engine::material::PbrMaterial* mat = SceneAccess::get_material(push_const.instance_idx, push_const.submesh_idx);
        if (MaterialOpacity::is_cutout(mat, input.uv))
        {
            discard;
        }
    }
}
