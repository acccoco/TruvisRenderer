use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender};
use crossbeam_utils::sync::WaitGroup;

use super::{LoadResult, ModelLoadHandle, TextureLoadDesc, TextureLoadHandle};
use crate::prefab::ImportedModel;

/// 仅持有线程池与完成队列。所有任务都在后台生成自持有的 CPU 数据。
/// 退出时等待已派发任务，确保 FFI 临时对象在 importer 退出前释放。
pub struct AssetLoadWorker
{
    pool: rayon::ThreadPool,
    result_sender: Sender<LoadResult>,
    result_receiver: Receiver<LoadResult>,
    wait_group: Option<WaitGroup>,
}

impl Default for AssetLoadWorker
{
    fn default() -> Self
    {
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
}

impl AssetLoadWorker
{
    pub fn request_texture(&self, handle: TextureLoadHandle, desc: TextureLoadDesc)
    {
        let sender = self.result_sender.clone();
        let task = self.wait_group.as_ref().unwrap().clone();
        self.pool.spawn(move || {
            let _task = task;
            let result =
                std::panic::catch_unwind(|| desc.decode()).unwrap_or_else(|_| Err("texture load task panicked".into()));
            let _ = sender.send(LoadResult::Texture(handle, result));
        });
    }

    /// 整个 reader 调用在 worker 内完成，包含 FFI 数据复制和释放。panic 也必须交回任务键。
    pub fn request_model(&self, handle: ModelLoadHandle, path: PathBuf)
    {
        let sender = self.result_sender.clone();
        let task = self.wait_group.as_ref().unwrap().clone();
        self.pool.spawn(move || {
            let _task = task;
            let result = std::panic::catch_unwind(|| ImportedModel::read(&path))
                .unwrap_or_else(|_| Err("model import task panicked".into()));
            let _ = sender.send(LoadResult::Model(handle, result));
        });
    }

    /// 非阻塞读取一个后台任务结果。
    ///
    /// 返回 `None` 表示当前没有完成结果；调用方应在帧循环或显式同步点继续轮询。
    pub fn try_recv_result(&self) -> Option<LoadResult>
    {
        self.result_receiver.try_recv().ok()
    }
}

impl Drop for AssetLoadWorker
{
    /// 等待已经排队的后台任务结束。
    ///
    /// 这保证 `AssetLoadWorker` 销毁时不会留下仍在访问请求数据或 C++ importer 的 worker。
    /// 等待只发生在 loader drop；正常帧同步仍应通过 `try_recv_result` 非阻塞收集结果。
    fn drop(&mut self)
    {
        log::info!("AssetLoadWorker is being dropped, waiting for tasks to complete...");
        if let Some(wait_group) = self.wait_group.take() {
            wait_group.wait();
        }
        log::info!("All asset loading tasks completed.");
    }
}
