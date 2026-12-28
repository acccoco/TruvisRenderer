# truvis-renderer

`truvis-renderer` 是主体产品宿主 Renderer crate，运行在 RenderThread 上，负责协调单一激活渲染模式、公用呈现管线、视口交互、Overlay 与 `RendererClient`。它依赖 `engine`、`renderer-kit`、`renderer-common` 与三个独立模式 crate，不依赖 Tauri 或 WebView。

## 核心职责拆分（无 God Class）

`TruvisRenderer` 仅聚合 5 个正交子对象：

- `mode_slot: ModeSlot`（`src/mode_slot.rs`）：维护模式工厂注册表（`RealtimeRtModeFactory`、`RasterModeFactory`、`OfflinePtModeFactory`），解析初始模式（CLI `--mode` -> `TRUVIS_RENDER_MODE` -> 默认 `realtime-rt`），并在帧间 GPU idle 安全点执行热切换（旧模式 `shutdown` -> 底座 `reconfigure_capabilities` -> 新模式 `init`）。
- `interaction: ViewportInteraction`（`src/interaction.rs`）：持有 `CameraController`、`InputManager`、`TransformGizmo`、`LightOverlay`、`PickTracker`（异步拾取关联表与诊断状态）、`ViewAccumState` 及权威 `SceneSelection`。在 `update` 开头零阻塞回收已完成帧的异步拾取结果，在 `prepare_render_world` 收集新查询并移交给激活模式。
- `presentation: SharedPresentation`（`src/presentation.rs`）：唯一持有 `SharedPostProcessSubsystem`（含唯一 SDR target）、`ResolvePass`、`SelectionOutlineSubsystem`（解耦于 `GpuScene`）、`ViewportOverlaySubsystem`、`ImGuiSubsystem` 与主/呈现命令缓冲。每帧提交 `[main_submit, present_submit]` 双图批次。
- `overlay_ui: TruvisOverlayUi`（`src/overlay/`）：组织常驻 FPS HUD、顶部 Render Mode 下拉框与 5 个固定页签（Render / Sky / Post / Picking / Debug），模式专属控件通过 `RenderMode` trait 回调注入。
- `client: Box<dyn RendererClient>`：App 注入的 CPU 场景与 Editor 业务 Client。

## 公开入口

- `TruvisRenderer::new(client)` / `TruvisRenderer::with_initial_mode(client, Option<&str>)`
- `TruvisRenderer::is_supported_mode_name(name)` / `TruvisRenderer::supported_mode_names()`
- `RendererClient`、`SceneSelection`、`SelectionChange`、`TruvisOverlayOptions`

跨线程 Editor、协议与一致性边界见 [`docs/design/Editor 规范.md`](../../docs/design/Editor%20规范.md)；阶段契约见 [`docs/design/runtime-phase-contract.md`](../../docs/design/runtime-phase-contract.md)。
