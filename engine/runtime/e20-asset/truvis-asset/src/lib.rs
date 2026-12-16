//! 资产身份、CPU 数据和后台导入。reader 返回自持有的数据，跨线程只传请求和结果。
//! Runtime 的 AssetImports 在 update 阶段登记资产。CPU Ready 与 GPU 发布相互独立。

pub mod handle;
mod import;
pub mod load;
pub mod material;
pub mod material_texture;
pub mod mesh;
pub mod prefab;
pub mod procedural_mesh;
pub mod texture;
