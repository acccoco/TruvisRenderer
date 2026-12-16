//! Truvis App 在 RenderThread 上运行的场景与 Editor 业务 Client。

mod automation_controller;
mod desktop_command;
mod editor_controller;
mod scene_adapter;

use renderer_kit::camera::Camera;
use truvis_editor_bridge::{
    AutomationFrontendEndpoint, AutomationRendererEndpoint, EditorFrontendEndpoint, EditorRendererEndpoint,
    EndpointConfig,
};
use truvis_render_runtime::assets::{AssetImports, AssetSystem};
use truvis_renderer::{RendererClient, SceneSelection, SelectionChange};
use truvis_scenes::{InitialScene, SceneInitializer};
use truvis_world::GameWorld;

use self::{
    automation_controller::AutomationController,
    desktop_command::DesktopCommandController,
    editor_controller::{EditorController, EditorControllerConfig},
};

pub(crate) use self::desktop_command::DesktopCommandSender;

/// App 主线程和 RenderThread 之间的一次性通信装配结果。
///
/// `frontend_editor` 和 sender 留在 Tauri 主线程；`client_ports` 只随 Renderer factory
/// 移入 RenderThread，避免 App 主线程持有 CPU scene 或请求 receiver。
pub(crate) struct TruvisAppWiring
{
    pub(crate) frontend_editor: EditorFrontendEndpoint,
    pub(crate) frontend_automation: AutomationFrontendEndpoint,
    pub(crate) client_ports: TruvisAppClientPorts,
    pub(crate) desktop_command_sender: DesktopCommandSender,
}

impl TruvisAppWiring
{
    pub(crate) fn new(config: EndpointConfig) -> Self
    {
        let (frontend_editor, editor) = config.connect();
        let (frontend_automation, automation) = EndpointConfig {
            request_capacity: 64,
            notification_capacity: 16,
        }
        .connect();
        let (desktop_command_sender, desktop_commands) = DesktopCommandController::create();
        Self {
            frontend_editor,
            frontend_automation,
            client_ports: TruvisAppClientPorts {
                editor,
                automation,
                desktop_commands,
            },
            desktop_command_sender,
        }
    }
}

/// 只包含 RenderThread 侧 receiver 的 Client 构造输入。
pub(crate) struct TruvisAppClientPorts
{
    editor: EditorRendererEndpoint,
    automation: AutomationRendererEndpoint,
    desktop_commands: DesktopCommandController,
}

/// 运行在 RenderThread 上的 Truvis 产品业务 Client。
pub(crate) struct TruvisAppClient
{
    scene: SceneInitializer,
    editor: EditorController,
    automation: AutomationController,
    desktop_commands: DesktopCommandController,
}

impl TruvisAppClient
{
    pub(crate) fn new(ports: TruvisAppClientPorts, initial_scene: InitialScene) -> Self
    {
        Self {
            scene: SceneInitializer::new(initial_scene),
            editor: EditorController::new(ports.editor, EditorControllerConfig::default()),
            automation: AutomationController::new(ports.automation),
            desktop_commands: ports.desktop_commands,
        }
    }
}

impl RendererClient for TruvisAppClient
{
    fn initialize(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        imports: &mut AssetImports,
        camera: &mut Camera,
    )
    {
        self.scene.initialize(world, assets, imports, camera);
    }

    fn tick(
        &mut self,
        world: &mut GameWorld,
        assets: &mut AssetSystem,
        imports: &mut AssetImports,
        selection: Option<SceneSelection>,
    ) -> Option<SelectionChange>
    {
        self.scene.update(world, assets);

        let desktop_update = self.desktop_commands.process_next(world, assets, imports);
        if let Some(scene_version) = desktop_update.scene_version_changed {
            self.editor.notify_scene_version_changed(scene_version);
        }
        let change = self.editor.process_requests(world, assets, selection);
        self.automation.process_requests(world, assets, imports);
        change
    }

    fn on_selection_changed(&mut self, selection: Option<SelectionChange>)
    {
        self.editor.notify_selection_changed(selection);
    }

    fn shutdown(&mut self)
    {
        self.desktop_commands.shutdown();
        self.editor.shutdown();
        self.automation.shutdown();
    }
}
