use crate::handle::TextureAssetHandle;
use crate::material_texture::{TextureChannel, TextureSlot};
use crate::texture::RawTextureSource;

/// 材质参数和通道布局。导入时引用图片来源，登记后只保存长期纹理句柄。
///
/// `class` 是 CPU -> GPU 光学类别的权威来源；`coverage` 单独表达 alpha mask 可见性。
/// `base_color.w` 只作为 `CoverageMode::AlphaMask` 的 alpha factor，与 diffuse 贴图 alpha
/// 相乘后再和 cutoff 比较。
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialData<T = TextureAssetHandle> {
    pub base_color: glam::Vec4,
    /// 金属混合权重，注册/编辑时必须在 [0,1] 内。
    pub metallic: f32,
    /// 艺术粗糙度，注册/编辑时必须在 [0,1] 内；shader 也用它选择采样分支。
    pub roughness: f32,
    pub class: MaterialClass,
    pub coverage: CoverageMode,

    pub textures: [Option<TextureSlot<T>>; TextureChannel::COUNT],
    pub normal_scale: f32,
    pub emissive_factor: glam::Vec3,
    pub name: String,
}

impl Default for MaterialData {
    fn default() -> Self {
        Self {
            base_color: glam::Vec4::ONE,
            metallic: 0.0,
            roughness: 1.0,
            class: MaterialClass::Surface,
            coverage: CoverageMode::Opaque,
            textures: Default::default(),
            normal_scale: 1.0,
            emissive_factor: glam::Vec3::ZERO,
            name: String::new(),
        }
    }
}

impl<T> MaterialData<T> {
    /// 在任何 CPU edit 提交前校验，防止 NaN 破坏相等比较与跨帧版本对账。
    pub fn validate(&self) -> Result<(), String> {
        // 资产注册与编辑入口拒绝非法 BSDF 权重/概率；RGB 保留既有 HDR 范围，不依赖导入器或 UI 校验。
        if !self.base_color.is_finite()
            || self.base_color.truncate().min_element() < 0.0
            || !(0.0..=1.0).contains(&self.base_color.w)
            || !(0.0..=1.0).contains(&self.metallic)
            || !(0.0..=1.0).contains(&self.roughness)
            || !self.normal_scale.is_finite()
            || !self.emissive_factor.is_finite()
            || self.emissive_factor.min_element() < 0.0
        {
            return Err(format!("material '{}' has invalid factors", self.name));
        }
        let opacity = self.class.opacity();
        let ior = self.class.ior();
        // 两路 emission 各自有限仍可能在 GPU 投影相加时溢出，需同时校验总和。
        let radiance = self.class.emissive_radiance();
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) || !ior.is_finite() || ior < 1.0
            || !radiance.is_finite() || radiance.min_element() < 0.0
            || !(self.emissive_factor + radiance).is_finite()
        {
            return Err(format!("material '{}' has invalid optical parameters", self.name));
        }
        // 枚举可直接构造，不能依赖便捷构造器的 clamp；cutoff > 1 合法且必须原样保留。
        let alpha_cutoff = self.coverage.alpha_cutoff();
        if !alpha_cutoff.is_finite() || alpha_cutoff < 0.0 {
            return Err(format!("material '{}' has invalid alpha cutoff", self.name));
        }
        for (channel, slot) in TextureChannel::ALL.into_iter().zip(&self.textures) {
            if slot.as_ref().is_some_and(|slot| !slot.transform.is_finite()) {
                return Err(format!("material '{}' {} has non-finite transform", self.name, channel.name()));
            }
        }
        Ok(())
    }
}

/// CPU 材质的光学类别。
///
/// `MaterialClass` 只表达命中表面后如何解释光学事件；alpha mask 可见性由
/// `CoverageMode` 单独表达。它是 CPU scene、GPU material buffer、closest-hit
/// 分类的共同语义来源，不直接决定 TLAS any-hit。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaterialClass {
    /// 普通表面。是否 delta / rough 由 shader 根据 roughness 决定。
    Surface,
    /// 透射表面。光滑界面的 `opacity` 只吸收透射能量，不转为反射；
    /// opacity 与 base color 逐界面作用，不表示按厚度计算的体积吸收。
    /// delta / rough 仍只由 roughness 决定；当前 rough BTDF 尚未实现。
    Transmission { opacity: f32, ior: f32 },
    /// 自发光表面。radiance 与 emissive factor 相加后乘 emissive 纹理，独立于 base color。
    Emissive { radiance: glam::Vec3 },
}

impl MaterialClass {
    /// glTF / 通用玻璃材质未显式指定 IOR 时的标准默认值。
    pub const DEFAULT_IOR: f32 = 1.5;

    pub fn transmission(opacity: f32, ior: f32) -> Self {
        Self::Transmission {
            opacity: opacity.clamp(0.0, 1.0),
            ior: ior.max(1.0),
        }
    }

    pub fn emissive(radiance: glam::Vec3) -> Self {
        Self::Emissive {
            radiance: radiance.max(glam::Vec3::ZERO),
        }
    }

    #[inline]
    pub fn opacity(self) -> f32 {
        match self {
            Self::Transmission { opacity, .. } => opacity,
            Self::Surface | Self::Emissive { .. } => 1.0,
        }
    }

    #[inline]
    pub fn ior(self) -> f32 {
        match self {
            Self::Transmission { ior, .. } => ior,
            Self::Surface | Self::Emissive { .. } => 1.0,
        }
    }

    #[inline]
    pub fn emissive_radiance(self) -> glam::Vec3 {
        match self {
            Self::Emissive { radiance } => radiance,
            Self::Surface | Self::Transmission { .. } => glam::Vec3::ZERO,
        }
    }

    #[inline]
    pub fn is_emissive(self) -> bool {
        matches!(self, Self::Emissive { .. })
    }
}

/// CPU 材质的表面覆盖模式。
///
/// Coverage 只决定三角形候选是否需要 alpha test。它不改变材质光学类别，因此同一个
/// `MaterialClass` 可以在 v1 中与 Opaque 或 AlphaMask 组合；TLAS any-hit 只从这里派生。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoverageMode {
    /// 普通覆盖，`base_color.w` 不参与可见性判断。
    Opaque,
    /// alpha mask 覆盖。`base_color.w * base_color_texture_alpha < alpha_cutoff` 的片元会被忽略。
    AlphaMask { alpha_cutoff: f32 },
}

impl CoverageMode {
    /// glTF alpha mask 未显式指定 cutoff 时的标准默认值。
    pub const DEFAULT_ALPHA_CUTOFF: f32 = 0.5;

    pub fn alpha_mask(alpha_cutoff: f32) -> Self {
        Self::AlphaMask {
            alpha_cutoff: alpha_cutoff.clamp(0.0, 1.0),
        }
    }

    #[inline]
    pub fn requires_any_hit(self) -> bool {
        matches!(self, Self::AlphaMask { .. })
    }

    #[inline]
    pub fn alpha_cutoff(self) -> f32 {
        match self {
            Self::AlphaMask { alpha_cutoff } => alpha_cutoff,
            Self::Opaque => 0.0,
        }
    }
}

/// 导入阶段尚未解析图片身份，参数和校验与运行时材质共用。
pub type RawMaterialData = MaterialData<RawTextureSource>;
