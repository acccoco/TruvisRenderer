//! Truvis 产品渲染器的静态模式 ID 与跨切换持久配置。

use renderer_kit::debug_image::DebugImageOption;
use truvis_render_runtime::BaseCapabilities;
use truvis_renderer_shader_binding::gpu::renderer::render_passes::raster;
use truvis_streamline_binding::dlss;

use crate::post_process::settings::SdrPostProcessSettings;

/// 支持的渲染模式静态枚举（替代运行时注册表与环境变量）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderModeId {
    #[default]
    RealtimeRt,
    Raster,
    OfflinePt,
}

impl RenderModeId {
    pub const ALL: [Self; 3] = [Self::RealtimeRt, Self::Raster, Self::OfflinePt];
    pub const ALL_NAMES: [&'static str; 3] = ["rt", "raster", "offline"];

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "rt" => Some(Self::RealtimeRt),
            "raster" => Some(Self::Raster),
            "offline" => Some(Self::OfflinePt),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RealtimeRt => "rt",
            Self::Raster => "raster",
            Self::OfflinePt => "offline",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::RealtimeRt => "Realtime Ray Tracing",
            Self::Raster => "Rasterization (Deferred PBR)",
            Self::OfflinePt => "Offline Path Tracing",
        }
    }

    pub const fn capabilities(self) -> BaseCapabilities {
        match self {
            Self::RealtimeRt => BaseCapabilities {
                gpu_scene: true,
                tlas: true,
                instance_motion_history: true,
                sky_importance_distribution: true,
            },
            Self::Raster => BaseCapabilities {
                gpu_scene: true,
                tlas: false,
                instance_motion_history: false,
                sky_importance_distribution: false,
            },
            Self::OfflinePt => BaseCapabilities {
                gpu_scene: true,
                tlas: true,
                instance_motion_history: false,
                sky_importance_distribution: true,
            },
        }
    }
}

/// 跨渲染模式切换持久保留的全部渲染参数。
#[derive(Clone, Copy, Default)]
pub struct TruvisRendererSettings {
    pub pt_common: PathTracingCommonSettings,
    pub rt: RealtimeRenderSettings,
    pub dlss: DlssOptions,
    pub raster: RasterSettings,
    pub offline: OfflineRenderSettings,
    pub post_process: SdrPostProcessSettings,
}

impl TruvisRendererSettings {
    pub fn normalize(&mut self) {
        self.rt.normalize();
        self.raster.normalize();
        self.offline.normalize();
        self.post_process.normalize();
    }
}

/// Realtime RT 与 Offline PT 共用的路径追踪采样参数。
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

/// 实时光追渲染参数。
#[derive(Clone, Copy)]
pub struct RealtimeRenderSettings {
    pub debug_channel: PathTracingDebugChannel,
    pub sharc_mode: RtSharcMode,
    pub sharc_scene_scale: f32,
}

impl Default for RealtimeRenderSettings {
    fn default() -> Self {
        Self {
            debug_channel: PathTracingDebugChannel::Final,
            sharc_mode: RtSharcMode::Off,
            sharc_scene_scale: 50.0,
        }
    }
}

impl RealtimeRenderSettings {
    pub fn normalize(&mut self) {
        if !self.sharc_scene_scale.is_finite() || self.sharc_scene_scale <= 0.0 {
            self.sharc_scene_scale = 50.0;
        }
        self.sharc_scene_scale = self.sharc_scene_scale.clamp(1.0, 500.0);
    }
}

/// SHARC world-space radiance cache 模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RtSharcMode {
    #[default]
    Off,
    Update,
    On,
}

impl RtSharcMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::Update, Self::On];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Update => "Update (no query)",
            Self::On => "On (query)",
        }
    }

    /// 必须与 `renderer/shader/abi/renderer/render_passes/realtime_rt/mod.slangi` 的 SHARC_MODE_* 一致。
    pub fn shader_mode(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Update => 1,
            Self::On => 2,
        }
    }
}

/// DLSS Super Resolution / DLAA 模式。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DlssSrMode {
    #[default]
    Off,
    Dlaa,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl DlssSrMode {
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Dlaa,
        Self::Quality,
        Self::Balanced,
        Self::Performance,
        Self::UltraPerformance,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Dlaa => "DLAA",
            Self::Quality => "Quality",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
            Self::UltraPerformance => "Ultra Performance",
        }
    }

    pub(crate) fn to_streamline_mode(self) -> dlss::DlssMode {
        match self {
            Self::Off => dlss::DlssMode::Off,
            Self::Dlaa => dlss::DlssMode::Dlaa,
            Self::Quality => dlss::DlssMode::Quality,
            Self::Balanced => dlss::DlssMode::Balanced,
            Self::Performance => dlss::DlssMode::Performance,
            Self::UltraPerformance => dlss::DlssMode::UltraPerformance,
        }
    }
}

/// 用户可修改的 DLSS SR/RR 选项。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DlssOptions {
    pub dlss_sr_mode: DlssSrMode,
    pub dlss_rr_enabled: bool,
}

impl Default for DlssOptions {
    fn default() -> Self {
        Self::NATIVE
    }
}

impl DlssOptions {
    pub(crate) const NATIVE: Self = Self {
        dlss_sr_mode: DlssSrMode::Off,
        dlss_rr_enabled: false,
    };

    #[inline]
    pub(crate) fn is_dlss_active(self) -> bool {
        self.dlss_sr_mode != DlssSrMode::Off
    }

    #[inline]
    pub(crate) fn is_rr_active(self) -> bool {
        self.dlss_sr_mode != DlssSrMode::Off && self.dlss_rr_enabled
    }
}

/// 光栅化调试通道。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RasterDebugChannel {
    #[default]
    Final,
    BaseColor,
    WorldNormal,
    Metallic,
    Roughness,
    Emissive,
    Depth,
    Shadow,
    InstanceId,
}

impl RasterDebugChannel {
    pub const ALL: [Self; 9] = [
        Self::Final,
        Self::BaseColor,
        Self::WorldNormal,
        Self::Metallic,
        Self::Roughness,
        Self::Emissive,
        Self::Depth,
        Self::Shadow,
        Self::InstanceId,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Final => "Final (Deferred PBR)",
            Self::BaseColor => "Base Color",
            Self::WorldNormal => "World Normal",
            Self::Metallic => "Metallic",
            Self::Roughness => "Roughness",
            Self::Emissive => "Emissive",
            Self::Depth => "Depth",
            Self::Shadow => "Main Shadow Factor",
            Self::InstanceId => "Instance / Submesh ID",
        }
    }

    pub const fn shader_channel(self) -> u32 {
        match self {
            Self::Final => raster::DEBUG_CHANNEL_FINAL,
            Self::BaseColor => raster::DEBUG_CHANNEL_BASE_COLOR,
            Self::WorldNormal => raster::DEBUG_CHANNEL_WORLD_NORMAL,
            Self::Metallic => raster::DEBUG_CHANNEL_METALLIC,
            Self::Roughness => raster::DEBUG_CHANNEL_ROUGHNESS,
            Self::Emissive => raster::DEBUG_CHANNEL_EMISSIVE,
            Self::Depth => raster::DEBUG_CHANNEL_DEPTH,
            Self::Shadow => raster::DEBUG_CHANNEL_SHADOW,
            Self::InstanceId => raster::DEBUG_CHANNEL_INSTANCE_ID,
        }
    }

    pub const fn is_radiance(self) -> bool {
        matches!(self, Self::Final | Self::Emissive)
    }
}

/// 光栅模式可调渲染参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterSettings {
    pub direct_lighting_enabled: bool,
    pub shadows_enabled: bool,
    pub shadow_bias: f32,
    pub ambient_ibl_scale: f32,
    pub debug_channel: RasterDebugChannel,
}

impl Default for RasterSettings {
    fn default() -> Self {
        Self {
            direct_lighting_enabled: true,
            shadows_enabled: true,
            shadow_bias: 0.0015,
            ambient_ibl_scale: 1.0,
            debug_channel: RasterDebugChannel::Final,
        }
    }
}

impl RasterSettings {
    pub fn normalize(&mut self) {
        self.shadow_bias = if self.shadow_bias.is_finite() {
            self.shadow_bias.clamp(0.00005, 0.05)
        } else {
            0.0015
        };
        self.ambient_ibl_scale = if self.ambient_ibl_scale.is_finite() {
            self.ambient_ibl_scale.clamp(0.0, 4.0)
        } else {
            1.0
        };
    }
}

/// 暴露给公用 Debug 缩略图选择器的浮点/深度目标。
pub const RASTER_DEBUG_IMAGE_OPTIONS: [DebugImageOption; 6] = [
    DebugImageOption::new("raster-hdr", "Raster HDR Output"),
    DebugImageOption::new("raster-albedo-metallic", "GBuffer Albedo + Metallic"),
    DebugImageOption::new("raster-normal-roughness", "GBuffer Normal + Roughness"),
    DebugImageOption::new("raster-emissive", "GBuffer Emissive"),
    DebugImageOption::new("raster-depth", "Raster Depth"),
    DebugImageOption::new("raster-shadow-map", "Raster Shadow Map"),
];

/// 离线路径追踪渲染参数。
#[derive(Clone, Copy)]
pub struct OfflineRenderSettings {
    pub ray_dispatch_count: u32,
    pub debug_channel: PathTracingDebugChannel,
}

impl Default for OfflineRenderSettings {
    fn default() -> Self {
        Self {
            ray_dispatch_count: Self::MIN_RAY_DISPATCH_COUNT,
            debug_channel: PathTracingDebugChannel::Final,
        }
    }
}

impl OfflineRenderSettings {
    pub const MIN_RAY_DISPATCH_COUNT: u32 = 1;
    pub const MAX_RAY_DISPATCH_COUNT: u32 = 8;

    pub fn supports_debug_channel(channel: PathTracingDebugChannel) -> bool {
        !matches!(
            channel,
            PathTracingDebugChannel::SpecularHitDistance
                | PathTracingDebugChannel::SharcHashGrid
                | PathTracingDebugChannel::SharcCache
                | PathTracingDebugChannel::SharcQueryDepth
        )
    }

    pub fn normalize(&mut self) {
        self.set_ray_dispatch_count(self.ray_dispatch_count);
        if !Self::supports_debug_channel(self.debug_channel) {
            self.debug_channel = PathTracingDebugChannel::Final;
        }
    }

    pub fn clamp_ray_dispatch_count(value: u32) -> u32 {
        value.clamp(Self::MIN_RAY_DISPATCH_COUNT, Self::MAX_RAY_DISPATCH_COUNT)
    }

    pub fn set_ray_dispatch_count(&mut self, value: u32) {
        self.ray_dispatch_count = Self::clamp_ray_dispatch_count(value);
    }

    pub fn effective_ray_dispatch_count(self) -> u32 {
        Self::clamp_ray_dispatch_count(self.ray_dispatch_count)
    }

    pub(crate) fn accum_signature(self, common_settings: &PathTracingCommonSettings) -> OfflineSettingsAccumSignature {
        OfflineSettingsAccumSignature {
            debug_channel: self.debug_channel,
            sky_sampling_mode: common_settings.sky_sampling_mode,
            analytic_nee_enabled: common_settings.analytic_nee_enabled,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OfflineSettingsAccumSignature {
    debug_channel: PathTracingDebugChannel,
    sky_sampling_mode: SkySamplingMode,
    analytic_nee_enabled: bool,
}
