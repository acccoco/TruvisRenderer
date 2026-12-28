//! 实时光追模式自有的 `RtRenderWorld`：记录 TLAS 就绪状态与历史失效信号。

use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_scene_view::RenderSceneView;
use truvis_render_runtime::base_scene::BaseSceneView;

#[derive(Default)]
pub struct RtRenderWorld {
    tlas_ready: bool,
}

impl RtRenderWorld {
    pub fn prepare(&mut self, base_scene: &BaseSceneView<'_>, frame_label: FrameLabel) {
        self.tlas_ready = base_scene.tlas_handle(frame_label).is_some();
    }

    #[inline]
    pub fn tlas_ready(&self) -> bool {
        self.tlas_ready
    }
}
