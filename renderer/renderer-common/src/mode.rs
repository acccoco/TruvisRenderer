//! 独立渲染模式与宿主 `TruvisRenderer` 之间的统一插件契约。

use ash::vk;

use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use renderer_kit::subsystem::SubsystemRenderCtx;
use renderer_kit::targets::ImageTarget;
use truvis_gfx::gfx::GfxResourceCtx;
use truvis_render_foundation::capabilities::BaseCapabilities;
use truvis_render_foundation::frame_label::FrameLabel;
use truvis_render_foundation::render_view::RenderView;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{
    RenderFrameInput, RenderRuntimeInitCtx, RenderRuntimePrepareCtx, RenderRuntimeRenderCtx, RenderRuntimeResizeCtx,
    RenderRuntimeShutdownCtx, RenderRuntimeUpdateCtx,
};
use truvis_world::GameWorld;

/// 渲染模式稳定标识。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderModeId(pub &'static str);

/// 渲染模式静态元数据及向引擎底座声明的能力需求。
#[derive(Clone, Copy, Debug)]
pub struct RenderModeDescriptor {
    pub id: RenderModeId,
    pub display_name: &'static str,
    /// CLI `--mode` 与环境变量 `TRUVIS_RENDER_MODE` 支持的别名。
    pub aliases: &'static [&'static str],
    pub capabilities: BaseCapabilities,
}

impl RenderModeDescriptor {
    pub fn matches_name(&self, name: &str) -> bool {
        let normalized = name.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        if self.id.0.to_ascii_lowercase().replace(['_', '-', ' '], "") == normalized {
            return true;
        }
        self.aliases
            .iter()
            .any(|alias| alias.to_ascii_lowercase().replace(['_', '-', ' '], "") == normalized)
    }
}

/// 公用自动曝光的收敛策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureAdaptation {
    /// 按帧间 dt 指数平滑适应（光栅 / 实时光追）。
    TemporalSmooth,
    /// 立即收敛到当前画面测光目标（离线路径追踪）。
    InstantSnap,
}

/// 模式交付给公用后处理的显示策略元数据。
#[derive(Clone, Copy, Debug)]
pub struct PostProcessPolicy {
    /// true：执行曝光、调色、Tone Mapping 与抖动；false：数据调试视图直接透传。
    pub apply_display_transform: bool,
    /// 仅主画面 Final 通道更新自动曝光历史，防止调试通道把暗部分量拉亮。
    pub update_auto_exposure: bool,
    pub adaptation: ExposureAdaptation,
}

/// 渲染模式向公用后处理移交的标准线性 HDR 输出。
pub struct ModeHdrOutput {
    pub image: RgImageHandle,
    pub extent: vk::Extent2D,
    pub policy: PostProcessPolicy,
}

/// 渲染模式暴露给公用 Debug Thumbnail 的中间图像源及当前 graph 间稳定状态。
pub struct ModeDebugSource {
    pub target: ImageTarget,
    pub state: RgImageState,
}

/// 单个独立渲染模式 crate 实现的核心契约。
///
/// 运行时同一时刻仅存在一个激活实例；该实例内聚自己的 `ModeRenderWorld`、内部 buffer 与管线，
/// 并在 GPU safe point 显式初始化、重建与销毁。
pub trait RenderMode {
    fn descriptor(&self) -> RenderModeDescriptor;

    fn init(&mut self, ctx: &mut RenderRuntimeInitCtx<'_>);
    fn on_resize(&mut self, ctx: &mut RenderRuntimeResizeCtx<'_>);
    fn shutdown(&mut self, ctx: &mut RenderRuntimeShutdownCtx<'_>);

    /// 返回 true 表示本次配置变更需要重置宿主 `ViewAccumState`。
    fn update(&mut self, ctx: &mut RenderRuntimeUpdateCtx<'_>) -> bool;

    /// 生成底座 `prepare_base` 所需的逐帧视图与亚像素抖动快照。
    fn frame_input(&mut self, main_view: RenderView, frame_state: &FrameRenderState) -> RenderFrameInput;

    /// 在底座 `prepare_base` 后增量同步本模式自有的 `RenderWorld`。
    fn prepare_world(&mut self, ctx: &mut RenderRuntimePrepareCtx<'_>);

    /// 暂存本帧待随 RenderGraph 一起提交的拾取查询。
    fn queue_pick_queries(&mut self, frame_id: u64, queries: &[PickQuery]);

    /// 零阻塞回收已完成帧（`submitted_frame_id <= completed_frame_id`）的拾取结果。
    fn collect_completed_picks(
        &mut self,
        resource_ctx: GfxResourceCtx<'_>,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick>;

    /// 在 `render` 构建 RenderGraph 前冻结本帧模式渲染参数（如 DLSS frame snapshot、累积签名检查）。
    fn prepare_frame(&mut self, _ctx: &RenderRuntimeRenderCtx<'_>, _main_view: &RenderView) {}

    /// 将本模式的主渲染 Pass 与图内拾取 Pass 加入主 RenderGraph，返回线性 HDR 输出供公用后处理消费。
    fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        ctx: &'a SubsystemRenderCtx<'a>,
    ) -> Option<ModeHdrOutput>;

    /// 主 RenderGraph 执行命令录制前回调（如 DLSS 登记可能分配的 feature）。
    fn before_main_graph_execute(&self) {}

    /// 返回指定稳定 ID 的调试缩略图来源；无效或本帧未写入的图像返回 `None`。
    fn resolve_debug_image(&self, _frame_label: FrameLabel, _id: &str) -> Option<ModeDebugSource> {
        None
    }

    /// 主/呈现批次 `queue.submit` 正常返回后的历史与签名提交确认。
    fn on_frame_submitted(&mut self, scene_submitted: bool);

    fn debug_image_options(&self) -> &'static [DebugImageOption] {
        &[]
    }

    /// Render Mode 下拉框旁的可选状态摘要（如 Offline SPP）。
    fn build_header_status_ui(&self, _ui: &imgui::Ui) {}
    fn build_render_ui(&mut self, ui: &imgui::Ui);
    /// Sky 页签内附加的模式专属设置（如光追的天空采样方式）。
    fn build_sky_extra_ui(&mut self, _ui: &imgui::Ui) {}
    fn build_debug_ui(&mut self, ui: &imgui::Ui);
}

/// 渲染模式工厂（仅在启动或切换时实例化，未激活模式不占用 GPU 资源）。
pub trait RenderModeFactory {
    fn descriptor(&self) -> RenderModeDescriptor;
    fn create(&self) -> Box<dyn RenderMode>;
}
