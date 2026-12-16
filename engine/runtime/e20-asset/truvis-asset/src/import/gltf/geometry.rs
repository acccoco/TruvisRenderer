//! 先验证 accessor 的范围、步长与内容，再生成最终 Submesh。

use super::GltfSceneReader;
use crate::mesh::SubmeshData;

impl GltfSceneReader {
    /// 只校验本 Reader 消费的几何布局；库的 JSON validation 不保证 typed iterator 可安全读取。
    /// 在分配顶点数组前拒绝错误类型、数量和字节范围，不能把损坏的属性当成缺失属性补齐。
    fn validate_primitive_accessors(&self, primitive: &gltf::Primitive<'_>) -> Result<(), String> {
        use gltf::accessor::{DataType, Dimensions};

        let position =
            primitive.get(&gltf::Semantic::Positions).ok_or_else(|| "missing POSITION attribute".to_string())?;
        for (semantic, accessor) in primitive.attributes() {
            let valid = match semantic {
                gltf::Semantic::Positions | gltf::Semantic::Normals => {
                    accessor.dimensions() == Dimensions::Vec3
                        && accessor.data_type() == DataType::F32
                        && !accessor.normalized()
                }
                gltf::Semantic::Tangents => {
                    accessor.dimensions() == Dimensions::Vec4
                        && accessor.data_type() == DataType::F32
                        && !accessor.normalized()
                }
                gltf::Semantic::TexCoords(_) => {
                    accessor.dimensions() == Dimensions::Vec2
                        && match accessor.data_type() {
                            DataType::F32 => !accessor.normalized(),
                            DataType::U8 | DataType::U16 => accessor.normalized(),
                            _ => false,
                        }
                }
                _ => true,
            };
            if !valid || accessor.count() != position.count() {
                return Err(format!("accessor {} has invalid {semantic:?} type or vertex count", accessor.index()));
            }
            self.validate_geometry_accessor(&accessor, true)?;
        }
        for target in primitive.morph_targets() {
            for accessor in [target.positions(), target.normals(), target.tangents()].into_iter().flatten() {
                if accessor.count() != position.count() || accessor.dimensions() != Dimensions::Vec3
                    || accessor.data_type() != DataType::F32 || accessor.normalized() {
                    return Err(format!("accessor {} has invalid morph layout", accessor.index()));
                }
                self.validate_geometry_accessor(&accessor, true)?;
            }
        }
        if let Some(accessor) = primitive.indices() {
            if accessor.dimensions() != Dimensions::Scalar
                || accessor.normalized()
                || !matches!(accessor.data_type(), DataType::U8 | DataType::U16 | DataType::U32)
            {
                return Err(format!("accessor {} has invalid index type", accessor.index()));
            }
            self.validate_geometry_accessor(&accessor, false)?;
        }
        Ok(())
    }

    /// dense 和 sparse 共用已加载 buffer 的边界。稀疏覆盖仍交给库完成，不复制一套解码器。
    pub(super) fn validate_geometry_accessor(&self, accessor: &gltf::Accessor<'_>, vertex: bool) -> Result<(), String> {
        let count = accessor.count();
        // 顶点寻址和库 SparseIter 的游标都是 u32；先限制声明，避免分配后才发现不可表示。
        if count == 0 || count > u32::MAX as usize {
            return Err(format!("accessor {} count is outside 1..=u32::MAX", accessor.index()));
        }
        let size = accessor.size();
        let component_size = accessor.data_type().size();
        if let Some(view) = accessor.view() {
            let stride = view.stride().unwrap_or(size);
            if let Some(declared) = view.stride() {
                if !vertex || !(4..=252).contains(&declared) || declared % 4 != 0 {
                    return Err(format!("accessor {} has invalid byteStride", accessor.index()));
                }
            }
            if vertex && (accessor.offset() % 4 != 0 || stride % 4 != 0) {
                return Err(format!("accessor {} vertex elements are not 4-byte aligned", accessor.index()));
            }
            Self::accessor_range(&view, accessor.offset(), count, stride, size, component_size)?;
            if accessor.data_type() == gltf::accessor::DataType::F32 {
                self.validate_finite_accessor(&view, accessor.offset(), count, stride, size)?;
            }
        } else if self.document.as_json().accessors[accessor.index()].byte_offset.is_some() {
            return Err(format!("accessor {} has byteOffset without bufferView", accessor.index()));
        }
        if let Some(sparse) = accessor.sparse() {
            if sparse.count() == 0 || sparse.count() > count {
                return Err(format!("accessor {} has invalid sparse count", accessor.index()));
            }
            let indices = sparse.indices();
            let values = sparse.values();
            let index_view = indices.view();
            let value_view = values.view();
            for view in [&index_view, &value_view] {
                if view.stride().is_some() || view.target().is_some() {
                    return Err(format!("accessor {} sparse views must not have stride or target", accessor.index()));
                }
            }
            let index_size = indices.index_type().size();
            let range = Self::accessor_range(
                &index_view,
                indices.offset(),
                sparse.count(),
                index_size,
                index_size,
                index_size,
            )?;
            Self::accessor_range(&value_view, values.offset(), sparse.count(), size, size, component_size)?;
            if accessor.data_type() == gltf::accessor::DataType::F32 {
                self.validate_finite_accessor(&value_view, values.offset(), sparse.count(), size, size)?;
            }
            // load_buffers 已证明整个 view 位于真实 buffer 内；range 则保证访问器位于 view 内。
            let data = &self.buffers[index_view.buffer().index()].0;
            let mut previous = None;
            for encoded in
                data[index_view.offset() + range.start..index_view.offset() + range.end].chunks_exact(index_size)
            {
                let mut bytes = [0; 4];
                bytes[..index_size].copy_from_slice(encoded);
                let index = u32::from_le_bytes(bytes);
                if index as usize >= count || previous.is_some_and(|previous| index <= previous) {
                    return Err(format!(
                        "accessor {} sparse indices must increase strictly and stay below count",
                        accessor.index()
                    ));
                }
                previous = Some(index);
            }
        }
        Ok(())
    }

    /// 调用方已证明范围；逐元素跳过 interleaved padding，只检查实际浮点分量。
    fn validate_finite_accessor(&self, view: &gltf::buffer::View<'_>, offset: usize,
        count: usize, stride: usize, size: usize) -> Result<(), String> {
        let bytes = &self.buffers[view.buffer().index()].0;
        for index in 0..count {
            let start = view.offset() + offset + index * stride;
            for component in bytes[start..start + size].chunks_exact(4) {
                if !f32::from_le_bytes(component.try_into().expect("4-byte component")).is_finite() {
                    return Err(format!("bufferView {} contains non-finite accessor data", view.index()));
                }
            }
        }
        Ok(())
    }

    /// 在调用库的 unchecked 范围算术前，证明每个元素完整位于 view 内。
    fn accessor_range(
        view: &gltf::buffer::View<'_>,
        offset: usize,
        count: usize,
        stride: usize,
        size: usize,
        component_size: usize,
    ) -> Result<std::ops::Range<usize>, String> {
        let end = count
            .checked_sub(1)
            .and_then(|last| last.checked_mul(stride))
            .and_then(|span| span.checked_add(size))
            .and_then(|span| offset.checked_add(span));
        if stride < size
            || stride % component_size != 0
            || offset % component_size != 0
            || view.offset() % component_size != 0
            || end.is_none_or(|end| end > view.length())
        {
            return Err(format!("accessor range is invalid for bufferView {}", view.index()));
        }
        Ok(offset..end.expect("已检查范围终点"))
    }

    /// 复制一个 primitive 的 CPU mesh 数据。
    ///
    /// 当前 render-side mesh manager 要求 position / normal / tangent / uv 数组长度一致且
    /// index count 为 3 的倍数。缺少 NORMAL 时按 glTF 规则生成 flat normals，
    /// 并同步展开共享顶点的全部属性；零切线交给现有 shader 按 normal UV 重建。
    pub(super) fn copy_submesh(&self, primitive: &gltf::Primitive<'_>, name: String) -> Result<SubmeshData, String> {
        if primitive.mode() != gltf::mesh::Mode::Triangles {
            return Err(format!("glTF primitive '{}' is not triangle list", name));
        }
        if primitive.attributes().any(|(semantic, _)| matches!(semantic, gltf::Semantic::Colors(_))) {
            log::warn!("glTF primitive '{name}': vertex colors ignored");
        }
        self.validate_primitive_accessors(primitive).map_err(|error| format!("glTF primitive '{name}': {error}"))?;

        let reader = primitive.reader(|buffer| self.buffers.get(buffer.index()).map(|data| data.0.as_slice()));
        let positions = reader
            .read_positions()
            .ok_or_else(|| format!("glTF primitive '{}' is missing POSITION attribute", name))?
            .map(|pos| glam::Vec3::new(pos[0], pos[1], pos[2]))
            .collect::<Vec<_>>();

        let vertex_count = positions.len();
        if vertex_count == 0 {
            return Err(format!("glTF primitive '{}' has no vertices", name));
        }

        let unreadable = |attribute| format!("glTF primitive '{name}' cannot read declared {attribute}");
        let indices = if let Some(accessor) = primitive.indices() {
            let indices = reader.read_indices().ok_or_else(|| unreadable("indices"))?.into_u32().collect::<Vec<_>>();
            // glTF 禁止原 component type 的 restart 值；转为 u32 后不能丢失这个来源约束。
            let restart = match accessor.data_type() {
                gltf::accessor::DataType::U8 => u8::MAX as u32,
                gltf::accessor::DataType::U16 => u16::MAX as u32,
                _ => u32::MAX,
            };
            if indices.contains(&restart) {
                return Err(format!("glTF primitive '{name}' indices contain a primitive restart value"));
            }
            indices
        } else {
            (0..vertex_count as u32).collect::<Vec<_>>()
        };
        let has_normals = primitive.get(&gltf::Semantic::Normals).is_some();
        let normals = if has_normals {
            reader.read_normals().ok_or_else(|| unreadable("NORMAL"))?.map(glam::Vec3::from_array).collect()
        } else {
            // 临时法线只用于复用 SubmeshData 的输入校验；发布前必须替换为逐面法线。
            vec![glam::Vec3::Y; vertex_count]
        };
        let tangents = if has_normals && primitive.get(&gltf::Semantic::Tangents).is_some() {
            reader.read_tangents().ok_or_else(|| unreadable("TANGENT"))?.map(glam::Vec4::from_array).collect()
        } else {
            vec![glam::Vec4::ZERO; vertex_count]
        };
        let tex_coords = if primitive.get(&gltf::Semantic::TexCoords(0)).is_some() {
            reader.read_tex_coords(0).ok_or_else(|| unreadable("TEXCOORD_0"))?
                .into_f32().map(glam::Vec2::from_array).collect()
        } else {
            vec![glam::Vec2::ZERO; vertex_count]
        };
        let mut submesh = SubmeshData {
            positions,
            normals,
            tangents,
            tex_coords,
            indices,
            name,
        };
        submesh.normalize_imported_frame(false)?;
        if !has_normals {
            Self::generate_flat_normals(&mut submesh)?;
            submesh.validate()?;
        }
        Ok(submesh)
    }

    /// 输入须已通过 SubmeshData::validate；glTF 缺失 NORMAL 时不能按共享顶点平滑。
    /// 展开后每个角点只属于一个面，三角形顺序/绕序与 UV 对应关系保持，已有切线必须丢弃。
    fn generate_flat_normals(submesh: &mut SubmeshData) -> Result<(), String> {
        let count = submesh.indices.len();
        if count > u32::MAX as usize {
            return Err(format!("submesh '{}' flat expansion exceeds GPU uint vertex addressing range", submesh.name));
        }
        let mut normals = Vec::with_capacity(count);
        for tri in submesh.indices.chunks_exact(3) {
            // f64 覆盖所有有限 f32 坐标的差与叉积，避免合法小面被固定面积阈值抹去或大面溢出。
            let p0 = submesh.positions[tri[0] as usize].as_dvec3();
            let p1 = submesh.positions[tri[1] as usize].as_dvec3();
            let p2 = submesh.positions[tri[2] as usize].as_dvec3();
            let cross = (p1 - p0).cross(p2 - p0);
            // normalize_imported_frame 已拒绝零面积面；这里仅改变 flat shading 的顶点布局。
            let normal = cross.normalize().as_vec3();
            normals.extend([normal; 3]);
        }
        submesh.positions = submesh.indices.iter().map(|&index| submesh.positions[index as usize]).collect();
        submesh.tex_coords = submesh.indices.iter().map(|&index| submesh.tex_coords[index as usize]).collect();
        submesh.normals = normals;
        submesh.tangents = vec![glam::Vec4::ZERO; count];
        submesh.indices = (0..count as u32).collect();
        Ok(())
    }
}
