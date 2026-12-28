# RenderGraph 与帧内数据流

> 类型：设计文档。本文定义 RenderGraph 的资源声明、pass 顺序和提交边界，不描述具体 RT 算法。

## 机制定位

RenderGraph 是单帧内的资源访问和同步计划。它不拥有跨帧业务状态，也不替代 RenderRuntime、RenderWorld 或 Renderer 的资源 owner。

```mermaid
flowchart LR
    Runtime["RenderRuntimeRenderCtx"] --> Import["import present / scene / targets"]
    Renderer["Renderer"] --> Order["explicit pass order"]
    Import --> Graph["RenderGraph"]
    Order --> Graph
    Graph --> Compile["state / barrier plan"]
    Compile --> Submit["command recording + queue submit"]
```

Runtime 提供当前 frame label、scene view、present image 和同步上下文；Renderer 按业务顺序把 subsystem pass 加入 graph。

## 资源职责

- swapchain image 和 present target 由 Runtime/Presenter owner 管理，graph 只借用当前帧访问。
- RenderWorld scene root、TLAS、draw cache 和 binding 由 Runtime/RenderWorld 管理，graph 只读取。
- realtime/offline target、selection mask、GUI target 由对应 Renderer subsystem 管理。
- graph 内 image state、usage、layout 和 barrier plan 属于本帧 graph，不是长期配置。

导入同一资源时必须保持唯一 owner 和明确的初始 state；graph adapter 不应复制 image/view 或延长 wrapper 生命周期。

当前以完整 image handle 为状态跟踪单位，同一 graph 不得重复 import 同一物理 handle，
即使使用不同 view；pass/export 必须引用已登记资源。跨 graph 的 handle 身份与 native owner
存活仍是调用方契约，不能由 SlotMap membership 校验替代。

execute 在开始 graph 命令录制前解析全部导入，拒绝失效 image/view、错误来源配对、原始
image format 不符和不同逻辑 handle 指向同一 native image。查询集合在录制期间必须稳定；
检查当时的 CPU/native 身份不等于证明 GPU 使用已经完成，也不转移 native 生命周期责任。

## Pass 顺序

Renderer 负责显式决定顺序。典型路径是：

```text
Realtime HDR / Offline 累计结果
-> DLSS / upscale（Realtime 按需）
-> histogram clear / build / exposure reduce-adapt（Auto、Final、未锁定时）
-> exposure / color grading / tone mapping / SDR dithering（同一 SDR pass）
-> resolve 到 present image
-> selection outline / viewport overlay / ImGui
-> present
```

实际 pass 可能按 RenderMode 变化。顺序的设计依据是读写依赖和最终输出契约，不是 subsystem 注册顺序。

`SharedPostProcessSubsystem` 在当前 `main_graph` 中统一接收任意激活渲染模式返回的 `Option<ModeHdrOutput>`，随后写入
唯一的公用 per-FIF SDR target（`shared-sdr-target`）；返回 `None` 时执行确定黑屏清理而不推进曝光。
测光 pass 的 clear→原子 histogram→reduce 以及曝光 history→SDR 读依赖均用 image access 声明；
曝光历史以 compute read/write 状态导入和导出，涵盖上一帧归约写和显示读取。不能仅凭 FIF slot
等待或同队列提交顺序省略内存依赖。新增功能没有扩展 RenderGraph buffer 跟踪，也没有额外 queue submit。
`main_graph` 在录制完毕并生成提交信息后结束作用域，释放资源借用，再构建 `present_graph`（timeline signal + `ResolvePass` + `SelectionOutlineSubsystem` + `ViewportOverlay` + `ImGui`）；GPU 资源仍由各自 owner 持有。

Color Grading 通过 112 字节 SDR push constant 接收白平衡三行矩阵、对比度、饱和度和分区增益；
矩阵行按 16 字节边界排列，不新增 descriptor、pass、资源或同步。测光始终读取原始 HDR。

SDR pass 输出显示线性 RGB，由现有 sRGB attachment 编码。Dithering 先使用准确 sRGB 函数编码，
加入 ±0.5/255 的固定空间噪声，再解码回线性，因此不能在 resolve 中再次手工 gamma 编码。
输入和输出尺寸通过各自的实际 extent 传递，SDR dispatch 与 OOB 检查依据 destination extent。

RT、raster 和 GUI 可以共享 scene view，但不能把“加入 graph”理解为资源所有权转移。每个 pass 只声明自己需要的读写范围。

Viewport overlay 在两种 RenderMode 的主图 resolve 和 selection outline 后使用同一编排入口。
一个无深度 alpha pass 按灯光辅助线框、图标、transform gizmo、坐标 gizmo 顺序绘制；
仅对 present image 声明 COLOR_ATTACHMENT_READ_WRITE，使用 LOAD/STORE，不读取深度、不写累计历史。
投影和 CPU 命中共用最终 viewport 物理像素快照，辅助线段裁剪 near plane 后才展开。
`ViewportOverlaySubsystem` 独占 pipeline 与 FIF vertex buffer，当前 label 等待完成后才上传或扩容，pass 不自行提交。
GPU 上传只消费最终 CPU 顶点，不再修补选中颜色或追加语义数据。

## 状态推导

Graph compile 根据资源访问声明推导 image layout、access mask、stage 和 barrier。pass 不应手写依赖上一 pass 的偶然 layout；需要跨 graph 或跨帧的同步由 Runtime timeline、present semaphore 或资源 registry 负责。

同一 pass 对同一 image 的多次声明使用一个共同 layout，stage/access 取并集；不允许用
声明先后顺序表示 pass 内的 layout 转换。pass 内部多次 draw/dispatch 的依赖由 pass 录制者
保证；graph 的 pass 前 barrier 不提供 pass 内部同步。

连续只读访问增加 stage/access 时仍需依赖链；只读状态的 CPU 并集不代表新增消费者已经
获得可见性。导出和普通 pass 使用相同的屏障判定，等状态写入仍需依赖。当前 graph 统一
跟踪并转换全部 mip/layer，导入者必须保证其初始 layout 一致；不同子资源的独立 layout
不在本模型能力内。

present image 在 graph 中完成最终写入后交给 present queue。present queue 的等待关系由 Runtime/Presenter 设置，不能由 GUI pass 私自提交。

一个 graph 的 semaphore 声明属于一个提交 batch。同 handle 的 wait 合并作用域，timeline
取最大等待下限；同值 signal 合并，不同 signal 值或 binary/timeline 声明冲突拒绝编译。
这不验证 native 类型、当前计数或 queue 能力，也不能表达 batch 内部多个完成里程碑。

## 数据流边界

```text
GameWorld final state
-> RenderRuntime::prepare_base
-> BaseSceneView / per-frame data
-> Renderer::render
-> RenderGraph passes
-> queue submission
-> present
```

prepare 生成 GPU scene 与模式 `RenderWorld` 快照；render 阶段不再修改 CPU scene。拾取查询通过 per-FIF `PickReadbackRing` 随本帧图异步执行并在后续帧 `update` 回收。

## 失败与当前边界

窗口尺寸为零或没有 acquired image 时跳过依赖 present 的 graph。资源未 ready 时由 RenderWorld 提供 fallback 或跳过对应 draw；graph 不负责 asset decode 和 readiness policy。

录制失败可能留下部分 command；调用方必须丢弃失败结果，不得继续提交。Graph 不负责
捕获异常、重置 command 或恢复 Runtime 状态。提交信息只投影同步声明，不能证明 command
已完整录制并 end；native 资源由原 owner 保持存活，直至 GPU 使用完成。

编译计划固定了 import 初始状态和 semaphore 声明，不回写长期资源状态。重复使用前必须
重新满足这些前置，不能直接复用已消费的 binary 信号或已提交的 timeline signal 值。

transient image/buffer aliasing 不是当前架构的默认资源类别。新增 transient owner 时必须补充生命周期、alias barrier 和 shutdown 契约，而不能只扩展 graph API。

## 设计不变量

- Renderer 决定 pass 顺序，RenderLoop 不动态发现 pass。
- Graph 只描述单帧访问与同步，不拥有业务状态。
- 每个 imported resource 保持唯一长期 owner。
- prepare、queue submit、timeline complete、present 是不同事件。
- pass 不能绕过 graph 直接创建跨帧共享资源。

## 实现入口

- [`truvis-render-graph`](../../engine/runtime/e40-render/truvis-render-graph/README.md)
- [`truvis-renderer`](../../renderer/truvis-renderer/README.md)
- [`context.rs`](../../engine/runtime/e40-render/truvis-render-runtime/src/context.rs)
- [`selection_outline.rs`](../../renderer/truvis-renderer/src/effects/selection_outline.rs)

## 资源访问原则

pass adapter 应在最靠近调用点声明资源用途，避免一个“万能 target”同时代表 color、depth、storage 和 present。这样 graph 才能推导准确的状态转换，也方便审查未使用的写入。

如果两个 pass 共享资源，文档应说明共享的是访问视图还是长期 owner。共享 view 不代表共享销毁责任。

## 调试与验证

Graph debug dump 适合检查 pass 顺序、resource state 和 barrier plan；它不能证明 shader 算法或最终像素正确。RenderGraph 编译通过也不替代 GPU validation。

新增 pass 时至少检查：输入资源是否在 prepare 后可见、输出是否被后续 pass消费、layout 是否由 graph 推导、queue ownership 是否有明确提交方。

## 变更检查

- pass 是否由正确的 Renderer 决定加入？
- 是否有重复 import 或隐式 image owner？
- graph 内是否混入跨帧状态？
- present image 是否只由 Presenter 提交？
- no-present 分支是否安全跳过？
- resize 后旧 target 是否脱离 graph？

## 非目标

本文不规定 RenderGraph 的内部容器实现、transient aliasing 的未来 API，也不保存某一帧调试 dump。
