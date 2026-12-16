use std::path::PathBuf;
use std::sync::Arc;

use ash::vk;

/// RGBA8 图片的输入解释。颜色空间来自纹理用途，不能从文件名或图片 metadata 猜测。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureColorSpace {
    Linear,
    Srgb,
}

/// embedded image 在一个 scene document 内的稳定身份。
///
/// 跨 scene 的去重由 `AssetSystem` 额外组合 canonical scene path；这里不对
/// encoded bytes 做内容哈希，也不承担全局 asset database 的职责。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EmbeddedTextureId {
    pub image_index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawTextureSource {
    ExternalPath(PathBuf),
    Embedded {
        identity: EmbeddedTextureId,
        bytes: Arc<[u8]>,
        mime_type: Option<String>,
    },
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
