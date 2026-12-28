use std::any::Any;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use crate::input_event::InputEvent;
use crate::render_loop::RenderLoop;
use crate::render_thread_control::{RenderThreadControl, RenderThreadInit};
use crate::renderer::Renderer;

/// 只在 OS RenderThread 内调用一次的具体 Renderer 构造入口。
pub type RendererFactory = Box<dyn FnOnce() -> Box<dyn Renderer> + Send + 'static>;

type RenderThreadResult = Result<(), Box<dyn Any + Send>>;

/// standalone / embedded 窗口 owner 共用的 backend-independent 渲染线程宿主。
///
/// 窗口 owner 必须保证平台窗口在 [`Self::join`] 返回前保持存活。
pub struct RenderThread {
    control: Arc<RenderThreadControl>,
    finished: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<RenderThreadResult>>,
}

impl RenderThread {
    pub fn spawn<I, C>(
        initial_size: [u32; 2],
        build_init: I,
        renderer_factory: RendererFactory,
        on_finished: C,
    ) -> Result<Self, String>
    where
        I: FnOnce([u32; 2]) -> RenderThreadInit + Send + 'static,
        C: FnOnce() + Send + 'static,
    {
        let control = Arc::new(RenderThreadControl::new(initial_size));
        let finished = Arc::new(AtomicBool::new(false));
        let control_for_thread = Arc::clone(&control);
        let finished_for_thread = Arc::clone(&finished);

        let join_handle = thread::Builder::new()
            .name("RenderThread".to_string())
            .spawn(move || {
                let result = panic::catch_unwind(AssertUnwindSafe(|| {
                    let init = build_init(initial_size);
                    let renderer = renderer_factory();
                    RenderLoop::run(Arc::clone(&control_for_thread), init, renderer);
                }));

                if result.is_err() {
                    log::error!("RenderThread panicked; preserving payload for the window owner.");
                }

                control_for_thread.request_exit();
                finished_for_thread.store(true, Ordering::Release);
                on_finished();
                result
            })
            .map_err(|error| format!("failed to spawn RenderThread: {error}"))?;

        Ok(Self {
            control,
            finished,
            join_handle: Some(join_handle),
        })
    }

    pub fn request_exit(&self) {
        self.control.request_exit();
    }

    pub fn publish_resize(&self, size: [u32; 2]) {
        self.control.publish_resize(size);
    }

    pub fn send_input(&self, event: InputEvent) {
        self.control.send_input(event);
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn join(mut self) -> Option<Box<dyn Any + Send>> {
        self.join_inner()
    }

    fn join_inner(&mut self) -> Option<Box<dyn Any + Send>> {
        self.request_exit();
        self.join_handle.take().and_then(|handle| match handle.join() {
            Ok(Ok(())) => None,
            Ok(Err(payload)) | Err(payload) => Some(payload),
        })
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        if self.join_handle.is_some() && self.join_inner().is_some() {
            log::error!("RenderThread panicked while being joined from its Drop fallback.");
        }
    }
}
