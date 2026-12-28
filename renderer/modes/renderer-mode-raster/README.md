# renderer-mode-raster

独立的延迟 PBR 光栅化渲染模式 crate（`RenderModeId("raster")`，别名 `raster` / `rasterization` / `deferred`）。

## 底座能力声明

仅申请 `BaseCapabilities { gpu_scene: true, tlas: false, instance_motion_history: false, sky_importance_distribution: false }`：底座零 BLAS/TLAS 构建、零运动历史跟踪、零天空重要性分布开销。

## 内部结构

- `render_world.rs`：`RasterRenderWorld` 缓存各 Mesh 子网格局部 AABB，针对无限远透视相机执行 5 平面保守视锥裁剪（跳过 `z > w`），按材质/网格排序输出 `opaque_draws` / `alpha_mask_draws`，并为首个 `SpotLight`（或回退首个 `AreaLight`）规划主阴影视图与阴影投射列表。
- `targets.rs`：`RasterTargets` 持有 per-FIF 视口尺寸 GBuffer（`albedo_metallic`、`normal_roughness`、`emissive` `RGBA16F`、`pick_id` `R32G32_UINT`、`depth` `D32_SFLOAT`、`hdr_color` `RGBA32F`）与固定 `2048x2048` 的 `shadow_map`（`D32_SFLOAT`）。
- `passes/`：`ShadowPass`、`GbufferPass`（4 MRT 全关 blend、双面无背面剔除、Y 翻转视口）、`DeferredLightingPass`（与 RT 物理球面光源立体角口径对齐、9-tap PCF 阴影与轻量化环境 IBL）。
- `picker.rs`：`RasterIdPicker` 复用 `PickReadbackRing`，在 Compute shader 中联合读取 `pick_id` + `depth` + `normal_roughness` 反投影世界坐标并异步回读（`primitive_index` / `uv` 返回 `None`）。
- `settings.rs`：`RasterSettings` 与 `RasterDebugChannel`（整数 `pick_id` 通过 `InstanceId` 调试通道可视化，不直接暴露给浮点 `ResolvePass`）。
