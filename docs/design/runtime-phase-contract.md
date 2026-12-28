# Runtime Phase Contract

> 类型：设计文档。本文定义 Runtime、RenderLoop、Renderer 和 Subsystem 的阶段能力边界。

## 核心关系

`RenderLoop` 是唯一固定帧执行器，`RenderRuntime` 提供阶段化能力，具体 Renderer 负责业务组合。

```mermaid
flowchart TB
    Loop["RenderLoop\n固定顺序"] --> Runtime["RenderRuntime\n资源与 GPU 快照 owner"]
    Loop --> Renderer["dyn Renderer\n业务组合 owner"]
    Renderer --> Subsystem["Renderer-owned Subsystem"]
    Runtime --> Ctx["typed phase Ctx"]
    Ctx --> Renderer
```

Runtime 不感知 GUI、selection outline、具体 RT subsystem 或 Editor controller。Renderer 不长期保存完整 Runtime owner，只在当前 phase 借用窄化 context。

## Runtime 阶段

| 阶段 | 责任 | 上层能力 |
|---|---|---|
| `init_after_window` | 创建 surface、swapchain 和 present owner | `RenderRuntimeInitCtx` |
| `begin_frame` | 时间快照、FIF 等待、命令池重置、延迟释放 | 无公开 ctx |
| `reconfigure` | 帧间 GPU idle 安全点切换激活模式与底座 `BaseCapabilities` | `RenderRuntimeReconfigureCtx` |
| `update_phase` | 同步 frame state、获取 present image、应用资产加载完成、提供 `completed_frame_id` | `RenderRuntimeUpdateCtx` |
| `prepare_base` | 同步资产（BLAS 按需）与底座 `BaseSceneServices` | 无直接公开 ctx |
| `prepare_render_world` | 增量同步激活模式的 `ModeRenderWorld`、上传异步拾取查询、准备公用描边绘制列表 | `RenderRuntimePrepareCtx` |
| `render_phase` | 提供只读 `BaseSceneView`、present 和 timing 视图 | `RenderRuntimeRenderCtx` |
| `present` | 提交 present queue | 无公开 ctx |
| `end_frame` | 推进 frame id 和 FIF label | 无公开 ctx |
| `shutdown` | Runtime destroy 前释放上层资源 | `RenderRuntimeShutdownCtx` |

`sync_render_extent` 是 update 后的内部尺寸收敛点；若尺寸变化，它先等待 GPU idle，
再返回 resize context，由 Renderer 重建相关资源。DLSS 配置与 optimal extent 属于 Renderer。

## Renderer 阶段

Renderer hook 与 Runtime phase 一一对应但不等价：

- `init` 创建 Renderer-owned 状态和子系统资源。
- `on_input` 消费输入并决定 camera、GUI 和业务命令的优先级。
- `initial_base_capabilities` / `has_pending_reconfigure` / `reconfigure` 声明启动能力并在帧间 GPU idle 安全点完成模式热切换。
- `update` 开头零阻塞回收已完成 GPU 帧的异步拾取结果，再修改 CPU scene、camera、配置和 Editor 请求。
- `render_frame_input` 提供当前/上一主视图与 jitter 快照，Runtime 在 `prepare_base` 中读取。
- `prepare_render_world` 在底座 `prepare_base` 后同步激活模式的 `ModeRenderWorld`、上传本帧拾取查询，并从权威 `GameWorld` + `AssetSystem` 收集选中描边绘制指令。
- `render` 创建 RenderGraph 并决定 pass 顺序。
- `render` 返回本帧主视图是否已使用 prepare 场景快照并完成 submit；Loop 随即调用
  `RenderRuntime::finish_rendered_frame` 确认实例历史，然后进入 present。
- `on_resize` 传播窗口尺寸变化。
- `on_scale_factor_changed` 在帧间 GPU idle 后传播最终窗口 DPI；复用资源重建 Ctx，
  允许物理尺寸不变时更新字体等 Renderer 资源，不改变主视图历史或调用全部 resize 子系统。
- `shutdown` 在 Runtime 销毁前释放 Renderer-owned GPU 资源。

## 主体 Renderer 的帧快照

`TruvisRenderer::update` 完成交互和 World mutation 后，保存本帧 `RenderView` 及 CPU overlay 展示快照。
`render_frame_input`、主图 prepare、overlay 和 Offline 累计签名使用该视图；异步拾取结果在后续帧 `update` 阶段回收后生效。
网格 picking 命中通过统一 selection 提交入口清除旧 gizmo，render 依据最终 selection 生成顶点，不访问 World。
每帧输入只消费一次，展示可在 mutation 后刷新；上传不修改展示语义。

上传提交与主视图提交分别确认：前者推进当前 FIF 的数据版本，后者推进相机/实例运动历史。
无 TLAS 的清屏帧、仅 overlay/present 和不消费 Runtime scene 的示例返回 false；无需等待 GPU
执行完成，也不以 present 成功为确认条件。同一 prepare 只允许同帧确认一次，source 保持冻结。

`on_resize` 比较实际输出 extent：仅 DLSS 内部尺寸变化继续更新渲染资源，但保留拖动和 CPU overlay。
原生 `publish_resize` 同时投递 Resized 输入，覆盖最小化或变尺寸后回到原尺寸的取消行为。
输出 extent 变化清空输入、拖动和旧展示；present format 变化仅重建 overlay pipeline。零尺寸不执行 overlay 投影、上传或 draw。

## Ctx 裁剪

```mermaid
flowchart LR
    Runtime --> Update["UpdateCtx\nCPU mutation"]
    Runtime --> Ray["RayCastCtx\n同步查询"]
    Runtime --> Render["RenderCtx\n只读 GPU scene"]
    Runtime --> Resize["ResizeCtx\n重建窗口资源"]
    Runtime --> Shutdown["ShutdownCtx\n显式释放"]
```

Ctx 的生命周期限制能力可见性，也限制资源借用跨阶段保存。`RenderRuntimeRenderCtx` 不提供 CPU scene 可变访问；`RenderRuntimeRayCastCtx` 不承担一般渲染工作。

这里的只读约束针对 CPU scene 与私有 GPU scene owner，不是完整的 Vulkan 权限沙箱。
Runtime render Ctx 仍提供 device/resource/queue；SubsystemRenderCtx 不转发未使用的
device/device-info/timeline，但保留资源和队列能力，例如 ImGui 在 prepare_render_data 中扩容并
写入当前 FIF mesh。init/resize 仍暴露可变 FrameRenderState，能绕过尺寸请求入口；
保持尺寸收敛顺序目前部分依赖调用契约。进一步裁剪须结合 Renderer 资源使用者复核，
不能直接删字段或把所有 GPU 分配能力改成不可变就声称安全。

## Subsystem 组合

`SubsystemLifecycle` 只约束 init、resize、shutdown。输入处理、UI frame build、prepare data 和 pass contribution 仍由具体 Renderer 显式调用。

不存在 visitor、动态注册表或由 RenderLoop 自动发现的子系统。这样做是为了让 pass 顺序、资源 owner 和释放顺序可直接阅读。

## 设计不变量

- update 可以改变 CPU 语义状态，render 只能读取 prepare 后的 GPU 状态。
- prepare 是 CPU scene 到 GPU scene 的语义翻译边界。
- 异步拾取通过 per-FIF `PickReadbackRing` 零阻塞提交与回收，不在渲染线程使用阻塞 fence。
- Renderer 决定具体 pass 顺序，Runtime 不反向编排产品能力。
- Renderer/Subsystem 资源必须在 Runtime destroy 之前显式释放。

## 实现入口

- [`runtime.rs`](../../engine/runtime/e40-render/truvis-render-runtime/src/runtime.rs)
- [`context.rs`](../../engine/runtime/e40-render/truvis-render-runtime/src/context.rs)
- [`renderer.rs`](../../engine/runtime/e50-render-loop/truvis-render-loop/src/renderer.rs)
- [`renderer-kit`](../../renderer/renderer-kit/README.md)

## 能力矩阵

| 能力 | update | prepare_base | prepare_render_world | render | shutdown |
|---|---:|---:|---:|---:|---:|
| 修改 CPU scene | 是 | 否 | 否 | 否 | 仅清理 |
| 读取 GPU scene | 间接 / 回收拾取 | 构建 | 只读 / 上传查询 | 只读 | 释放 |
| 异步拾取 | 回收结果 | 否 | 入队上传 | 录制 pass | 释放 |
| 加入 RenderGraph | 否 | 否 | 否 | 是 | 否 |
| 释放 Renderer 资源 | 否 | 否 | 否 | 否 | 是 |

这张矩阵用于判断 API 应该放在哪个 Ctx，而不是用于描述具体 Renderer 的所有操作。若一个操作需要同时改变 CPU scene 和录制 GPU pass，应拆成两个明确阶段。

## 失败语义

phase 返回值表达当前阶段能否继续，而不是替上层猜测最终画面结果。resize 返回 `None` 只表示没有需要传播的 Runtime resize；它不表示 Renderer resource 一定已同步。

Runtime 错误应在 RenderLoop 的阶段边界处理。Renderer 不应在 render hook 中补做 update 或 prepare，也不应通过 catch error 隐藏 phase 顺序错误。

当前实现偏差：Loop 不在每个阶段捕获 panic；失败直接退到线程外层，未必执行完整
shutdown。提交成功前不确认上传/历史，signal 或 present 未正常返回时不推进帧号；
已经确认的上传或主视图历史不因后续 present 失败回滚。这里的确认表示提交事实，
不表示 GPU 完成或图像已经显示。完整错误退场需补齐 owner 完成信息后再设计。

## 变更检查

- 新 API 属于哪个 phase？
- 它需要可变 world、GPU readback 还是只读 scene view？
- 是否可能被 Renderer 长期保存？
- 是否会改变 RenderGraph pass 顺序？
- shutdown 时是否仍需要 Runtime owner？

阶段扩展后同时更新 Ctx、RenderLoop 调用链、Renderer trait 和对应 summary；summary 只有用户主动要求时才更新。

## 非目标

本文不描述每个 pass 的 shader 算法，不定义 UI 输入消费顺序，也不规定某个 Renderer 必须使用所有 phase hook。
