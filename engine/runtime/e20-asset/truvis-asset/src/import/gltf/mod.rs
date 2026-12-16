//! glTF scene 导入任务。
//!
//! 本模块运行在 asset 后台线程中，职责只到“从 glTF 文件复制出 owned CPU 数据”。
//! 它不分配 asset handle、不创建 GPU resource，也不把 glTF crate 的借用对象传出任务。
//! `AssetImports` 在 RenderThread 解析 `ImportedModel` 中的局部引用，登记模板和共享资产。

mod geometry;
mod material;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use gltf::buffer;

use crate::mesh::MeshData;
use crate::prefab::{ImportedModel, Node, NodeId, RawBinding, RootSet};

/// glTF scene 的只读复制器。
///
/// Reader 拥有 document、buffer 和 embedded image encoded bytes，只在本后台任务内
/// 借用 glTF 对象读取 primitive、material 和 node tree。所有输出都立即复制到 Rust owned
/// Vec/String/PathBuf/Arc，确保任务结束后不会留下 glTF crate 内部借用。
pub(super) struct GltfSceneReader {
    document: gltf::Document,
    buffers: Vec<buffer::Data>,
    source_path: PathBuf,
    model_name: String,
    embedded_images: Vec<Option<(Arc<[u8]>, Option<String>)>>,
}

impl GltfSceneReader {
    /// 加载一个 glTF / GLB 文件并复制成 `ImportedModel`。
    ///
    /// 只导入 buffer，不在 model task 中解码 image。外部 URI 保留为路径，GLB bufferView
    /// 和 data URI 复制 encoded bytes，后续由独立 texture task 异步解码。
    pub(super) fn load_path(path: &Path) -> Result<ImportedModel, String> {
        if !path.exists() {
            return Err(format!("glTF scene file does not exist: {:?}", path));
        }

        let gltf = gltf::Gltf::open(path).map_err(|err| err.to_string())?;
        let document = gltf.document;
        Self::validate_version(&document)?;
        Self::validate_extensions(&document)?;
        let roots = Self::validate_node_hierarchy(&document)?;
        let buffers = Self::load_buffers(&document, path, gltf.blob)?;
        // 仅复制实际受支持槽引用的内嵌图片；未消费的输入字段不产生图片资源。
        let mut used_images = std::collections::HashSet::new();
        for material in document.materials() {
            let pbr = material.pbr_metallic_roughness();
            for info in [pbr.base_color_texture(), pbr.metallic_roughness_texture(), material.emissive_texture()]
                .into_iter()
                .flatten()
            {
                used_images.insert(info.texture().source().index());
            }
            if let Some(info) = material.normal_texture() {
                used_images.insert(info.texture().source().index());
            }
        }
        let embedded_images = document
            .images()
            .map(|image| {
                if used_images.contains(&image.index()) {
                    Self::embedded_image_bytes(image, &buffers)
                } else {
                    Ok(None)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let reader = Self {
            document,
            buffers,
            source_path: path.to_path_buf(),
            model_name: Self::model_name(path),
            embedded_images,
        };

        // 降级不豁免输入完整性：忽略的动画、skin 和 morph accessor 也必须有合法字节范围与有限数值。
        for accessor in reader.document.accessors() {
            let strided = accessor.view().is_some_and(|view| view.stride().is_some());
            reader.validate_geometry_accessor(&accessor, strided)?;
        }
        for animation in reader.document.animations() {
            log::warn!("glTF animation {} ignored; importing existing node transforms", animation.index());
        }
        reader.copy_scene(roots)
    }

    /// GLB header 只约束容器；JSON 版本必须在读取外部资源前满足本 Reader 的能力。
    fn validate_version(document: &gltf::Document) -> Result<(), String> {
        let asset = &document.as_json().asset;
        let version = Self::parse_version(&asset.version)?;
        if version.0 != 2 {
            return Err(format!("unsupported glTF asset version '{}': expected major 2", asset.version));
        }
        if let Some(minimum) = &asset.min_version {
            let minimum_version = Self::parse_version(minimum)?;
            if minimum_version > version {
                return Err(format!("glTF minVersion '{minimum}' exceeds asset version '{}'", asset.version));
            }
            if minimum_version != (2, 0) {
                return Err(format!("unsupported glTF minVersion '{minimum}': reader supports 2.0"));
            }
        }
        // 同 major 的 minor 更新允许增加可忽略字段；没有更高 minVersion 时不直接拒绝。
        Ok(())
    }

    fn parse_version(value: &str) -> Result<(u64, u64), String> {
        let (major, minor) = value
            .split_once('.')
            .filter(|(major, minor)| {
                !major.is_empty()
                    && !minor.is_empty()
                    && major.bytes().all(|ch| ch.is_ascii_digit())
                    && minor.bytes().all(|ch| ch.is_ascii_digit())
            })
            .ok_or_else(|| format!("invalid glTF version '{value}': expected major.minor"))?;
        let major = major.parse().map_err(|_| format!("glTF major version is out of range: '{value}'"))?;
        let minor = minor.parse().map_err(|_| format!("glTF minor version is out of range: '{value}'"))?;
        Ok((major, minor))
    }

    /// 库能解析扩展不代表 Reader 已消费；必需声明必须有本地导入入口。
    /// 这里只检查声明，具体材质字段与渲染语义仍由相应转换和消费者约束。
    fn validate_extensions(document: &gltf::Document) -> Result<(), String> {
        let mut used = std::collections::HashSet::new();
        for extension in document.extensions_used() {
            if !used.insert(extension) {
                return Err(format!("duplicate glTF extensionsUsed entry '{extension}'"));
            }
        }
        let mut required = std::collections::HashSet::new();
        for extension in document.extensions_required() {
            if !required.insert(extension) {
                return Err(format!("duplicate glTF extensionsRequired entry '{extension}'"));
            }
            if !used.contains(extension) {
                return Err(format!("required glTF extension '{extension}' is missing from extensionsUsed"));
            }
            if !matches!(
                extension,
                "KHR_texture_transform"
                    | "KHR_materials_transmission"
                    | "KHR_materials_ior"
                    | "KHR_materials_emissive_strength"
            ) {
                return Err(format!("required glTF extension '{extension}' has no Reader import path"));
            }
        }
        Ok(())
    }

    /// glTF 的 node 是互不相交的树；JSON 引用有效不等于无环、单父或合法 scene root。
    /// 在资源 IO 前遍历整个声明森林，连未被当前 scene 引用的循环也必须拒绝。
    fn validate_node_hierarchy(document: &gltf::Document) -> Result<Vec<NodeId>, String> {
        let nodes = &document.as_json().nodes;
        let mut has_parent = vec![false; nodes.len()];
        for (parent, node) in nodes.iter().enumerate() {
            for child in node.children.as_deref().unwrap_or_default() {
                if std::mem::replace(&mut has_parent[child.value()], true) {
                    return Err(format!("glTF node {} has repeated or multiple parents (including {parent})", child.value()));
                }
            }
        }
        let mut pending = has_parent.iter().enumerate().filter_map(|(index, &parent)| (!parent).then_some(index)).collect::<Vec<_>>();
        let mut visited = 0;
        while let Some(index) = pending.pop() {
            visited += 1;
            pending.extend(nodes[index].children.as_deref().unwrap_or_default().iter().map(|child| child.value()));
        }
        if visited != nodes.len() {
            return Err("glTF node hierarchy contains a cycle".to_string());
        }
        for scene in document.scenes() {
            let mut roots = std::collections::HashSet::new();
            for node in scene.nodes() {
                if has_parent[node.index()] || !roots.insert(node.index()) {
                    return Err(format!("glTF scene {} has non-root or repeated node {}", scene.index(), node.index()));
                }
            }
        }
        Ok(has_parent.into_iter().enumerate().filter_map(|(i, parent)| (!parent).then_some(NodeId(i))).collect())
    }

    /// 校验原始长度后只保留声明范围，不能把补齐字节当作输入数据。
    /// gltf::import_buffers 会先补齐到 4 字节再比较长度，不适合这里的完整性检查。
    fn load_buffers(
        document: &gltf::Document,
        scene_path: &Path,
        mut blob: Option<Vec<u8>>,
    ) -> Result<Vec<buffer::Data>, String> {
        for view in document.views() {
            let end = view.offset().checked_add(view.length());
            if view.length() == 0 || end.is_none_or(|end| end > view.buffer().length()) {
                return Err(format!(
                    "bufferView {} exceeds declared buffer {} range",
                    view.index(),
                    view.buffer().index()
                ));
            }
        }

        document
            .buffers()
            .map(|buffer| {
                let mut bytes = match buffer.source() {
                    buffer::Source::Bin => blob.take().ok_or_else(|| "missing GLB BIN chunk".to_string())?,
                    buffer::Source::Uri(uri) if uri.starts_with("data:") => Self::data_uri_bytes(uri)?.0,
                    buffer::Source::Uri(uri) => {
                        let path =
                            scene_path.parent().unwrap_or_else(|| Path::new("")).join(Self::external_uri_path(uri)?);
                        std::fs::read(&path).map_err(|error| {
                            format!("failed to read buffer {} at '{}': {error}", buffer.index(), path.display())
                        })?
                    }
                };
                if buffer.length() == 0 || bytes.len() < buffer.length() {
                    return Err(format!(
                        "buffer {} has {} bytes, expected at least {} nonzero bytes",
                        buffer.index(),
                        bytes.len(),
                        buffer.length()
                    ));
                }
                // 文件额外数据与 GLB 对齐 padding 合法，但不属于该 buffer 的访问范围。
                bytes.truncate(buffer.length());
                Ok(buffer::Data(bytes))
            })
            .collect()
    }

    /// 将本地资源 URI 解码为路径；不把远程 scheme、query 或 fragment 当作文件名。
    fn external_uri_path(uri: &str) -> Result<PathBuf, String> {
        if uri.contains(['?', '#']) {
            return Err(format!("unsupported query or fragment in external URI '{uri}'"));
        }
        let file_path = uri.strip_prefix("file://").or_else(|| uri.strip_prefix("file:"));
        let encoded = file_path.unwrap_or(uri);
        let decoded = String::from_utf8(Self::percent_decode(encoded)?)
            .map_err(|error| format!("external URI is not UTF-8: {error}"))?;
        if decoded.is_empty() || decoded.contains('\0') {
            return Err("external URI must name a nonempty path without NUL".to_string());
        }
        let path = PathBuf::from(decoded);
        if file_path.is_some() && !path.is_absolute() {
            return Err("file URI must contain an absolute local path".to_string());
        }
        if file_path.is_none() && uri.contains(':') && !path.is_absolute() {
            return Err(format!("unsupported external URI scheme: '{uri}'"));
        }
        Ok(path)
    }

    /// data URI 先按 URI 语法解码，再处理末尾的 base64 标志；两步各执行一次。
    fn data_uri_bytes(uri: &str) -> Result<(Vec<u8>, Option<String>), String> {
        let (metadata, encoded) = uri
            .strip_prefix("data:")
            .and_then(|uri| uri.split_once(','))
            .ok_or_else(|| "invalid data URI".to_string())?;
        let mut parts = metadata.split(';');
        let mime_type = parts.next().filter(|mime| !mime.is_empty()).map(str::to_owned);
        let mut is_base64 = false;
        for part in parts {
            if is_base64 {
                return Err("base64 must be the final data URI flag".to_string());
            }
            is_base64 = part.eq_ignore_ascii_case("base64");
        }
        // 常见 base64 文本没有转义，直接借用，避免为大型 buffer 再复制一份编码文本。
        let bytes = if encoded.contains('%') {
            Cow::Owned(Self::percent_decode(encoded)?)
        } else {
            Cow::Borrowed(encoded.as_bytes())
        };
        let bytes = if is_base64 {
            base64::engine::general_purpose::STANDARD
                .decode(bytes.as_ref())
                .map_err(|error| format!("invalid base64 data URI: {error}"))?
        } else {
            bytes.into_owned()
        };
        Ok((bytes, mime_type))
    }

    /// 生成 scene 级默认名称。
    fn model_name(source_path: &Path) -> String {
        source_path.file_name().and_then(|name| name.to_str()).unwrap_or("scene").to_string()
    }

    /// 保留全部节点和 scene。primitive 顺序同时决定 BLAS geometry 与材质槽顺序。
    fn copy_scene(&self, roots: Vec<NodeId>) -> Result<ImportedModel, String> {
        let mut materials = self.document.materials().map(|m| self.copy_material(m)).collect::<Result<Vec<_>, _>>()?;
        let mut default_material = None;
        let mut meshes = Vec::new();
        let mut bindings = Vec::new();
        for mesh in self.document.meshes() {
            let name =
                mesh.name().map(str::to_owned).unwrap_or_else(|| format!("{}-mesh{}", self.model_name, mesh.index()));
            let mut submeshes = Vec::new();
            let mut material_indices = Vec::new();
            for primitive in mesh.primitives() {
                let index = primitive.material().index().unwrap_or_else(|| {
                    *default_material.get_or_insert_with(|| {
                        materials.push(Self::default_material());
                        materials.len() - 1
                    })
                });
                material_indices.push(index as u32);
                submeshes.push(self.copy_submesh(&primitive, format!("{name}-prim{}", primitive.index()))?);
            }
            bindings.push(RawBinding {
                mesh_index: mesh.index() as u32,
                material_indices,
            });
            meshes.push(MeshData { name, submeshes });
        }

        let mut nodes = Vec::new();
        for node in self.document.nodes() {
            if node.skin().is_some() {
                log::warn!("glTF node {}: skin deformation ignored", node.index());
            }
            let mesh = if let Some(mesh) = node.mesh() {
                Self::validate_static_mesh(&node, &mesh)?;
                Some(bindings[mesh.index()].clone())
            } else {
                None
            };
            nodes.push(Node {
                name: node.name().map(str::to_owned).unwrap_or_else(|| format!("node-{}", node.index())),
                local_transform: self.node_local_transform(&node)?,
                children: node.children().map(|n| NodeId(n.index())).collect(),
                mesh,
            });
        }
        let mut scenes: Vec<_> = self
            .document
            .scenes()
            .map(|scene| RootSet {
                name: scene.name().map(str::to_owned),
                roots: scene.nodes().map(|node| NodeId(node.index())).collect(),
            })
            .collect();
        if scenes.is_empty() {
            scenes.push(RootSet { name: None, roots });
        }
        Ok(ImportedModel {
            source_path: self.source_path.clone(),
            meshes,
            materials,
            nodes,
            scenes,
            default_scene: self.document.default_scene().map(|scene| scene.index()),
        })
    }

    fn embedded_image_bytes(
        image: gltf::image::Image<'_>,
        buffers: &[buffer::Data],
    ) -> Result<Option<(Arc<[u8]>, Option<String>)>, String> {
        match image.source() {
            gltf::image::Source::View { view, mime_type } => {
                let data = buffers
                    .get(view.buffer().index())
                    .ok_or_else(|| format!("embedded image references missing buffer {}", view.buffer().index()))?;
                let start = view.offset();
                let end = start.saturating_add(view.length());
                let bytes = data.0.get(start..end).ok_or_else(|| "embedded image bufferView is out of range".to_string())?;
                Ok(Some((Arc::from(bytes), Some(mime_type.to_owned()))))
            }
            gltf::image::Source::Uri { uri, mime_type } if uri.starts_with("data:") => {
                let (bytes, uri_mime_type) = Self::data_uri_bytes(uri)
                    .map_err(|error| format!("invalid embedded image data URI: {error}"))?;
                Ok(Some((Arc::from(bytes), mime_type.map(str::to_owned).or(uri_mime_type))))
            }
            gltf::image::Source::Uri { .. } => Ok(None),
        }
    }

    fn percent_decode(value: &str) -> Result<Vec<u8>, String> {
        let bytes = value.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] != b'%' {
                decoded.push(bytes[index]);
                index += 1;
                continue;
            }
            if index + 2 >= bytes.len() {
                return Err("incomplete percent escape".to_string());
            }
            let high = bytes[index + 1] as char;
            let low = bytes[index + 2] as char;
            let value = high
                .to_digit(16)
                .and_then(|high| low.to_digit(16).map(|low| (high << 4) | low))
                .ok_or_else(|| "invalid percent escape".to_string())?;
            decoded.push(value as u8);
            index += 3;
        }
        Ok(decoded)
    }

    /// 局部 matrix 必须可表示为 TRS；该条件不适用于 parent * local 后的 world matrix。
    /// 这里只检查格式约束，不依赖上层 World 的编辑器分解，也不重组输入 matrix。
    fn node_local_transform(&self, node: &gltf::Node<'_>) -> Result<glam::Mat4, String> {
        let raw = &self.document.as_json().nodes[node.index()];
        if raw.matrix.is_some() && (raw.translation.is_some() || raw.rotation.is_some() || raw.scale.is_some()) {
            return Err(format!("glTF node {} mixes matrix and TRS", node.index()));
        }
        let matrix = match node.transform() {
            gltf::scene::Transform::Matrix { matrix } => glam::Mat4::from_cols_array_2d(&matrix),
            gltf::scene::Transform::Decomposed { translation, rotation, scale } => {
                let rotation = glam::Quat::from_array(rotation);
                if !rotation.is_normalized() {
                    return Err(format!("glTF node {} rotation must be a unit quaternion", node.index()));
                }
                glam::Mat4::from_scale_rotation_translation(scale.into(), rotation, translation.into())
            }
        };
        if !matrix.is_finite() || matrix.row(3) != glam::Vec4::W {
            return Err(format!("glTF node {} local transform must be finite and affine", node.index()));
        }
        if raw.matrix.is_some() {
            // 正交列可以分解为旋转与有符号缩放；零列合法，不必为奇异 group 猜测旋转轴。
            let axes = [matrix.x_axis, matrix.y_axis, matrix.z_axis]
                .map(|axis| axis.truncate().as_dvec3().normalize_or_zero());
            if axes[0].dot(axes[1]).abs() > 1e-5
                || axes[0].dot(axes[2]).abs() > 1e-5
                || axes[1].dot(axes[2]).abs() > 1e-5
            {
                return Err(format!("glTF node {} local matrix contains shear", node.index()));
            }
        }
        Ok(matrix)
    }

    /// 当前 ImportedModel 只表达静态基础网格；node weights 优先于 mesh defaults。
    /// 不求值 morph；权重长度和有限性仍是结构约束。
    fn validate_static_mesh(node: &gltf::Node<'_>, mesh: &gltf::Mesh<'_>) -> Result<(), String> {
        let target_count = mesh.primitives().next().map_or(0, |primitive| primitive.morph_targets().len());
        if mesh.primitives().any(|primitive| primitive.morph_targets().len() != target_count) {
            return Err(format!("glTF mesh {} primitives have different morph target counts", mesh.index()));
        }
        if target_count != 0 {
            log::warn!("glTF node {}: morph deformation ignored; using base mesh", node.index());
        }
        if let Some(weights) = node.weights().or_else(|| mesh.weights()) {
            if weights.len() != target_count || weights.iter().any(|weight| !weight.is_finite()) {
                return Err(format!("glTF node {} has invalid morph weights", node.index()));
            }

        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::GltfSceneReader;

    #[test]
    fn percent_decodes_non_base64_data_uri_payload() {
        assert_eq!(GltfSceneReader::percent_decode("PNG%00%FF"), Ok(vec![b'P', b'N', b'G', 0, 255]));
    }
}
