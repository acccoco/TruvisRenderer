# ARCHITECTURE.md

本文是项目当前架构入口，保留最高优先级约束和文档导航。当前顶层严格分为
`engine/`、`renderer/` 和 `app/`。

```text
app ──> renderer ──> engine
 │                      ▲
 └────> engine/platform ─┘
```

`renderer -> app` 和 `engine -> renderer` 都是禁止依赖。设计理念、不变量和取舍见
[`design/`](design/)；面向人的问题切片见 [`summary/`](summary/)。当前实现事实仍以代码、构建配置、测试、运行结果和模块 README 为准。

## 三层职责

- `engine/`：通用 Runtime、`RenderLoop`、`RenderThread`（归属 `truvis-render-loop`）、RenderGraph（含 `FrameLabel` / `GfxImageRegistry`）、纯 CPU `AssetRegistry`/`AssetImports`、`GameWorld`、`BaseSceneServices`（按能力声明启停 `GpuScene` / `TLAS` / `GpuSkyStore`）、Vulkan RHI（单一 `&Gfx` API）、窗口宿主及 shader 基础设施。Engine 不知道具体渲染模式、Renderer 或 Tauri。
- `renderer/`：共享工具箱 `renderer-kit`（相机/输入/拾取契约/`ComputePass`/`ImGuiRenderer`）、单一产品渲染器 `truvis-renderer`（内聚 `ActiveRenderMode` 静态枚举 `RealtimeRt`/`Raster`/`OfflinePt`、`Dlss`、`SharedPostProcess`、拾取与描边）、sample Renderer、shader 和 `RendererClient` 接口。Truvis 与 Cornell App 共用完整的 `TruvisRenderer`。
- `app/`：Tauri Editor 与 standalone sample 的启动壳、Editor 与 Automation 的协议和通信端点，以及可注入 Renderer、运行在 RenderThread 上的产品业务 Client。Tauri `invoke/emit/AppHandle`、dialog、WebView、capabilities 和 timeout 只存在 App 主线程。

## 设计文档

1. [`分层与依赖边界.md`](design/分层与依赖边界.md)：顶层三层职责与依赖方向。
2. [`Shader 契约与集成.md`](design/Shader%20契约与集成.md)：Shader ABI、Rust binding、C ABI 与 CXX owner。
3. [`runtime-phase-contract.md`](design/runtime-phase-contract.md)：Runtime、RenderLoop、Renderer、Subsystem 的阶段能力。
4. [`帧执行与窗口生命周期.md`](design/帧执行与窗口生命周期.md)：启动、帧循环、resize、present 和关闭。
5. [`线程与同步.md`](design/线程与同步.md)：线程 owner、消息边界和 GPU 同步。
6. [`资源生命周期与显式销毁.md`](design/资源生命周期与显式销毁.md)：GPU/CPU 资源创建、重建、退役和销毁。
7. [`场景以及 World 划分.md`](design/场景以及%20World%20划分.md)：模型导入、Prefab 放入、节点编辑、按绑定上传和 GPU 场景对账。
8. [`RenderGraph 与帧内数据流.md`](design/RenderGraph%20与帧内数据流.md)：RenderGraph 资源访问、pass 顺序与提交。
9. [`render-configuration-and-temporal-state.md`](design/render-configuration-and-temporal-state.md)：配置、派生 frame state 与 temporal history。
10. [`realtime-raytracing-sampling.md`](design/realtime-raytracing-sampling.md)：Realtime RT、普通 NEE 和 PDF/MIS。
11. [`radiance-cache-and-debug.md`](design/radiance-cache-and-debug.md)：SHARC cache 与 debug 观测边界。
12. [`Editor 规范.md`](design/Editor%20规范.md)：Editor 状态权威、typed ports、背压和恢复。

## 面向人的问题切片

以下文档只有在用户明确要求时更新；普通代码改动和设计维护不触发 summary 更新。

- [`RenderRuntime 各阶段在做什么.md`](summary/RenderRuntime%20各阶段在做什么.md)：RenderRuntime 各阶段在做什么。
- [`RenderRuntime 下的对象层级.md`](summary/RenderRuntime%20下的对象层级.md)：Runtime、World、Renderer、Subsystem 的对象层级和 owner。
- [`点选操作如何实现.md`](summary/点选操作如何实现.md)：从鼠标点选到 GPU 查询、selection、描边和 Editor 通知。

每篇 summary 都标明核对基准和“解释性快照”性质，不作为实现唯一事实来源。

## 模块入口

- [`engine/README.md`](../engine/README.md)：Engine 目录与 crate 导航。
- [`truvis-asset`](../engine/runtime/e20-asset/truvis-asset/README.md) 定义资产身份、CPU 数据、模型导入和后台解码。
- [`truvis-world`](../engine/runtime/e30-world/truvis-world/README.md) 管理可编辑场景及 Prefab 实例化。
- [`truvis-render-runtime`](../engine/runtime/e40-render/truvis-render-runtime/README.md) 协调加载、登记、上传和 GPU 退役。
- [`cxx/README.md`](../cxx/README.md)：native project、CXX module、构建工具与 Rust binding。
- [`renderer/README.md`](../renderer/README.md)：Renderer 层职责和组成。
- [`renderer/truvis-renderer/README.md`](../renderer/truvis-renderer/README.md)：`TruvisRenderer`、RendererClient 注入边界和 pass 编排。
- [`renderer/shader/README.md`](../renderer/shader/README.md)：Renderer shader package、ABI 和 binding owner。
- [`app/README.md`](../app/README.md)：Tauri 和 standalone 启动壳。
- [`app/editor/README.md`](../app/editor/README.md)：Web Editor 构建与 Tauri transport。
- [`truvis-render-loop/README.md`](../engine/runtime/e50-render-loop/truvis-render-loop/README.md)：`RenderLoop`、`Renderer` trait 与渲染线程宿主。
- [`truvis-winit-host/README.md`](../engine/runtime/e60-platform/truvis-winit-host/README.md)：standalone 和 embedded winit 宿主。

## 全局约束

- `RenderRuntime` 聚合 `Gfx`、`GameWorld`、`BaseSceneServices`（按激活模式声明的 `BaseCapabilities` 启停 GPU Scene、TLAS、实例运动历史与天空重要性分布）、纯 CPU `AssetRegistry`、`AssetImports`、GPU 镜像 `GpuAssetSystem`、资源/绑定/计时 owner、present、command 和同步资源。
- Renderer 与渲染模式只通过 6 个阶段 context（`GpuResourceCtx` / `RenderInitCtx` / `RenderReconfigureCtx` / `RenderUpdateCtx` / `RenderPrepareCtx` / `RenderFrameCtx`）使用 Runtime 能力；App RenderThread Client 通过 `RendererClient` 在 init/update 借用场景、资产和导入入口。
- `TruvisRenderer` 使用静态 `ActiveRenderMode` 枚举（`RealtimeRt` / `Raster` / `OfflinePt`，默认实时光追，可通过 CLI `--mode` 或 UI 热切换，无环境变量/别名兼容），统一把参数保存在 `TruvisRendererSettings`，并共用 `SharedPostProcess`、`SelectionOutline` 与 `ViewportOverlay`。
- `AssetImports` 把后台导入结果登记到纯 CPU `AssetRegistry`；`GpuAssetSystem` 以 `SecondaryMap` 单向镜像到 GPU。`GameWorld` 只在放入时借用 Prefab，独立持有可编辑节点、纯 CPU 灯光与绑定。`BaseSceneServices` 从节点派生 GPU scene。
- Vulkan 对象只在 RenderThread 创建、使用和销毁。
- 窗口 owner 只有在 RenderThread 完成 Renderer/Runtime/Vulkan 回收后才销毁 child HWND。
- Shader owner 方向为 `engine <- renderer`，package manifest 是构建期 shader 依赖事实来源。
- workspace 根 `cxx/` 是唯一 native integration project；Rust binding 只消费 public C ABI。

## 文档维护

设计变化更新最接近的 design 文档和模块 README；实现偏离规范时记录偏差，不静默降低设计约束。
summary 是按请求维护的解释快照，不能因为代码改动自动更新。新增或修改跨模块能力前，先阅读本文、相关 design、模块 README 和规则文件。
