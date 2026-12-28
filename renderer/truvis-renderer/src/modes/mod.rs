//! 静态渲染模式分发枚举。

pub(crate) mod pathtracer;
pub(crate) mod raster;
pub(crate) mod rt;

use ash::vk;
use renderer_kit::debug_image::DebugImageOption;
use renderer_kit::picking::{CompletedPick, PickQuery};
use renderer_kit::targets::ImageTarget;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::render_graph::{RenderGraphBuilder, RgImageHandle, RgImageState};
use truvis_render_graph::{FrameLabel, GfxImageRegistry};
use truvis_render_runtime::base_scene::BaseSceneView;
use truvis_render_runtime::state::frame_state::FrameRenderState;
use truvis_render_runtime::{GpuResourceCtx, RenderFrameCtx, RenderFrameInput, RenderPrepareCtx, RenderUpdateCtx, RenderView};
use truvis_world::GameWorld;

use self::pathtracer::{OfflineFrameCommit, OfflinePtMode};
use self::raster::RasterMode;
use self::rt::{RealtimeFrameCommit, RealtimeRtMode};
use crate::dlss::DlssFeature;
use crate::settings::{RenderModeId, TruvisRendererSettings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExposureAdaptation {
    TemporalSmooth,
    InstantSnap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PostProcessPolicy {
    pub apply_display_transform: bool,
    pub update_auto_exposure: bool,
    pub adaptation: ExposureAdaptation,
}

#[derive(Clone, Copy)]
pub(crate) struct ModeHdrOutput {
    pub image: RgImageHandle,
    pub extent: vk::Extent2D,
    pub policy: PostProcessPolicy,
}

#[derive(Clone, Copy)]
pub(crate) struct ModeDebugSource {
    pub target: ImageTarget,
    pub state: RgImageState,
}

/// 各模式在 main RenderGraph 构建后返回的提交凭据。
#[must_use]
pub(crate) enum ModeFrameCommit {
    RealtimeRt {
        commit: RealtimeFrameCommit,
        dlss_feature: Option<DlssFeature>,
        pick_executed: bool,
    },
    Raster {
        pick_executed: bool,
    },
    OfflinePt {
        commit: OfflineFrameCommit,
        pick_executed: bool,
    },
}

#[must_use]
pub(crate) struct ModeFrameOutput {
    pub hdr: Option<ModeHdrOutput>,
    pub commit: ModeFrameCommit,
}

pub(crate) enum ActiveRenderMode {
    RealtimeRt(RealtimeRtMode),
    Raster(RasterMode),
    OfflinePt(OfflinePtMode),
}

impl ActiveRenderMode {
    pub(crate) fn new(id: RenderModeId, ctx: &mut GpuResourceCtx<'_>, settings: &TruvisRendererSettings) -> Self {
        match id {
            RenderModeId::RealtimeRt => Self::RealtimeRt(RealtimeRtMode::new(ctx, settings.dlss)),
            RenderModeId::Raster => Self::Raster(RasterMode::new(ctx)),
            RenderModeId::OfflinePt => Self::OfflinePt(OfflinePtMode::new(ctx)),
        }
    }

    pub(crate) fn id(&self) -> RenderModeId {
        match self {
            Self::RealtimeRt(_) => RenderModeId::RealtimeRt,
            Self::Raster(_) => RenderModeId::Raster,
            Self::OfflinePt(_) => RenderModeId::OfflinePt,
        }
    }

    pub(crate) fn on_resize(&mut self, ctx: &mut GpuResourceCtx<'_>) {
        match self {
            Self::RealtimeRt(mode) => mode.on_resize(ctx),
            Self::Raster(mode) => mode.on_resize(ctx),
            Self::OfflinePt(mode) => mode.on_resize(ctx),
        }
    }

    pub(crate) fn destroy(self, gfx: &Gfx, images: &mut GfxImageRegistry) {
        match self {
            Self::RealtimeRt(mode) => mode.destroy(gfx, images),
            Self::Raster(mode) => mode.destroy(gfx, images),
            Self::OfflinePt(mode) => mode.destroy(gfx, images),
        }
    }

    pub(crate) fn update(&mut self, ctx: &mut RenderUpdateCtx<'_>, settings: &TruvisRendererSettings) -> bool {
        match self {
            Self::RealtimeRt(mode) => mode.update(ctx, settings.dlss),
            Self::Raster(mode) => mode.update(ctx, settings.raster),
            Self::OfflinePt(mode) => mode.update(ctx),
        }
    }

    pub(crate) fn frame_input(&mut self, main_view: RenderView, frame_state: FrameRenderState) -> RenderFrameInput {
        match self {
            Self::RealtimeRt(mode) => mode.frame_input(main_view, frame_state),
            Self::Raster(mode) => mode.frame_input(main_view),
            Self::OfflinePt(_) => RenderFrameInput {
                render_view: main_view,
                previous_view: main_view,
                temporal_jitter_px: [0.0, 0.0],
            },
        }
    }

    pub(crate) fn queue_pick_queries(&mut self, frame_id: u64, queries: &[PickQuery]) {
        match self {
            Self::RealtimeRt(mode) => mode.queue_pick_queries(frame_id, queries),
            Self::Raster(mode) => mode.queue_pick_queries(frame_id, queries),
            Self::OfflinePt(mode) => mode.queue_pick_queries(frame_id, queries),
        }
    }

    pub(crate) fn collect_completed_picks(
        &mut self,
        gfx: &Gfx,
        completed_frame_id: u64,
        world: &GameWorld,
        base_scene: &BaseSceneView<'_>,
    ) -> Vec<CompletedPick> {
        match self {
            Self::RealtimeRt(mode) => mode.collect_completed_picks(gfx, completed_frame_id, world, base_scene),
            Self::Raster(mode) => mode.collect_completed_picks(gfx, completed_frame_id, world, base_scene),
            Self::OfflinePt(mode) => mode.collect_completed_picks(gfx, completed_frame_id, world, base_scene),
        }
    }

    pub(crate) fn prepare_world(&mut self, ctx: &RenderPrepareCtx<'_>, settings: &TruvisRendererSettings) {
        match self {
            Self::RealtimeRt(mode) => mode.prepare_world(ctx),
            Self::Raster(mode) => mode.prepare_world(ctx, settings.raster),
            Self::OfflinePt(mode) => mode.prepare_world(ctx),
        }
    }

    /// 在构建 main RenderGraph 前冻结逐帧状态并提前登记 DLSS feature（避免录制期借用冲突）。
    pub(crate) fn prepare_frame(
        &mut self,
        frame: &RenderFrameCtx<'_>,
        main_view: &RenderView,
        settings: &TruvisRendererSettings,
    ) {
        match self {
            Self::RealtimeRt(mode) => mode.prepare_frame(frame),
            Self::Raster(mode) => mode.prepare_frame(main_view),
            Self::OfflinePt(mode) => mode.prepare_frame(frame, main_view, &settings.offline, &settings.pt_common),
        }
    }

    pub(crate) fn contribute_main_passes<'a>(
        &'a self,
        graph: &mut RenderGraphBuilder<'a>,
        frame: &'a RenderFrameCtx<'a>,
        settings: &TruvisRendererSettings,
    ) -> ModeFrameOutput {
        match self {
            Self::RealtimeRt(mode) => mode.contribute_main_passes(graph, frame, &settings.rt, &settings.pt_common),
            Self::Raster(mode) => mode.contribute_main_passes(graph, frame, &settings.raster),
            Self::OfflinePt(mode) => mode.contribute_main_passes(graph, frame, &settings.offline, &settings.pt_common),
        }
    }

    pub(crate) fn resolve_debug_image(
        &self,
        frame_label: FrameLabel,
        id: &str,
        commit: &ModeFrameCommit,
    ) -> Option<ModeDebugSource> {
        match (self, commit) {
            (Self::RealtimeRt(mode), ModeFrameCommit::RealtimeRt { dlss_feature, .. }) => {
                mode.resolve_debug_image(frame_label, id, *dlss_feature)
            }
            (Self::Raster(mode), ModeFrameCommit::Raster { .. }) => mode.resolve_debug_image(frame_label, id),
            (Self::OfflinePt(mode), ModeFrameCommit::OfflinePt { .. }) => mode.resolve_debug_image(frame_label, id),
            _ => None,
        }
    }

    pub(crate) fn on_frame_submitted(&mut self, scene_submitted: bool, commit: ModeFrameCommit) {
        match (self, commit) {
            (
                Self::RealtimeRt(mode),
                ModeFrameCommit::RealtimeRt {
                    commit,
                    dlss_feature,
                    pick_executed,
                },
            ) => mode.on_frame_submitted(scene_submitted, commit, dlss_feature.is_some(), pick_executed),
            (Self::Raster(mode), ModeFrameCommit::Raster { pick_executed }) => {
                mode.on_frame_submitted(pick_executed);
            }
            (Self::OfflinePt(mode), ModeFrameCommit::OfflinePt { commit, pick_executed }) => {
                mode.on_frame_submitted(commit, pick_executed);
            }
            _ => unreachable!("ModeFrameCommit variant must match ActiveRenderMode"),
        }
    }

    pub(crate) fn debug_image_options(&self) -> &'static [DebugImageOption] {
        match self {
            Self::RealtimeRt(_) => rt::RT_DEBUG_IMAGE_OPTIONS,
            Self::Raster(_) => &crate::settings::RASTER_DEBUG_IMAGE_OPTIONS,
            Self::OfflinePt(_) => pathtracer::OFFLINE_DEBUG_IMAGE_OPTIONS,
        }
    }

    pub(crate) fn build_header_status_ui(&self, ui: &imgui::Ui) {
        match self {
            Self::RealtimeRt(_) => {}
            Self::Raster(mode) => mode.build_header_status_ui(ui),
            Self::OfflinePt(mode) => mode.build_header_status_ui(ui),
        }
    }
}
