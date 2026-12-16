//! 在后台把文件与嵌入数据转换为自持有的 CPU 资产。格式分派在此完成，worker 只负责调度。

mod assimp;
mod gltf;
mod texture;

use std::path::Path;

use crate::prefab::ImportedModel;

impl ImportedModel
{
    pub(crate) fn read(path: &Path) -> Result<Self, String>
    {
        log::info!("Importing model {:?}", path);
        let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
        if extension.eq_ignore_ascii_case("gltf") || extension.eq_ignore_ascii_case("glb") {
            gltf::GltfSceneReader::load_path(path)
        } else {
            assimp::TruvixxSceneReader::load_path(path)
        }
    }
}
