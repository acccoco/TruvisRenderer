//! CPU 场景状态。GameWorld 通过共享资产句柄描述节点绑定，交付变更供场景准备使用。

mod edit_error;
mod game_world;
mod handle;
mod light_parameters;
mod transform;

pub use edit_error::{SceneEditError, SceneHandleKind};
pub use game_world::{AreaLight, GameWorld, PointLight, SceneSkyState, SpotLight, WorldNode};
pub use handle::{LightHandle, LightTarget, NodeHandle};
pub use light_parameters::{AreaLightShape, LightPatch};
pub use transform::{TransformDecompositionError, TransformTrs};
