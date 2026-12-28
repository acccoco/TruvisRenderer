#include "abi/renderer/render_passes/selection_outline/mod.slangi"

/// selection outline mask 的 3D asset layout 顶点入口。
///
/// 直接从 push constant 读取世界矩阵，不依赖 `gpu_scene.all_instances`，
/// 使不启用或不使用 GpuScene 实例索引的渲染模式也能共享同一高亮描边 pass。
struct VsInput
{
    [[vk::location(0)]]
    float3 pos : LOCAL_POS;
};

struct VsOutput
{
    float4 pos : SV_POSITION;
};

[[vk::push_constant]]
renderer::render_passes::selection_outline::MaskPushConstant push_const;

[shader("vertex")]
VsOutput main(VsInput input)
{
    const float4x4 mvp = mul(
        engine::binding::per_frame_data.projection,
        mul(engine::binding::per_frame_data.view, push_const.model)
    );

    VsOutput output = (VsOutput)0;
    output.pos = mul(mvp, float4(input.pos, 1.0));
    return output;
}
