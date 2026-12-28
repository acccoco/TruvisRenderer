//! Renderer 共用的子系统生命周期、相机输入、拾取契约、调试选择和 GPU 图像管理。

pub mod camera;
pub mod camera_controller;
pub mod debug_image;
pub mod input_state;
pub mod picking;
pub mod subsystem;
pub mod targets;

pub use camera::Camera;
pub use camera_controller::CameraController;
pub use debug_image::{DebugImageOption, DebugImageSelection};
pub use input_state::{InputManager, InputState};
pub use picking::{CompletedPick, PickHit, PickQuery, PickQueryId, PickRay, PickResult, WorldSubmeshSelection};
pub use subsystem::{SubsystemLifecycle, SubsystemRenderCtx};
