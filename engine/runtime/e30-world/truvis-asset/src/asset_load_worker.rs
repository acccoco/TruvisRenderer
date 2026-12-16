use crossbeam_channel::{Receiver, Sender};
use crossbeam_utils::sync::WaitGroup;

use crate::asset_load_service::LoadResult;
use crate::gltf_scene_loader::GltfSceneReader;
use crate::handle::{SceneLoadDesc, SceneLoadHandle, TextureLoadDesc, TextureLoadHandle};
use crate::texture_loader::load_texture_task;
use crate::truvixx_scene_loader::TruvixxSceneReader;

/// 负责管理 asset 后台 IO、纹理解码和 scene 导入任务。
///
/// `AssetLoadWorker` 隐藏 Rayon 线程池和结果 channel。外部只通过 `AssetLoadService`
/// 轮询结果，因此后台线程不会直接修改 asset 状态表，也不会接触渲染运行时 GPU 对象。
pub(crate) struct AssetLoadWorker {
    pool: rayon::ThreadPool,
    result_sender: Sender<LoadResult>,
    result_receiver: Receiver<LoadResult>,
    wait_group: Option<WaitGroup>,
}

impl Default for AssetLoadWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetLoadWorker {
    /// 创建后台 asset loader。
    ///
    /// loader 拥有独立 Rayon 线程池和无界结果 channel。结果 channel 只在
    /// `AssetLoadService::update()` 中轮询，因此所有 asset 状态变更都收敛到调用线程。
    pub(crate) fn new() -> Self {
        let (res_tx, res_rx) = crossbeam_channel::unbounded::<LoadResult>();

        let pool = rayon::ThreadPoolBuilder::new()
            .thread_name(|index| format!("Asset-Loader-{}", index))
            .build()
            .expect("Failed to create asset loader thread pool");

        Self {
            pool,
            result_sender: res_tx,
            result_receiver: res_rx,
            wait_group: Some(WaitGroup::new()),
        }
    }

    pub(crate) fn request_load_texture(&self, handle: TextureLoadHandle, desc: TextureLoadDesc) {
        let sender = self.result_sender.clone();
        let task = self.wait_group.as_ref().unwrap().clone();
        self.pool.spawn(move || {
            let _task = task;
            let result = std::panic::catch_unwind(|| load_texture_task(desc))
                .unwrap_or_else(|_| Err("texture load task panicked".into()));
            let _ = sender.send(LoadResult::Texture(handle, result));
        });
    }

    /// 整个 reader 调用在 worker 内完成，包含 FFI 数据复制和释放。panic 也必须交回任务键。
    pub(crate) fn request_load_scene(&self, handle: SceneLoadHandle, desc: SceneLoadDesc) {
        let sender = self.result_sender.clone();
        let task = self.wait_group.as_ref().unwrap().clone();
        self.pool.spawn(move || {
            let _task = task;
            let result = std::panic::catch_unwind(|| {
                log::info!("Importing model {:?}", desc.path);
                if Self::is_gltf_path(&desc.path) {
                    GltfSceneReader::load_path(&desc.path)
                } else {
                    TruvixxSceneReader::load_path(&desc.path)
                }
            })
            .unwrap_or_else(|_| Err("model import task panicked".into()));
            let _ = sender.send(LoadResult::Model(handle, result));
        });
    }

    /// 判断 scene 导入请求是否应走 Rust glTF loader。
    ///
    /// 这里只按扩展名做大小写无关分派；非 glTF 格式继续保持原有 Assimp 路径。
    fn is_gltf_path(path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("gltf") || ext.eq_ignore_ascii_case("glb"))
            .unwrap_or(false)
    }

    /// 非阻塞读取一个后台任务结果。
    ///
    /// 返回 `None` 表示当前没有完成结果；调用方应在帧循环或显式同步点继续轮询。
    pub(crate) fn try_recv_result(&self) -> Option<LoadResult> {
        self.result_receiver.try_recv().ok()
    }
}

impl Drop for AssetLoadWorker {
    /// 等待已经排队的后台任务结束。
    ///
    /// 这保证 `AssetLoadService` 销毁时不会留下仍在访问请求数据或 C++ importer 的 worker。
    /// 等待只发生在 loader drop；正常帧同步仍应通过 `try_recv_result` 非阻塞收集结果。
    fn drop(&mut self) {
        log::info!("AssetLoadWorker is being dropped, waiting for tasks to complete...");
        if let Some(wait_group) = self.wait_group.take() {
            wait_group.wait();
        }
        log::info!("All asset loading tasks completed.");
    }
}
