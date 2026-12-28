use ash::vk;

use crate::frame_label::FrameLabel;

/// 影响离线 progressive accumulation 是否可以继续复用历史结果的场景签名。
///
/// 这里只暴露版本号，不暴露具体 GPU scene owner。调用方可以把它和相机、离线设置组合，
/// 在 scene/light/material/sky 语义变化时清空 reference 累计结果。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderSceneAccumSignature {
    /// TLAS revision 覆盖 instance 集合、几何引用和 transform 变化。
    pub tlas_revision: u64,
    /// analytic light 列表或参数变化会改变 direct lighting sample。
    pub analytic_light_version: u32,
    /// sky 分布版本覆盖 HDRI importance table 与 fallback/真实贴图切换。
    pub sky_distribution_version: u32,
    /// CPU 环境启用、亮度与纹理引用的语义版本，独立于采样分布发布。
    pub sky_revision: u64,
    /// active instance 使用的 material/transform 投影变化版本。
    pub appearance_revision: u64,
}

/// Render pass 访问底座 GPU scene 的最小只读契约。
///
/// 具体光栅绘制列表由光栅渲染模式自有的 `RasterRenderWorld` 维护，底座不再提供 `draw_raster`。
pub trait RenderSceneView {
    fn tlas_handle(&self, frame_label: FrameLabel) -> Option<vk::AccelerationStructureKHR>;

    fn accum_signature(&self, frame_label: FrameLabel) -> RenderSceneAccumSignature;

    /// prepare 已确定的当前 FIF 环境倍率；关闭时为零。
    fn sky_brightness(&self, frame_label: FrameLabel) -> f32;
}
