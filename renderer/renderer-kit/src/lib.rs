//! Renderer 共用工具箱：相机输入、拾取契约、调试选择、GPU target、通用 ComputePass 与 ImGui 后端。

pub mod camera;
pub mod camera_controller;
pub mod compute_pass;
pub mod debug_image;
pub mod imgui;
pub mod input_state;
pub mod picking;
pub mod targets;

pub use camera::Camera;
pub use camera_controller::CameraController;
pub use compute_pass::ComputePass;
pub use debug_image::{DebugImageOption, DebugImageSelection};
pub use imgui::ImGuiRenderer;
pub use input_state::InputState;
pub use picking::{CompletedPick, PickHit, PickQuery, PickQueryId, PickRay, PickResult, WorldSubmeshSelection};
