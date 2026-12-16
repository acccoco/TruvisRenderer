use slotmap::SlotMap;

use crate::asset_load_worker::AssetLoadWorker;
use crate::handle::{SceneLoadDesc, SceneLoadHandle, TextureData, TextureLoadDesc, TextureLoadHandle};
use crate::prefab::ImportedModel;

/// worker 到 Runtime 的唯一交接点。任务完成不代表 GPU 可用。
#[derive(Debug)]
pub enum LoadResult {
    Model(SceneLoadHandle, Result<ImportedModel, String>),
    Texture(TextureLoadHandle, Result<TextureData, String>),
}

/// 仅管理任务键的存活期。请求描述由 worker 接管，长期来源和状态由 Runtime 持有。
#[derive(Default)]
pub struct AssetLoadService {
    textures: SlotMap<TextureLoadHandle, ()>,
    scenes: SlotMap<SceneLoadHandle, ()>,
    loader: AssetLoadWorker,
}

impl AssetLoadService {
    pub fn request_texture(&mut self, desc: TextureLoadDesc) -> TextureLoadHandle {
        let handle = self.textures.insert(());
        self.loader.request_load_texture(handle, desc);
        handle
    }

    pub fn request_scene(&mut self, desc: SceneLoadDesc) -> SceneLoadHandle {
        let handle = self.scenes.insert(());
        self.loader.request_load_scene(handle, desc);
        handle
    }

    /// 收回一次性任务键，直接移交结果。Runtime 在处理模型时可以继续派发纹理任务。
    pub fn update(&mut self) -> Option<LoadResult> {
        let result = self.loader.try_recv_result()?;
        let removed = match &result {
            LoadResult::Model(handle, _) => self.scenes.remove(*handle),
            LoadResult::Texture(handle, _) => self.textures.remove(*handle),
        };
        assert!(removed.is_some(), "unknown or duplicate asset task");
        Some(result)
    }
}
