# truvis-renderer

`truvis-renderer` 是主体产品宿主 Renderer crate，运行在 RenderThread 上，内聚单一静态多模式切换框架、公用呈现管线、视口交互、Overlay 与 `RendererClient`。它依赖 `engine` 与 `renderer-kit`，不依赖 Tauri 或 WebView。

## 目录组成

- `src/settings.rs`：静态 `RenderModeId` 枚举（`RealtimeRt` / `Raster` / `OfflinePt`，`ALL_NAMES = ["rt", "raster", "offline"]`，无环境变量或别名兼容）与跨模式持久保留的 `TruvisRendererSettings`。
- `src/modes/`：静态 `ActiveRenderMode` 枚举分发与 `ModeFrameOutput` / `ModeFrameCommit`（无 `RenderMode` trait、`RenderModeFactory`、`RefCell` 或 `Cell`）：
  - `rt/`：实时光追（合并后的 `RtTargets` + `SharcTargets` + `Dlss` SR/RR + `RayQueryPicker`）。
  - `raster/`：延迟 PBR 光栅化（`RasterDrawList` + GBuffer MRT + 2048x2048 PCF 阴影 + `RasterIdPicker`）。
  - `pathtracer/`：离线渐进路径追踪（`OfflineAccumState` + `OfflineTargets` + `RayQueryPicker`）。
- `src/dlss/`：DLSS SR/RR 配置、目标与不可变 `DlssFrame`（无 `RefCell` / `Cell`）。
- `src/picking/`：`PickReadbackRing` 与 `RayQueryPicker`（直接消费具体 `&BaseSceneView<'_>` 与 `&Gfx`）。
- `src/post_process/`：构造即就绪的 `SharedPostProcess`（含唯一 SDR target、曝光、调色、AgX LUT 与清理 pass）和 `ResolvePass`。
- `src/effects/`：构造即就绪的 `SelectionOutline` 与合并后的 `ViewportOverlay`。
- `src/interaction.rs`、`src/overlay/`、`src/presentation.rs`、`src/truvis_renderer.rs`：视口交互（拆分 `PickTracker` 与 `PickDiagnostics`，使用 `InputState`）、Overlay UI、双图呈现编排与单个顶层 `gpu: Option<TruvisGpuRuntime>`。

## 公开入口

- `TruvisRenderer::new(client)` / `TruvisRenderer::with_initial_mode(client, Option<RenderModeId>)`
- `RenderModeId`（`ALL`, `ALL_NAMES`, `parse`, `as_str`, `display_name`, `capabilities`）
- `RendererClient`、`SceneSelection`、`SelectionChange`、`TruvisOverlayOptions`

跨线程 Editor、协议与一致性边界见 [`docs/design/Editor 规范.md`](../../docs/design/Editor%20规范.md)；阶段契约见 [`docs/design/runtime-phase-contract.md`](../../docs/design/runtime-phase-contract.md)。
