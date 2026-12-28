//! App 在 RenderThread 上提供的产品业务 Client 边界。

use renderer_kit::camera::Camera;
use truvis_asset::{AssetImports, AssetRegistry};
use truvis_world::GameWorld;

use crate::{SceneSelection, SelectionChange};

/// 由 App 注入、但只在 RenderThread 生命周期阶段执行的产品业务 Client。
pub trait RendererClient: Send {
    /// 注册启动场景和初始相机状态。
    fn initialize(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetRegistry,
        imports: &mut AssetImports,
        camera: &mut Camera,
    );

    /// 在每帧 `update` 阶段处理 CPU scene 业务，之后才进入 runtime prepare。
    fn tick(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetRegistry,
        imports: &mut AssetImports,
        selection: Option<SceneSelection>,
    ) -> Option<SelectionChange>;

    /// update 中的灯光拾取/清空，或异步拾取回收后的网格选中变更触发产品通知。
    fn on_selection_changed(&mut self, selection: Option<SelectionChange>);

    /// 在 Runtime root owner 销毁前关闭 Client 自己的请求 receiver。
    fn shutdown(&mut self);
}
