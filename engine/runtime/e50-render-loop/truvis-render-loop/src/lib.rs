//! Renderer / RenderLoop 框架层。
//!
//! 集中定义 `RenderLoop`、`RenderThread` 与具体 `Renderer` 的生命周期及阶段上下文契约。

pub mod input_event;
pub mod renderer;

mod render_loop;
mod render_thread;
mod render_thread_control;

pub use render_loop::RenderLoop;
pub use render_thread::{RenderThread, RendererFactory};
pub use render_thread_control::{RenderThreadControl, RenderThreadInit};
pub use renderer::Renderer;

pub fn init_env() {
    init_env_with_log_init(truvis_logs::TruvisLogger::init);
}

pub fn init_env_with_log_file(log_file_path: impl AsRef<std::path::Path>) {
    init_env_with_log_init(move || truvis_logs::TruvisLogger::init_with_file(log_file_path));
}

fn init_env_with_log_init(init_log: impl FnOnce()) {
    std::panic::set_hook(Box::new(|info| {
        log::error!("{}", info);
    }));
    init_log();
    tracy_client::Client::start();
}
