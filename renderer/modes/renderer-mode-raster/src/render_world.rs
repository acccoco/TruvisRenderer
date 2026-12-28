//! 光栅化模式自有的 `RasterRenderWorld`：维护局部包围盒缓存、视锥裁剪、材质排序批次与主光源阴影视图。

use std::collections::HashMap;

use ash::vk;
use slotmap::Key;

use truvis_asset::handle::MeshAssetHandle;
use truvis_asset::material::CoverageMode;
use truvis_gfx::resources::layout::GfxVertexLayout;
use truvis_gfx::resources::vertex_layout::soa_3d::VertexLayoutSoA3D;
use truvis_render_foundation::render_view::RenderView;
use truvis_render_runtime::assets::AssetSystem;
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster::INVALID_SHADOW_LIGHT_INDEX;
use truvis_world::GameWorld;

#[derive(Clone, Copy)]
struct Aabb {
    min: glam::Vec3,
    max: glam::Vec3,
}

impl Aabb {
    fn from_positions(positions: &[glam::Vec3]) -> Self {
        let mut min = glam::Vec3::splat(f32::INFINITY);
        let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
        for &p in positions {
            min = min.min(p);
            max = max.max(p);
        }
        if !min.is_finite() || !max.is_finite() {
            return Self {
                min: glam::Vec3::ZERO,
                max: glam::Vec3::ZERO,
            };
        }
        Self { min, max }
    }

    fn transform(self, matrix: glam::Mat4) -> Self {
        let corners = self.corners();
        let mut min = glam::Vec3::splat(f32::INFINITY);
        let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
        for c in corners {
            let p = matrix.transform_point3(c);
            min = min.min(p);
            max = max.max(p);
        }
        Self { min, max }
    }

    fn corners(self) -> [glam::Vec3; 8] {
        [
            glam::vec3(self.min.x, self.min.y, self.min.z),
            glam::vec3(self.max.x, self.min.y, self.min.z),
            glam::vec3(self.min.x, self.max.y, self.min.z),
            glam::vec3(self.max.x, self.max.y, self.min.z),
            glam::vec3(self.min.x, self.min.y, self.max.z),
            glam::vec3(self.max.x, self.min.y, self.max.z),
            glam::vec3(self.min.x, self.max.y, self.max.z),
            glam::vec3(self.max.x, self.max.y, self.max.z),
        ]
    }

    /// 齐次裁剪空间包围盒保守视锥测试（Vulkan 深度 `[0, 1]`）。
    ///
    /// `infinite_far == true` 时跳过远平面 `z > w` 测试以适配 `perspective_infinite_rh`。
    fn intersects_frustum(self, view_proj: glam::Mat4, infinite_far: bool) -> bool {
        let clips = self.corners().map(|c| view_proj * c.extend(1.0));
        if clips.iter().all(|c| c.x < -c.w) {
            return false;
        }
        if clips.iter().all(|c| c.x > c.w) {
            return false;
        }
        if clips.iter().all(|c| c.y < -c.w) {
            return false;
        }
        if clips.iter().all(|c| c.y > c.w) {
            return false;
        }
        if clips.iter().all(|c| c.z < 0.0) {
            return false;
        }
        if !infinite_far && clips.iter().all(|c| c.z > c.w) {
            return false;
        }
        true
    }
}

/// 单条已解析的光栅化 submesh 绘制指令。
#[derive(Clone, Copy)]
pub struct RasterDrawItem {
    pub instance_slot: u32,
    pub submesh_idx: u32,
    pub vertex_buffer: vk::Buffer,
    pub pos_offset: vk::DeviceSize,
    pub normal_offset: vk::DeviceSize,
    pub tangent_offset: vk::DeviceSize,
    pub uv_offset: vk::DeviceSize,
    pub index_buffer: vk::Buffer,
    pub index_count: u32,
    sort_key: (u64, u64, u32),
}

/// 当前帧的主光源阴影计划。
#[derive(Clone, Copy)]
pub struct ShadowPlan {
    pub enabled: bool,
    pub light_view_proj: glam::Mat4,
    pub shadowed_spot_index: u32,
}

impl Default for ShadowPlan {
    fn default() -> Self {
        Self {
            enabled: false,
            light_view_proj: glam::Mat4::IDENTITY,
            shadowed_spot_index: INVALID_SHADOW_LIGHT_INDEX,
        }
    }
}

struct SceneCandidateDraw {
    item: RasterDrawItem,
    world_aabb: Aabb,
    is_alpha_mask: bool,
}

/// 光栅化模式独立维护的 `RenderWorld`。
///
/// 不构建或读取任何 BLAS / TLAS；仅引用底座已驻留的 `VertexLayoutSoA3D` 几何与稳定 `instance_slot`。
#[derive(Default)]
pub struct RasterRenderWorld {
    mesh_local_aabbs: HashMap<MeshAssetHandle, Vec<Aabb>>,
    candidates: Vec<SceneCandidateDraw>,
    pub opaque_draws: Vec<RasterDrawItem>,
    pub alpha_mask_draws: Vec<RasterDrawItem>,
    pub shadow_opaque_draws: Vec<RasterDrawItem>,
    pub shadow_alpha_mask_draws: Vec<RasterDrawItem>,
    pub shadow_plan: ShadowPlan,
}

impl RasterRenderWorld {
    pub fn prepare(
        &mut self,
        world: &GameWorld,
        assets: &AssetSystem,
        base_scene: &BaseSceneView<'_>,
        camera_view: &RenderView,
        shadows_enabled: bool,
    ) {
        self.mesh_local_aabbs.retain(|&handle, _| assets.mesh_data(handle).is_some());
        self.candidates.clear();
        self.opaque_draws.clear();
        self.alpha_mask_draws.clear();
        self.shadow_opaque_draws.clear();
        self.shadow_alpha_mask_draws.clear();

        let mut scene_min = glam::Vec3::splat(f32::INFINITY);
        let mut scene_max = glam::Vec3::splat(f32::NEG_INFINITY);

        for (node_handle, binding) in world.mesh_instances() {
            let Some(instance_slot) = base_scene.instance_slot_of(node_handle) else {
                continue;
            };
            let Some(node) = world.node(node_handle) else {
                continue;
            };
            let Some(geometries) = assets.mesh_geometries(binding.mesh) else {
                continue;
            };
            let local_aabbs = self.mesh_local_aabbs.entry(binding.mesh).or_insert_with(|| {
                let Some(mesh_data) = assets.mesh_data(binding.mesh) else {
                    return Vec::new();
                };
                mesh_data
                    .submeshes
                    .iter()
                    .map(|submesh| Aabb::from_positions(&submesh.positions))
                    .collect()
            });
            if local_aabbs.len() != geometries.len() {
                continue;
            }

            let mesh_ffi = binding.mesh.data().as_ffi();
            for (submesh_usize, (geom, &local_aabb)) in geometries.iter().zip(local_aabbs.iter()).enumerate() {
                let Some(&mat_handle) = binding.materials.get(submesh_usize) else {
                    continue;
                };
                let Some(mat_data) = assets.material_data(mat_handle) else {
                    continue;
                };
                let world_aabb = local_aabb.transform(node.world_transform);
                scene_min = scene_min.min(world_aabb.min);
                scene_max = scene_max.max(world_aabb.max);

                let v_cnt = geom.vertex_buffer.vertex_cnt();
                let submesh_idx = submesh_usize as u32;
                let item = RasterDrawItem {
                    instance_slot,
                    submesh_idx,
                    vertex_buffer: geom.vertex_buffer.vk_buffer(),
                    pos_offset: VertexLayoutSoA3D::pos_offset(v_cnt),
                    normal_offset: VertexLayoutSoA3D::normal_offset(v_cnt),
                    tangent_offset: VertexLayoutSoA3D::tangent_offset(v_cnt),
                    uv_offset: VertexLayoutSoA3D::uv_offset(v_cnt),
                    index_buffer: geom.index_buffer.vk_buffer(),
                    index_count: geom.index_cnt(),
                    sort_key: (mat_handle.data().as_ffi(), mesh_ffi, submesh_idx),
                };
                self.candidates.push(SceneCandidateDraw {
                    item,
                    world_aabb,
                    is_alpha_mask: matches!(mat_data.coverage, CoverageMode::AlphaMask { .. }),
                });
            }
        }

        let camera_vp = camera_view.projection * camera_view.view;
        for candidate in &self.candidates {
            if candidate.world_aabb.intersects_frustum(camera_vp, true) {
                if candidate.is_alpha_mask {
                    self.alpha_mask_draws.push(candidate.item);
                } else {
                    self.opaque_draws.push(candidate.item);
                }
            }
        }
        self.opaque_draws.sort_unstable_by_key(|d| d.sort_key);
        self.alpha_mask_draws.sort_unstable_by_key(|d| d.sort_key);

        let scene_bounds = (scene_min.is_finite() && scene_max.is_finite()).then_some(Aabb {
            min: scene_min,
            max: scene_max,
        });
        self.shadow_plan = Self::compute_shadow_plan(world, shadows_enabled, scene_bounds);
        if self.shadow_plan.enabled {
            let light_vp = self.shadow_plan.light_view_proj;
            for candidate in &self.candidates {
                if candidate.world_aabb.intersects_frustum(light_vp, false) {
                    if candidate.is_alpha_mask {
                        self.shadow_alpha_mask_draws.push(candidate.item);
                    } else {
                        self.shadow_opaque_draws.push(candidate.item);
                    }
                }
            }
            self.shadow_opaque_draws.sort_unstable_by_key(|d| d.sort_key);
            self.shadow_alpha_mask_draws.sort_unstable_by_key(|d| d.sort_key);
        }
    }

    #[inline]
    pub fn has_active_instances(&self) -> bool {
        !self.candidates.is_empty()
    }

    fn compute_shadow_plan(world: &GameWorld, shadows_enabled: bool, scene_bounds: Option<Aabb>) -> ShadowPlan {
        if !shadows_enabled {
            return ShadowPlan::default();
        }
        let Some(bounds) = scene_bounds else {
            return ShadowPlan::default();
        };

        // 优先为首个 SpotLight 建立透视阴影（与 deferred_lighting.slang 的 shadowed_spot_index 对齐）。
        if let Some(spot) = world.spot_light_map().values().next() {
            let pos = glam::vec3(spot.pos.x, spot.pos.y, spot.pos.z);
            let raw_dir = glam::vec3(spot.dir.x, spot.dir.y, spot.dir.z);
            if pos.is_finite() && raw_dir.is_finite() && raw_dir.length_squared() > 1e-8 {
                let dir = raw_dir.normalize();
                let up = if dir.y.abs() < 0.98 { glam::Vec3::Y } else { glam::Vec3::X };
                let max_dist = bounds
                    .corners()
                    .into_iter()
                    .map(|c| (c - pos).length())
                    .fold(10.0_f32, f32::max)
                    .clamp(1.0, 500.0);
                let fov = (spot.outer_angle * 2.0).clamp(0.15, 2.75);
                let view = glam::Mat4::look_to_rh(pos, dir, up);
                let proj = glam::Mat4::perspective_rh(fov, 1.0, 0.05, max_dist + 2.0);
                let vp = proj * view;
                if vp.is_finite() {
                    return ShadowPlan {
                        enabled: true,
                        light_view_proj: vp,
                        shadowed_spot_index: 0,
                    };
                }
            }
        }

        // 无 SpotLight 时回退首个 AreaLight（如 Cornell 顶灯），使用覆盖场景包围盒的宽角透视阴影。
        if let Some(area) = world.area_light_map().values().next() {
            let center = glam::vec3(area.center.x, area.center.y, area.center.z);
            let half_u = glam::vec3(area.half_u.x, area.half_u.y, area.half_u.z);
            let half_v = glam::vec3(area.half_v.x, area.half_v.y, area.half_v.z);
            let normal_raw = half_u.cross(half_v);
            if center.is_finite() && normal_raw.is_finite() && normal_raw.length_squared() > 1e-8 {
                let dir = normal_raw.normalize();
                let up = if dir.y.abs() < 0.98 { glam::Vec3::Y } else { glam::Vec3::Z };
                let max_dist = bounds
                    .corners()
                    .into_iter()
                    .map(|c| (c - center).length())
                    .fold(10.0_f32, f32::max)
                    .clamp(1.0, 500.0);
                let eye = center - dir * 0.08;
                let view = glam::Mat4::look_to_rh(eye, dir, up);
                let proj = glam::Mat4::perspective_rh(135.0_f32.to_radians(), 1.0, 0.05, max_dist + 2.0);
                let vp = proj * view;
                if vp.is_finite() {
                    return ShadowPlan {
                        enabled: true,
                        light_view_proj: vp,
                        shadowed_spot_index: INVALID_SHADOW_LIGHT_INDEX,
                    };
                }
            }
        }

        ShadowPlan::default()
    }
}
