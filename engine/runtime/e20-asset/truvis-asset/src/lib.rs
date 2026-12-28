//! 资产身份、CPU 数据、注册表和后台导入。reader 返回自持有的数据，跨线程只传请求和结果。
//! `AssetRegistry` 与 `AssetImports` 只持有纯 CPU 状态；GPU 上传与发布由 render runtime 的
//! `GpuAssetSystem` 负责。

pub mod handle;
mod import;
mod imports;
pub mod load;
pub mod material;
pub mod material_texture;
pub mod mesh;
pub mod prefab;
pub mod procedural_mesh;
mod registry;
pub mod texture;

pub use imports::AssetImports;
pub use registry::{AssetRegistry, AssetSource, MaterialRecord, MeshRecord, ModelPart, PrefabRecord, TextureRecord};
