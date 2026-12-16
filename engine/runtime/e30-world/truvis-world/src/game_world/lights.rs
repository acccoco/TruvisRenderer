//! 灯光编辑在提交前校验完整候选值，并独立记录灯光版本。

use slotmap::SlotMap;

use truvis_shader_binding::gpu;

use super::GameWorld;
use crate::{AreaLightShape, LightHandle, LightPatch, LightTarget, SceneEditError, SceneHandleKind};

impl GameWorld {
    /// 修改灯光世界位置，保留灯光形状与强度。
    pub fn update_light_position(&mut self, target: LightTarget, position: glam::Vec3) -> Result<(), SceneEditError> {
        self.update_light(target, LightPatch { position: Some(position), ..Default::default() })
    }

    /// 按带类型身份读取世界位置，不创建 transform 副本。
    pub fn light_position(&self, target: LightTarget) -> Option<glam::Vec3> {
        match target {
            LightTarget::Point(handle) => self.all_point_lights.get(handle).map(|light| light.pos.into()),
            LightTarget::Spot(handle) => self.all_spot_lights.get(handle).map(|light| light.pos.into()),
            LightTarget::Area(handle) => self.all_area_lights.get(handle).map(|light| light.center.into()),
        }
    }

    /// 返回全部 live point light。
    #[inline]
    pub fn point_light_map(&self) -> &SlotMap<LightHandle, gpu::engine::light::PointLight> {
        &self.all_point_lights
    }

    /// 返回全部 live spot light。
    #[inline]
    pub fn spot_light_map(&self) -> &SlotMap<LightHandle, gpu::engine::light::SpotLight> {
        &self.all_spot_lights
    }

    /// 返回全部 live area light。
    #[inline]
    pub fn area_light_map(&self) -> &SlotMap<LightHandle, gpu::engine::light::AreaLight> {
        &self.all_area_lights
    }

    /// 返回 analytic light 语义版本；只表达 point/spot/area 光源快照变化。
    #[inline]
    pub fn light_revision(&self) -> u32 {
        self.light_revision
    }

    /// 0 区分默认空状态；饱和后不回退，但容量耗尽时无法继续区分编辑。
    fn bump_light_revision(&mut self) {
        self.light_revision = self.light_revision.saturating_add(1).max(1);
    }

    /// 候选参数完整校验后一次提交；Gizmo 和 Inspector 共用版本推进，不覆盖未编辑字段。
    pub fn update_light(&mut self, target: LightTarget, patch: LightPatch) -> Result<(), SceneEditError> {
        let stale = SceneEditError::StaleHandle {
            kind: SceneHandleKind::Light,
        };
        let changed = match target {
            LightTarget::Point(handle) => {
                let light = self.all_point_lights.get_mut(handle).ok_or(stale)?;
                if patch.has_spot_fields() || patch.has_area_fields() {
                    return Err(LightPatch::invalid("unsupported point light field"));
                }
                let position = patch.position.unwrap_or(light.pos.into());
                let radiance = patch.radiance.unwrap_or(light.color.into());
                LightPatch::validate_common(position, radiance)?;
                let changed = position != light.pos.into() || radiance != light.color.into();
                light.pos = position.into();
                light.color = radiance.into();
                changed
            }
            LightTarget::Spot(handle) => {
                let light = self.all_spot_lights.get_mut(handle).ok_or(stale)?;
                if patch.has_area_fields() {
                    return Err(LightPatch::invalid("unsupported spot light field"));
                }
                let position = patch.position.unwrap_or(light.pos.into());
                let radiance = patch.radiance.unwrap_or(light.color.into());
                LightPatch::validate_common(position, radiance)?;
                let direction = patch.direction.unwrap_or(light.dir.into());
                let inner = patch.inner_angle.unwrap_or(light.inner_angle);
                let outer = patch.outer_angle.unwrap_or(light.outer_angle);
                let direction = LightPatch::validate_spot(direction, inner, outer)?;
                let changed = position != light.pos.into() ||
                    radiance != light.color.into() ||
                    direction != light.dir.into() ||
                    inner != light.inner_angle ||
                    outer != light.outer_angle;
                light.pos = position.into();
                light.color = radiance.into();
                light.dir = direction.into();
                light.inner_angle = inner;
                light.outer_angle = outer;
                changed
            }
            LightTarget::Area(handle) => {
                let light = self.all_area_lights.get_mut(handle).ok_or(stale)?;
                if patch.has_spot_fields() {
                    return Err(LightPatch::invalid("unsupported area light field"));
                }
                let position = patch.position.unwrap_or(light.center.into());
                let radiance = patch.radiance.unwrap_or(light.radiance.into());
                LightPatch::validate_common(position, radiance)?;
                let (u, v) = if patch.has_area_fields() {
                    let mut shape =
                        AreaLightShape::from_axes(light.half_u.into(), light.half_v.into()).ok_or_else(|| {
                            LightPatch::invalid("area axes cannot be represented as rotation and dimensions")
                        })?;
                    if shape.matches_patch(patch) {
                        (light.half_u.into(), light.half_v.into())
                    } else {
                        shape.apply(patch)?
                    }
                } else {
                    (light.half_u.into(), light.half_v.into())
                };
                let changed = position != light.center.into() ||
                    radiance != light.radiance.into() ||
                    u != light.half_u.into() ||
                    v != light.half_v.into();
                light.center = position.into();
                light.radiance = radiance.into();
                light.half_u = u.into();
                light.half_v = v.into();
                changed
            }
        };
        if changed {
            self.bump_light_revision();
            self.bump_scene_version();
        }
        Ok(())
    }

    /// 向 CPU scene 添加一个 live point light。
    ///
    /// 光源使用 shader binding 中的共享布局类型，但这里仍只负责 CPU 侧生命周期；GPU buffer
    /// 更新由 render runtime 的 scene 同步流程处理。
    pub fn register_point_light(&mut self, light: gpu::engine::light::PointLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.pos.into(), light.color.into())?;
        let handle = self.all_point_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }

    /// 向 CPU scene 添加一个 live spot light。
    ///
    /// spot light 在 realtime RT 中表示半径固定为 0.005 m 的 sphere emitter，并额外带 cone
    /// falloff；角度单位为 radians，注册与编辑共用方向归一化和锥角校验。
    pub fn register_spot_light(&mut self, mut light: gpu::engine::light::SpotLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.pos.into(), light.color.into())?;
        light.dir = LightPatch::validate_spot(light.dir.into(), light.inner_angle, light.outer_angle)?.into();
        let handle = self.all_spot_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }

    /// 向 CPU scene 添加一个 live area light。
    ///
    /// area light 使用 world-space 半轴描述矩形；复用编辑投影检查其可表示性，保留原轴。
    /// 这里不缓存法线或面积，几何派生仍归 render-side/shader 所有。
    pub fn register_area_light(&mut self, light: gpu::engine::light::AreaLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.center.into(), light.radiance.into())?;
        AreaLightShape::from_axes(light.half_u.into(), light.half_v.into())
            .ok_or_else(|| LightPatch::invalid("area axes must describe a finite nondegenerate rectangle"))?;
        let handle = self.all_area_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }
}
