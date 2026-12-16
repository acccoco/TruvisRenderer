//! Renderer 共用的子系统生命周期、相机输入、调试选择和 GPU 图像管理。
//!
//! `targets` 封装图像与 view 的创建、FIF 访问和显式释放，由具体子系统决定格式、用途及重建时机。
//! 本层不依赖 ImGui、具体渲染算法或产品 Renderer。

pub mod camera;
pub mod camera_controller;
pub mod debug_image;
pub mod input_state;
pub mod subsystem;
pub mod targets;

pub use camera::Camera;
pub use camera_controller::CameraController;
pub use debug_image::{DebugImageOption, DebugImageSelection};
pub use input_state::{InputManager, InputState};
pub use subsystem::{SubsystemLifecycle, SubsystemRenderCtx};
