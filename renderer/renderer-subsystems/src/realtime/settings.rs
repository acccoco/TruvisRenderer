//! 实时渲染参数、调试输出及启动时的环境变量解析。

use std::env;

use crate::shared::PathTracingDebugChannel;

/// Realtime 渲染子系统自有配置。
///
/// 这些选项只影响 Renderer-owned RT pass 和后处理调试输出，不进入 engine runtime-owned render state。
#[derive(Clone, Copy)]
pub struct RealtimeRenderSettings
{
    /// 当前 RT 调试输出通道。
    ///
    /// 这是 RT 主流程的 pass-local 配置，不影响 engine runtime 的 target 尺寸、DLSS history
    /// 或全局 per-frame UBO，因此不放入 engine runtime-owned render state。
    pub debug_channel: PathTracingDebugChannel,
    /// Primary visible surface ReSTIR DI 模式。
    ///
    /// 这是 realtime 渲染子系统私有的 temporal lighting 开关；默认 Off，确保现有 unified NEE
    /// 路径可直接回退。reservoir history 不进入 DLSS state，也不读取 DLSS output。
    pub restir_di_mode: RtRestirDiMode,
    /// SHARC world-space radiance cache 模式。
    ///
    /// 默认 Off；`Update` 只维护，`On` 允许后续 bounce 命中后终止路径。
    pub sharc_mode: RtSharcMode,
    /// SHARC scene scale，控制 voxel 物理尺寸。值越大 voxel 越小、越精细但命中率越低。
    ///
    /// 必须有限且为正；改变粒度后在下一次维护前清空旧缓存。
    pub sharc_scene_scale: f32,
}

impl Default for RealtimeRenderSettings
{
    fn default() -> Self
    {
        Self {
            debug_channel: PathTracingDebugChannel::Final,
            restir_di_mode: RtRestirDiMode::initial_mode_from_env(),
            sharc_mode: RtSharcMode::initial_mode_from_env(),
            sharc_scene_scale: 50.0,
        }
    }
}

/// SHARC world-space radiance cache 模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RtSharcMode
{
    /// 完全不维护缓存，与现有路径一致。
    #[default]
    Off,
    /// 维护缓存（Update + Resolve），但不查询：画面应与 Off 完全一致（路线图第八阶段）。
    Update,
    /// 维护并查询：后续 bounce 命中缓存时提前终止路径（路线图第九阶段）。
    On,
}

impl RtSharcMode
{
    pub const ALL: [Self; 3] = [Self::Off, Self::Update, Self::On];

    pub fn label(self) -> &'static str
    {
        match self {
            Self::Off => "Off",
            Self::Update => "Update (no query)",
            Self::On => "On (query)",
        }
    }

    /// 必须与 `renderer/shader/abi/realtime_rt/mod.slangi` 的 SHARC_MODE_* 保持一致。
    pub fn shader_mode(self) -> u32
    {
        match self {
            Self::Off => 0,
            Self::Update => 1,
            Self::On => 2,
        }
    }

    fn from_config_value(value: &str) -> Option<Self>
    {
        let normalized = value.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        match normalized.as_str() {
            "off" => Some(Self::Off),
            "update" | "updateonly" => Some(Self::Update),
            "on" | "query" => Some(Self::On),
            _ => None,
        }
    }

    fn initial_mode_from_env() -> Self
    {
        const ENV_NAME: &str = "TRUVIS_SHARC_MODE";
        let Ok(value) = env::var(ENV_NAME) else {
            return Self::Off;
        };

        match Self::from_config_value(&value) {
            Some(mode) => {
                log::info!("Initial SHARC mode from {ENV_NAME}={value}: {mode:?}");
                mode
            }
            None => {
                log::warn!("Ignoring unsupported {ENV_NAME} value: {value}");
                Self::Off
            }
        }
    }
}

/// Primary visible surface ReSTIR DI 模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RtRestirDiMode
{
    /// 完全保留当前 unified NEE 路径。
    #[default]
    Off,
    /// 只生成 initial reservoir，并在 final shade 阶段重新做 visibility。
    InitialOnly,
    /// 在 initial 基础上加入上一帧 reservoir temporal reuse。
    Temporal,
    /// temporal 后追加邻域 reservoir spatial reuse。
    TemporalSpatial,
}

impl RtRestirDiMode
{
    pub const ALL: [Self; 4] = [Self::Off, Self::InitialOnly, Self::Temporal, Self::TemporalSpatial];

    pub fn label(self) -> &'static str
    {
        match self {
            Self::Off => "Off",
            Self::InitialOnly => "InitialOnly",
            Self::Temporal => "Temporal",
            Self::TemporalSpatial => "TemporalSpatial",
        }
    }

    pub fn shader_mode(self) -> u32
    {
        match self {
            Self::Off => 0,
            Self::InitialOnly => 1,
            Self::Temporal => 2,
            Self::TemporalSpatial => 3,
        }
    }

    pub fn is_enabled(self) -> bool
    {
        self != Self::Off
    }

    fn from_config_value(value: &str) -> Option<Self>
    {
        let normalized = value.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        match normalized.as_str() {
            "off" => Some(Self::Off),
            "initialonly" | "initial" => Some(Self::InitialOnly),
            "temporal" => Some(Self::Temporal),
            "temporalspatial" | "spatial" => Some(Self::TemporalSpatial),
            _ => None,
        }
    }

    fn initial_mode_from_env() -> Self
    {
        const ENV_NAME: &str = "TRUVIS_RESTIR_DI_MODE";
        let Ok(value) = env::var(ENV_NAME) else {
            return Self::Off;
        };

        match Self::from_config_value(&value) {
            Some(mode) => {
                log::info!("Initial ReSTIR DI mode from {ENV_NAME}={value}: {mode:?}");
                mode
            }
            None => {
                log::warn!("Ignoring unsupported {ENV_NAME} value: {value}");
                Self::Off
            }
        }
    }
}
