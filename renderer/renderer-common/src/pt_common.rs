//! Realtime RT 与 Offline PT 共用的路径追踪语义参数与调试通道枚举。

/// 路径追踪共用的采样参数（只影响采样策略，不进入公用后处理或光栅模式）。
#[derive(Clone, Copy)]
pub struct PathTracingCommonSettings {
    pub sky_sampling_mode: SkySamplingMode,
    pub analytic_nee_enabled: bool,
}

impl Default for PathTracingCommonSettings {
    fn default() -> Self {
        Self {
            sky_sampling_mode: SkySamplingMode::Importance,
            analytic_nee_enabled: true,
        }
    }
}

/// HDRI / sky 直接光采样模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkySamplingMode {
    Uniform,
    Importance,
}

impl SkySamplingMode {
    pub const ALL: [Self; 2] = [Self::Importance, Self::Uniform];

    pub fn label(self) -> &'static str {
        match self {
            Self::Uniform => "uniform",
            Self::Importance => "importance",
        }
    }

    pub fn shader_mode(self) -> u32 {
        match self {
            Self::Uniform => 0,
            Self::Importance => 1,
        }
    }
}

/// 路径追踪支持的调试通道。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathTracingDebugChannel {
    Final,
    ForwardNormal,
    GameWorldNormal,
    ObjectNormal,
    BaseColor,
    NeeHdri,
    Emission,
    BrdfHdri,
    NeeBounce0,
    NeeBounce1,
    NeeAnalytic,
    MaterialType,
    DeltaMask,
    SpecularHitDistance,
    SharcHashGrid,
    SharcCache,
    SharcQueryDepth,
}

impl PathTracingDebugChannel {
    /// 辐射度通道共用显示变换；仅 Final 更新自动测光。
    pub fn is_radiance(self) -> bool {
        matches!(
            self,
            Self::Final
                | Self::NeeHdri
                | Self::Emission
                | Self::BrdfHdri
                | Self::NeeBounce0
                | Self::NeeBounce1
                | Self::NeeAnalytic
                | Self::SharcCache
        )
    }

    pub const ALL: [Self; 17] = [
        Self::Final,
        Self::ForwardNormal,
        Self::GameWorldNormal,
        Self::ObjectNormal,
        Self::BaseColor,
        Self::NeeHdri,
        Self::Emission,
        Self::BrdfHdri,
        Self::NeeBounce0,
        Self::NeeBounce1,
        Self::NeeAnalytic,
        Self::MaterialType,
        Self::DeltaMask,
        Self::SpecularHitDistance,
        Self::SharcHashGrid,
        Self::SharcCache,
        Self::SharcQueryDepth,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Final => "final",
            Self::ForwardNormal => "forward normal",
            Self::GameWorldNormal => "world normal",
            Self::ObjectNormal => "object normal",
            Self::BaseColor => "base color",
            Self::NeeHdri => "from NEE HDRI",
            Self::Emission => "from emission",
            Self::BrdfHdri => "from BRDF HDRI",
            Self::NeeBounce0 => "NEE bounce 0",
            Self::NeeBounce1 => "NEE bounce 1",
            Self::NeeAnalytic => "from NEE analytic",
            Self::MaterialType => "material type",
            Self::DeltaMask => "delta mask",
            Self::SpecularHitDistance => "specular hit distance",
            Self::SharcHashGrid => "SHARC hash grid",
            Self::SharcCache => "SHARC cache radiance",
            Self::SharcQueryDepth => "SHARC query depth",
        }
    }

    pub fn shader_channel(self) -> u32 {
        match self {
            Self::Final => 0,
            Self::ForwardNormal => 1,
            Self::GameWorldNormal => 10,
            Self::ObjectNormal => 11,
            Self::BaseColor => 2,
            Self::NeeHdri => 4,
            Self::Emission => 5,
            Self::BrdfHdri => 6,
            Self::NeeBounce0 => 7,
            Self::NeeBounce1 => 8,
            Self::NeeAnalytic => 9,
            Self::MaterialType => 16,
            Self::DeltaMask => 17,
            Self::SpecularHitDistance => 18,
            Self::SharcHashGrid => 19,
            Self::SharcCache => 20,
            Self::SharcQueryDepth => 21,
        }
    }
}
