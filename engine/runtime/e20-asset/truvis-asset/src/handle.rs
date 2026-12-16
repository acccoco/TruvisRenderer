use slotmap::new_key_type;

new_key_type! {
    /// 纹理资产的长期身份。CPU 解码和 GPU binding 各自有独立的就绪状态。
    pub struct TextureAssetHandle;

    /// Mesh 资产的长期身份。GPU 几何与 BLAS 完成后才能用于实例渲染。
    pub struct MeshAssetHandle;

    /// 材质资产的长期身份。由资源 owner 解析成 shader 可见材质表中的 slot。
    pub struct MaterialAssetHandle;

    /// CPU 模板身份，只在加载、查询和放入 World 时使用。
    pub struct PrefabAssetHandle;
}
