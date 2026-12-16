use std::path::PathBuf;
use std::sync::Arc;

use slotmap::new_key_type;

use ash::vk;

new_key_type! {
    /// 纹理资产的长期身份。CPU 解码和 GPU binding 各自有独立的就绪状态。
    pub struct TextureAssetHandle;

    /// Mesh 资产的长期身份。GPU 几何与 BLAS 完成后才能用于实例渲染。
    pub struct MeshAssetHandle;

    /// 材质资产的长期身份。由资源 owner 解析成 shader 可见材质表中的 slot。
    pub struct MaterialAssetHandle;

    /// CPU 模板身份，只在加载、查询和放入 World 时使用。
    pub struct PrefabAssetHandle;

    /// 仅用于把解码结果交还给发起请求的纹理记录。
    pub struct TextureLoadHandle;

    /// 仅标识一次后台模型导入，由 `AssetImports` 关联到 Prefab。
    pub struct SceneLoadHandle;
}

/// RGBA8 图片的输入解释。颜色空间来自纹理用途，不能从文件名或图片 metadata 猜测。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureColorSpace {
    Linear,
    Srgb,
}

/// 一次 texture CPU decode task 的输入描述。
///
/// `AssetSystem` 按来源和颜色空间查重，首次请求才派发解码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextureLoadDesc {
    File { path: PathBuf, color_space: TextureColorSpace },
    Embedded {
        identity: EmbeddedTextureId,
        bytes: Arc<[u8]>,
        mime_type: Option<String>,
        color_space: TextureColorSpace,
    },
}

impl TextureLoadDesc {
    pub fn color_space(&self) -> TextureColorSpace {
        match self {
            Self::File { color_space, .. } | Self::Embedded { color_space, .. } => *color_space,
        }
    }

    /// 返回不包含像素 payload 的诊断文本，避免把 embedded bytes 写入日志。
    pub fn source_label(&self) -> String {
        match self {
            Self::File { path, color_space } => format!("file:{},color_space:{color_space:?}", path.display()),
            Self::Embedded {
                identity,
                mime_type,
                bytes,
                color_space,
            } => format!(
                "embedded:image={},mime={},bytes={},color_space:{color_space:?}",
                identity.image_index,
                mime_type.as_deref().unwrap_or("unknown"),
                bytes.len()
            ),
        }
    }
}

/// embedded image 在一个 scene document 内的稳定身份。
///
/// 跨 scene 的去重由 `AssetSystem` 额外组合 canonical scene path；这里不对
/// encoded bytes 做内容哈希，也不承担全局 asset database 的职责。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EmbeddedTextureId {
    pub image_index: u32,
}

/// 一次 scene / prefab CPU import task 的输入描述。
///
/// 这是一次性 loader 请求的参数，不表示长期 scene database key，也不参与 scene 去重。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneLoadDesc {
    pub path: std::path::PathBuf,
}

/// 解码后的纹理 CPU 像素。
///
/// 两种 payload 都固定为四通道。`Arc` 使 render-side image upload 与异步天空
/// distribution builder 可以共享同一份 32--128 MiB HDR 数据，避免为了跨线程再复制。
#[derive(Debug, Clone)]
pub enum TexturePixels {
    /// 普通图片的原始 RGBA8 数值；采样格式由引用它的用途决定。
    Rgba8 { pixels: Arc<[u8]>, color_space: TextureColorSpace },
    /// HDR/EXR 的 RGBA16F 像素；每个 `u16` 保存 IEEE-754 binary16 bit pattern。
    Rgba16Float(Arc<[u16]>),
}

/// 解码后的纹理 CPU 数据。
///
/// `LoadResult::Texture` 只交付一次，`AssetSystem` 在 Ready 记录中保留像素。
/// GPU 上传和天空分布构建共享这些数据。Vulkan format 从 `TexturePixels` 推导。
#[derive(Debug, Clone)]
pub struct TextureData {
    pixels: TexturePixels,
    extent: vk::Extent3D,
}

impl TextureData {
    /// 创建并校验 upload-ready texture payload。
    ///
    /// extent 必须是非空 2D image，`pixels` 严格包含 `width * height * 4` 个通道元素。校验集中在
    /// asset 边界，后续 staging upload 和 sky distribution 可以依赖该不变量。
    /// 这里只校验形状，不规范化 F16 数值，也不验证设备尺寸限制；解码规范化由 loader 完成。
    pub fn new(pixels: TexturePixels, extent: vk::Extent3D) -> Result<Self, String> {
        if extent.width == 0 || extent.height == 0 || extent.depth != 1 {
            return Err(format!("texture extent must be a non-empty 2D image: {extent:?}"));
        }
        let texel_count = (extent.width as usize)
            .checked_mul(extent.height as usize)
            .ok_or_else(|| format!("texture extent overflows usize: {extent:?}"))?;
        let expected_channel_count =
            texel_count.checked_mul(4).ok_or_else(|| format!("texture channel count overflows usize: {extent:?}"))?;
        let actual_channel_count = match &pixels {
            TexturePixels::Rgba8 { pixels, .. } => pixels.len(),
            TexturePixels::Rgba16Float(pixels) => pixels.len(),
        };
        if actual_channel_count != expected_channel_count {
            return Err(format!(
                "texture pixel count mismatch: extent={extent:?}, expected_channels={expected_channel_count}, actual_channels={actual_channel_count}"
            ));
        }

        Ok(Self { pixels, extent })
    }

    #[inline]
    pub fn format(&self) -> vk::Format {
        match &self.pixels {
            TexturePixels::Rgba8 { color_space: TextureColorSpace::Linear, .. } => vk::Format::R8G8B8A8_UNORM,
            TexturePixels::Rgba8 { color_space: TextureColorSpace::Srgb, .. } => vk::Format::R8G8B8A8_SRGB,
            TexturePixels::Rgba16Float(_) => vk::Format::R16G16B16A16_SFLOAT,
        }
    }

    /// 返回 staging upload 使用的原始字节视图。
    ///
    /// `Rgba16Float` 已保存为 native-endian `u16` bit pattern；Vulkan staging copy
    /// 只关心原始 bytes，因此这里使用 bytemuck 的安全 slice cast，不产生新分配。
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.pixels {
            TexturePixels::Rgba8 { pixels, .. } => pixels,
            TexturePixels::Rgba16Float(pixels) => bytemuck::cast_slice(pixels),
        }
    }

    #[inline]
    pub fn extent(&self) -> vk::Extent3D {
        self.extent
    }

    #[inline]
    pub fn texel_count(&self) -> usize {
        self.extent.width as usize * self.extent.height as usize
    }

    /// 按 texel 索引读取线性 RGB。
    ///
    /// sRGB RGBA8 先按 RGB transfer function 解码，Alpha 不参与；HDR/EXR 则从
    /// binary16 恢复 scene-linear 数值。该接口只服务亮度分布构建。
    pub fn linear_rgb(&self, index: usize) -> [f32; 3] {
        assert!(index < self.texel_count(), "texture texel index out of bounds");
        let channel = index * 4;
        match &self.pixels {
            TexturePixels::Rgba8 { pixels, color_space } => [pixels[channel], pixels[channel + 1], pixels[channel + 2]]
                .map(|byte| {
                    let value = byte as f32 / 255.0;
                    match color_space {
                        TextureColorSpace::Linear => value,
                        TextureColorSpace::Srgb if value <= 0.04045 => value / 12.92,
                        TextureColorSpace::Srgb => ((value + 0.055) / 1.055).powf(2.4),
                    }
                }),
            TexturePixels::Rgba16Float(pixels) => [
                half::f16::from_bits(pixels[channel]).to_f32(),
                half::f16::from_bits(pixels[channel + 1]).to_f32(),
                half::f16::from_bits(pixels[channel + 2]).to_f32(),
            ],
        }
    }
}

/// upload-ready 的 CPU submesh 数据。
///
/// 数据已经从导入库的临时内存复制到 Rust owned buffer。asset 层在这里停止，
/// 后续的 vertex/index buffer 创建、BLAS geometry 构建和 GPU ready 状态由
/// `GpuMeshStore` 维护。一个 submesh 是 scene / GPU scene / ray tracing 中
/// 最小的完整几何单元，对应 BLAS 内的一条 geometry。
///
/// 调用方应保持顶点属性数组长度一致，`indices` 使用 `u32` 索引。asset 层不在
/// 注册时重建或修复几何拓扑。
#[derive(Debug, Clone, PartialEq)]
pub struct SubmeshData {
    pub positions: Vec<glam::Vec3>,
    pub normals: Vec<glam::Vec3>,
    /// XYZW 保留切线方向和 bitangent handedness；零向量表示需要从所选 UV 重建。
    pub tangents: Vec<glam::Vec4>,
    /// 唯一一套 UV，与 positions 等长，左上原点。
    pub tex_coords: Vec<glam::Vec2>,
    pub indices: Vec<u32>,
    pub name: String,
}

impl SubmeshData {
    /// 导入和 CPU 注册共用 GPU 上传前置条件；失败时不得上传不完整属性或越界索引。
    pub fn validate(&self) -> Result<(), String> {
        self.validate_input(false)
    }

    /// 导入器允许有限的非单位法线和零法线，但不能用修复掩盖损坏的属性或拓扑。
    /// f64 计算覆盖有限 f32 的长度和叉积；零法线取首个相邻有效面的方向，保留索引与绕序。
    /// Assimp 三角化后可能混入共线或重合的面。验证输入后原地压紧索引，
    /// 仅剔除精确零面积面，保留细小三角形及原绕序。全部退化仍由末尾校验拒绝。
    pub(crate) fn normalize_imported_frame(&mut self, discard_degenerate_faces: bool) -> Result<(), String> {
        self.validate_input(true)?;
        let repaired = self.normals.iter().filter(|n| !n.is_normalized()).count();
        for normal in &mut self.normals {
            if *normal != glam::Vec3::ZERO {
                *normal = normal.as_dvec3().normalize().as_vec3();
            }
        }
        let (triangles, _) = self.indices.as_chunks_mut::<3>();
        let mut valid = 0;
        for index in 0..triangles.len() {
            let tri = triangles[index];
            let p = tri.map(|i| self.positions[i as usize].as_dvec3());
            let cross = (p[1] - p[0]).cross(p[2] - p[0]);
            if cross == glam::DVec3::ZERO {
                if discard_degenerate_faces {
                    continue;
                }
                return Err(format!("submesh '{}' contains a degenerate triangle", self.name));
            }
            if valid != index {
                triangles[valid] = tri;
            }
            valid += 1;
            for index in tri {
                if self.normals[index as usize] == glam::Vec3::ZERO {
                    self.normals[index as usize] = cross.normalize().as_vec3();
                }
            }
        }
        if valid < triangles.len() {
            log::warn!("submesh '{}': discarded {} zero-area triangles", self.name, triangles.len() - valid);
            self.indices.truncate(valid * 3);
        }
        for tangent in &mut self.tangents {
            if tangent.w == 0.0 || tangent.truncate() == glam::Vec3::ZERO {
                *tangent = glam::Vec4::ZERO;
            } else if !tangent.truncate().is_normalized() {
                return Err(format!("submesh '{}' tangent direction must be unit length", self.name));
            } else {
                tangent.w = tangent.w.signum();
            }
        }
        self.validate()?;
        if repaired != 0 {
            log::warn!("submesh '{}': normalized/fell back {} normals", self.name, repaired);
        }
        Ok(())
    }

    fn validate_input(&self, allow_zero_normals: bool) -> Result<(), String> {
        let count = self.positions.len();
        let reason = if count == 0 {
            Some("has no vertices")
        } else if count > u32::MAX as usize
        {
            Some("exceeds GPU uint vertex/UV addressing range")
        } else if self.normals.len() != count || self.tangents.len() != count
            || self.tex_coords.len() != count
        {
            Some("has mismatched vertex attribute counts")
        } else if self.positions.iter().any(|p| !p.is_finite())
            || self.normals.iter().any(|n| !n.is_finite() || (!allow_zero_normals && n.length_squared() <= f32::EPSILON))
            || self.tangents.iter().any(|t| !t.is_finite())
            || self.tex_coords.iter().any(|uv| !uv.is_finite())
        {
            Some("has non-finite attributes or zero normals")
        } else if self.indices.is_empty() || !self.indices.len().is_multiple_of(3) {
            Some("must contain triangle indices")
        } else if self.indices.iter().any(|&vertex| vertex as usize >= count) {
            Some("has out-of-range vertex indices")
        } else {
            None
        };
        reason.map_or(Ok(()), |reason| Err(format!("submesh '{}' {}", self.name, reason)))
    }
}

/// upload-ready 的 CPU mesh 数据。
///
/// `MeshData` 是 资产登记与 GPU 上传之间的 mesh 边界格式：
/// mesh 本身对应一个 BLAS，内部每个 `SubmeshData` 对应 BLAS 中的一条 geometry。
/// instance 只能引用一个 mesh，并且它的 material 列表必须与这里的 submesh 顺序一一对齐。
#[derive(Debug, Clone, PartialEq)]
pub struct MeshData {
    pub name: String,
    pub submeshes: Vec<SubmeshData>,
}

impl MeshData {
    /// 校验 CPU 数据能完整写入固定的顶点布局；空 mesh 无法构建 BLAS。
    pub fn validate(&self) -> Result<(), String> {
        if self.submeshes.is_empty() {
            return Err(format!("mesh '{}' has no submeshes", self.name));
        }
        for submesh in &self.submeshes {
            submesh.validate()?;
        }
        Ok(())
    }

    /// 把现有单几何导入路径显式包装成单 submesh mesh。
    ///
    /// 该 helper 只用于保持 importer / procedural mesh 当前“一份几何就是一个 mesh”的策略；
    /// 长期 scene 语义仍以 `submeshes` 为准，不能再把 `MeshData` 本身当成几何体。
    pub fn from_single_submesh(submesh: SubmeshData) -> Self {
        Self {
            name: submesh.name.clone(),
            submeshes: vec![submesh],
        }
    }

    #[inline]
    pub fn submesh_count(&self) -> usize {
        self.submeshes.len()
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
pub type RawMaterialData = crate::material::MaterialData<RawTextureSource>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTextureSource {
    ExternalPath(PathBuf),
    Embedded {
        identity: EmbeddedTextureId,
        bytes: Arc<[u8]>,
        mime_type: Option<String>,
    },
}

/// 只表示 CPU 状态。失败保留首次错误，GPU 的发布与退役由 Store 独立管理。
#[derive(Debug)]
pub enum LoadState<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> LoadState<T> {
    pub fn data(&self) -> Option<&T> {
        if let Self::Ready(data) = self { Some(data) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::MeshData;

    #[test]
    fn rejects_mesh_without_submeshes() {
        let mesh = MeshData { name: "test-mesh".to_string(), submeshes: Vec::new() };
        assert!(mesh.validate().is_err());
    }
}
