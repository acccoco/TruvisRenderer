//! 解析材质属性与每个槽的纹理来源，保留嵌入图片共享的编码数据。

use crate::material::{CoverageMode, MaterialClass, RawMaterialData};
use crate::material_texture::{TextureChannel, TextureFilter, TextureSampler, TextureSlot, TextureTransform, TextureWrap};
use crate::texture::{EmbeddedTextureId, RawTextureSource};
use super::GltfSceneReader;

impl GltfSceneReader {
    /// 库的数值 wrapper 没有范围校验；先验证原始参数，避免构造器的 clamp/max 掩盖错误。
    /// 这里只落实 glTF 输入域，不改变 World 材质编辑范围或现有 shader 模型。
    fn validate_material_inputs(material: &gltf::Material<'_>) -> Result<(), String> {
        let pbr = material.pbr_metallic_roughness();
        let base_color = pbr.base_color_factor();
        let emissive = material.emissive_factor();
        let transmission = material.transmission();
        let transmission_factor = transmission.as_ref().map_or(0.0, |value| value.transmission_factor());
        for (field, values) in [("baseColorFactor", base_color.as_slice()), ("emissiveFactor", emissive.as_slice())] {
            if values.iter().any(|value| !(0.0..=1.0).contains(value)) {
                return Err(format!("{field} components must be finite and within [0, 1]"));
            }
        }
        for (field, value) in [
            ("metallicFactor", pbr.metallic_factor()),
            ("roughnessFactor", pbr.roughness_factor()),
            ("transmissionFactor", transmission_factor),
        ] {
            if !(0.0..=1.0).contains(&value) {
                return Err(format!("{field} must be finite and within [0, 1]"));
            }
        }
        let strength = material.emissive_strength().unwrap_or(1.0);
        if !strength.is_finite() || strength < 0.0 {
            return Err("emissiveStrength must be finite and nonnegative".to_string());
        }
        if material.normal_texture().is_some_and(|normal| !normal.scale().is_finite()) {
            return Err("normalTexture.scale must be finite".to_string());
        }
        let ior = material.ior().unwrap_or(MaterialClass::DEFAULT_IOR);
        if transmission_factor > 0.0 && ior == 0.0 {
            // 扩展将 0 定义为特殊 Fresnel 模式；当前材质类型不能表达，不能用 max(1) 偷换含义。
            return Err("IOR zero compatibility mode is not supported".to_string());
        }
        if !ior.is_finite() || (ior != 0.0 && ior < 1.0) {
            return Err("IOR must be finite and at least 1".to_string());
        }
        // 当前 raw 类型只保留标量透射；明确诊断被忽略的可选语义。
        if transmission.is_some_and(|value| value.transmission_texture().is_some()) {
            log::warn!("glTF material {:?}: transmissionTexture ignored; retaining factor", material.index());
        }
        if transmission_factor == 0.0 && ior != MaterialClass::DEFAULT_IOR {
            log::warn!("glTF material {:?}: non-transmission IOR ignored", material.index());
        }
        // 非 MASK 模式按规范忽略 cutoff；MASK 的合法上界不限于 1。
        if material.alpha_mode() == gltf::material::AlphaMode::Mask {
            let cutoff = material.alpha_cutoff().unwrap_or(CoverageMode::DEFAULT_ALPHA_CUTOFF);
            if !cutoff.is_finite() || cutoff < 0.0 {
                return Err("alphaCutoff must be finite and nonnegative for MASK".to_string());
            }
        }
        Ok(())
    }

    /// 将 glTF 材质转为模型导入阶段的 `RawMaterialData`。
    ///
    /// 四个核心纹理槽分别保留图片来源、UV 集、变换和 sampler。
    /// 外部 URI 解码为本地路径，稍后由 `AssetImports` 根据 scene 路径定位并 canonicalize；
    /// embedded source 只携带 owned encoded bytes。
    pub(super) fn copy_material(&self, material: gltf::Material<'_>) -> Result<RawMaterialData, String> {
        let pbr = material.pbr_metallic_roughness();
        let name = material.name().map(str::to_string).unwrap_or_else(|| Self::material_fallback_name(material.index()));
        Self::validate_material_inputs(&material).map_err(|error| format!("glTF material '{name}': {error}"))?;
        let transmission = material.transmission().map(|value| value.transmission_factor()).unwrap_or(0.0);
        let ior = material.ior().unwrap_or(MaterialClass::DEFAULT_IOR);
        let mut textures: [Option<TextureSlot<RawTextureSource>>; TextureChannel::COUNT] = Default::default();
        for (channel, info) in [
            (TextureChannel::BaseColor, pbr.base_color_texture()),
            (TextureChannel::MetallicRoughness, pbr.metallic_roughness_texture()),
            (TextureChannel::Emissive, material.emissive_texture()),
        ] {
            if let Some(info) = info {
                let transform = info.texture_transform().map(|value| (TextureTransform {
                    offset: value.offset().into(), rotation: value.rotation(), scale: value.scale().into(),
                }, value.tex_coord()));
                textures[channel as usize] = Some(self.copy_texture_slot(info.texture(), info.tex_coord(), transform)?);
            }
        }
        if let Some(info) = material.normal_texture() {
            textures[TextureChannel::Normal as usize] = Some(self.copy_texture_slot(
                info.texture(), info.tex_coord(), Self::raw_texture_transform(info.extension_value("KHR_texture_transform"))?,
            )?);
        }
        Ok(RawMaterialData {
            base_color: pbr.base_color_factor().into(),
            metallic: pbr.metallic_factor(),
            roughness: pbr.roughness_factor(),
            // glTF emission 是可反射表面的独立属性，不把其变成只发光的终止材质。
            class: Self::material_class(transmission, ior),
            coverage: Self::coverage_mode(&name, material.alpha_mode(), material.alpha_cutoff())?,
            textures,
            normal_scale: material.normal_texture().map_or(1.0, |value| value.scale()),
            emissive_factor: (glam::Vec3::from_array(material.emissive_factor())
                * material.emissive_strength().unwrap_or(1.0)),
            name,
        })
    }

    /// normal 在当前 gltf crate 中通过通用扩展数据暴露，复用库的字段类型与默认值。
    fn raw_texture_transform(value: Option<&serde_json::Value>) -> Result<Option<(TextureTransform, Option<u32>)>, String> {
        value.map(|value| {
            let transform: gltf::json::extensions::texture::TextureTransform = serde_json::from_value(value.clone())
                .map_err(|error| format!("invalid KHR_texture_transform: {error}"))?;
            Ok((TextureTransform { offset: transform.offset.0.into(), rotation: transform.rotation.0,
                scale: transform.scale.0.into() }, transform.tex_coord))
        }).transpose()
    }

    fn copy_texture_slot(&self, texture: gltf::Texture<'_>, tex_coord: u32,
        transform: Option<(TextureTransform, Option<u32>)>) -> Result<TextureSlot<RawTextureSource>, String> {
        let source = self
            .texture_source(texture.source())?
            .ok_or_else(|| format!("texture {} has no image source", texture.index()))?;
        let sampler = texture.sampler();
        let (transform, override_coord) = transform.unwrap_or_default();
        let tex_coord = override_coord.unwrap_or(tex_coord);
        if tex_coord != 0 {
            return Err(format!("texture {} uses unsupported TEXCOORD_{tex_coord}; only TEXCOORD_0 is supported", texture.index()));
        }
        if !transform.is_finite() {
            return Err(format!("texture {} has non-finite transform", texture.index()));
        }
        Ok(TextureSlot {
            texture: source, transform,
            sampler: TextureSampler {
                wrap_s: Self::texture_wrap(sampler.wrap_s()), wrap_t: Self::texture_wrap(sampler.wrap_t()),
                filter: match sampler.mag_filter() {
                    Some(gltf::texture::MagFilter::Nearest) => TextureFilter::Nearest,
                    _ => TextureFilter::Linear,
                },
            },
        })
    }

    fn texture_wrap(wrap: gltf::texture::WrappingMode) -> TextureWrap {
        match wrap {
            gltf::texture::WrappingMode::Repeat => TextureWrap::Repeat,
            gltf::texture::WrappingMode::ClampToEdge => TextureWrap::Clamp,
            gltf::texture::WrappingMode::MirroredRepeat => TextureWrap::MirroredRepeat,
        }
    }

    pub(super) fn default_material() -> RawMaterialData {
        RawMaterialData {
            base_color: glam::Vec4::ONE,
            metallic: 1.0,
            roughness: 1.0,
            class: MaterialClass::Surface,
            coverage: CoverageMode::Opaque,
            textures: Default::default(),
            normal_scale: 1.0,
            emissive_factor: glam::Vec3::ZERO,
            name: "material-default".to_string(),
        }
    }

    fn texture_source(&self, image: gltf::image::Image<'_>) -> Result<Option<RawTextureSource>, String> {
        match image.source() {
            gltf::image::Source::Uri { uri, .. } if !uri.starts_with("data:") => {
                let path = Self::external_uri_path(uri)
                    .map_err(|error| format!("invalid external image URI '{uri}': {error}"))?;
                Ok(Some(RawTextureSource::ExternalPath(path)))
            }
            gltf::image::Source::Uri { mime_type, .. } => Ok(self
                .embedded_images
                .get(image.index())
                .cloned()
                .flatten()
                .map(|(bytes, embedded_mime_type)| RawTextureSource::Embedded {
                    identity: EmbeddedTextureId {
                        image_index: image.index() as u32,
                    },
                    bytes,
                    mime_type: mime_type.map(str::to_owned).or(embedded_mime_type),
                })),
            gltf::image::Source::View { mime_type, .. } => Ok(self
                .embedded_images
                .get(image.index())
                .cloned()
                .flatten()
                .map(|(bytes, embedded_mime_type)| RawTextureSource::Embedded {
                    identity: EmbeddedTextureId {
                        image_index: image.index() as u32,
                    },
                    bytes,
                    mime_type: Some(mime_type.to_owned()).or(embedded_mime_type),
                })),
        }
    }

    fn material_class(transmission_factor: f32, ior: f32) -> MaterialClass {
        if transmission_factor > 0.0 {
            return MaterialClass::transmission(1.0 - transmission_factor, ior);
        }

        MaterialClass::Surface
    }

    fn coverage_mode(name: &str, alpha_mode: gltf::material::AlphaMode, alpha_cutoff: Option<f32>) -> Result<CoverageMode, String> {
        match alpha_mode {
            gltf::material::AlphaMode::Mask => {
                // 上游已验证输入；glTF 允许 cutoff > 1，不能被通用构造器的 [0,1] clamp 改写。
                Ok(CoverageMode::AlphaMask {
                    alpha_cutoff: alpha_cutoff.unwrap_or(CoverageMode::DEFAULT_ALPHA_CUTOFF),
                })
            }
            gltf::material::AlphaMode::Blend => {
                log::warn!("glTF material '{name}': alpha BLEND downgraded to Opaque");
                Ok(CoverageMode::Opaque)
            }
            gltf::material::AlphaMode::Opaque => Ok(CoverageMode::Opaque),
        }
    }

    fn material_fallback_name(index: Option<usize>) -> String {
        index.map(|index| format!("material-{}", index)).unwrap_or_else(|| "material-default".to_string())
    }
}
