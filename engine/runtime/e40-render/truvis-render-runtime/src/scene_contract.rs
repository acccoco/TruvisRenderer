//! 渲染模式与引擎底座共享的基础契约类型。

/// 渲染模式向引擎底座声明的可选场景基础设施需求。
///
/// 底座按声明动态创建/销毁对应服务；未声明的服务不分配显存，也不在 prepare 阶段消耗 CPU/GPU。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BaseCapabilities {
    /// 维护稳定 InstanceSlot、AnalyticLightTable 与 per-FIF GpuScene buffer。
    pub gpu_scene: bool,
    /// 为已绑定 Mesh 构建 BLAS 并按 FIF 维护 SceneTlas；开启时自动蕴含 gpu_scene。
    pub tlas: bool,
    /// 跨帧追踪实例 prev_model 运动历史，在主视图实际提交后推进。
    pub instance_motion_history: bool,
    /// 在后台线程为当前 HDRI 天空贴图构建并上传 Alias 重要性采样表（最高 128 MiB）。
    pub sky_importance_distribution: bool,
}

impl BaseCapabilities {
    pub const NONE: Self = Self {
        gpu_scene: false,
        tlas: false,
        instance_motion_history: false,
        sky_importance_distribution: false,
    };

    /// 归一化依赖约束，确保不会出现“无 GpuScene 却开启 TLAS 或运动历史”的非法组合。
    #[inline]
    pub const fn normalized(mut self) -> Self {
        if self.tlas {
            self.gpu_scene = true;
        }
        if !self.gpu_scene {
            self.instance_motion_history = false;
        }
        self
    }
}

/// runtime prepare 阶段读取的渲染视图快照。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderView {
    pub view: glam::Mat4,
    pub projection: glam::Mat4,
    pub inv_view: glam::Mat4,
    pub inv_projection: glam::Mat4,
    pub position_ws: glam::Vec3,
    pub forward_ws: glam::Vec3,
}

impl RenderView {
    pub fn new(view: glam::Mat4, projection: glam::Mat4, position_ws: glam::Vec3, forward_ws: glam::Vec3) -> Self {
        Self {
            view,
            projection,
            inv_view: view.inverse(),
            inv_projection: projection.inverse(),
            position_ws,
            forward_ws,
        }
    }

    pub fn accum_signature(&self) -> RenderViewAccumSignature {
        RenderViewAccumSignature {
            view: self.view,
            projection: self.projection,
            position_ws: self.position_ws,
            forward_ws: self.forward_ws,
        }
    }
}

/// 累积渲染用于判断历史结果是否仍然可复用的视图签名。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderViewAccumSignature {
    pub view: glam::Mat4,
    pub projection: glam::Mat4,
    pub position_ws: glam::Vec3,
    pub forward_ws: glam::Vec3,
}

/// 累积渲染用于判断场景语义是否仍然稳定的版本签名。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderSceneAccumSignature {
    pub tlas_revision: u64,
    pub analytic_light_version: u32,
    pub sky_distribution_version: u32,
    pub sky_revision: u64,
    pub appearance_revision: u64,
}
