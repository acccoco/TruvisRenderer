//! 纯 CPU 灯光类型与编辑校验。GPU ABI 转换与上传由 render runtime 的 scene 同步负责。

use glam::Vec3;
use slotmap::SlotMap;

use super::GameWorld;
use crate::{AreaLightShape, LightHandle, LightPatch, LightTarget, SceneEditError, SceneHandleKind};

/// 纯 CPU 点光源描述（不含 GPU padding）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    pub pos: Vec3,
    pub color: Vec3,
}

/// 纯 CPU 聚光灯描述（角度单位为 radians，不含 GPU padding）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotLight {
    pub pos: Vec3,
    pub dir: Vec3,
    pub color: Vec3,
    pub inner_angle: f32,
    pub outer_angle: f32,
}

/// 纯 CPU 矩形面光源描述（世界空间半轴，不含 GPU padding）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaLight {
    pub center: Vec3,
    pub half_u: Vec3,
    pub half_v: Vec3,
    pub radiance: Vec3,
}

impl GameWorld {
    /// 修改灯光世界位置，保留灯光形状与强度。
    pub fn update_light_position(&mut self, target: LightTarget, position: Vec3) -> Result<(), SceneEditError> {
        self.update_light(target, LightPatch { position: Some(position), ..Default::default() })
    }

    /// 按带类型身份读取世界位置，不创建 transform 副本。
    pub fn light_position(&self, target: LightTarget) -> Option<Vec3> {
        match target {
            LightTarget::Point(handle) => self.all_point_lights.get(handle).map(|light| light.pos),
            LightTarget::Spot(handle) => self.all_spot_lights.get(handle).map(|light| light.pos),
            LightTarget::Area(handle) => self.all_area_lights.get(handle).map(|light| light.center),
        }
    }

    /// 返回全部 live point light。
    #[inline]
    pub fn point_light_map(&self) -> &SlotMap<LightHandle, PointLight> {
        &self.all_point_lights
    }

    /// 返回全部 live spot light。
    #[inline]
    pub fn spot_light_map(&self) -> &SlotMap<LightHandle, SpotLight> {
        &self.all_spot_lights
    }

    /// 返回全部 live area light。
    #[inline]
    pub fn area_light_map(&self) -> &SlotMap<LightHandle, AreaLight> {
        &self.all_area_lights
    }

    /// 返回 analytic light 语义版本；只表达 point/spot/area 光源快照变化。
    #[inline]
    pub fn light_revision(&self) -> u32 {
        self.light_revision
    }

    /// 0 区分默认空状态；饱和后不回退。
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
                let position = patch.position.unwrap_or(light.pos);
                let radiance = patch.radiance.unwrap_or(light.color);
                LightPatch::validate_common(position, radiance)?;
                let changed = position != light.pos || radiance != light.color;
                light.pos = position;
                light.color = radiance;
                changed
            }
            LightTarget::Spot(handle) => {
                let light = self.all_spot_lights.get_mut(handle).ok_or(stale)?;
                if patch.has_area_fields() {
                    return Err(LightPatch::invalid("unsupported spot light field"));
                }
                let position = patch.position.unwrap_or(light.pos);
                let radiance = patch.radiance.unwrap_or(light.color);
                LightPatch::validate_common(position, radiance)?;
                let direction = patch.direction.unwrap_or(light.dir);
                let inner = patch.inner_angle.unwrap_or(light.inner_angle);
                let outer = patch.outer_angle.unwrap_or(light.outer_angle);
                let direction = LightPatch::validate_spot(direction, inner, outer)?;
                let changed = position != light.pos
                    || radiance != light.color
                    || direction != light.dir
                    || inner != light.inner_angle
                    || outer != light.outer_angle;
                light.pos = position;
                light.color = radiance;
                light.dir = direction;
                light.inner_angle = inner;
                light.outer_angle = outer;
                changed
            }
            LightTarget::Area(handle) => {
                let light = self.all_area_lights.get_mut(handle).ok_or(stale)?;
                if patch.has_spot_fields() {
                    return Err(LightPatch::invalid("unsupported area light field"));
                }
                let position = patch.position.unwrap_or(light.center);
                let radiance = patch.radiance.unwrap_or(light.radiance);
                LightPatch::validate_common(position, radiance)?;
                let (u, v) = if patch.has_area_fields() {
                    let mut shape = AreaLightShape::from_axes(light.half_u, light.half_v).ok_or_else(|| {
                        LightPatch::invalid("area axes cannot be represented as rotation and dimensions")
                    })?;
                    if shape.matches_patch(patch) {
                        (light.half_u, light.half_v)
                    } else {
                        shape.apply(patch)?
                    }
                } else {
                    (light.half_u, light.half_v)
                };
                let changed = position != light.center
                    || radiance != light.radiance
                    || u != light.half_u
                    || v != light.half_v;
                light.center = position;
                light.radiance = radiance;
                light.half_u = u;
                light.half_v = v;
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
    pub fn register_point_light(&mut self, light: PointLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.pos, light.color)?;
        let handle = self.all_point_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }

    /// 向 CPU scene 添加一个 live spot light。
    pub fn register_spot_light(&mut self, mut light: SpotLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.pos, light.color)?;
        light.dir = LightPatch::validate_spot(light.dir, light.inner_angle, light.outer_angle)?;
        let handle = self.all_spot_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }

    /// 向 CPU scene 添加一个 live area light。
    pub fn register_area_light(&mut self, light: AreaLight) -> Result<LightHandle, SceneEditError> {
        LightPatch::validate_common(light.center, light.radiance)?;
        AreaLightShape::from_axes(light.half_u, light.half_v)
            .ok_or_else(|| LightPatch::invalid("area axes must describe a finite nondegenerate rectangle"))?;
        let handle = self.all_area_lights.insert(light);
        self.bump_light_revision();
        self.bump_scene_version();
        Ok(handle)
    }
}
