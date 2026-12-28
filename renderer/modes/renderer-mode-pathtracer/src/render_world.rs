//! 离线路径追踪模式自有的 `OfflinePtRenderWorld`：记录 TLAS 就绪状态。

use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_runtime::base_scene::BaseSceneView;

#[derive(Default)]
pub struct OfflinePtRenderWorld {
    tlas_ready: bool,
}

impl OfflinePtRenderWorld {
    pub fn prepare(&mut self, base_scene: &BaseSceneView<'_>, frame_label: FrameLabel) {
        self.tlas_ready = base_scene.tlas_handle(frame_label).is_some();
    }

    #[inline]
    pub fn tlas_ready(&self) -> bool {
        self.tlas_ready
    }
}
