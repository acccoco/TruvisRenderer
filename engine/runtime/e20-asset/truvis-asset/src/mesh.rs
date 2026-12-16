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
/// `MeshData` 是资产登记与 GPU 上传之间的 mesh 边界格式：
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

#[cfg(test)]
mod tests {
    use super::MeshData;

    #[test]
    fn rejects_mesh_without_submeshes() {
        let mesh = MeshData { name: "test-mesh".to_string(), submeshes: Vec::new() };
        assert!(mesh.validate().is_err());
    }
}
