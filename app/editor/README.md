# Web Editor

`app/editor/web` 是 Truvis 的 React/TypeScript Tauri WebView 页面。`GameWorld` 持有节点、灯光和环境，`AssetSystem` 持有共享资产。
Web 只保存可丢弃的 scene、selection 和 material 投影。

## 边界

- `app/editor/truvis-editor-bridge`：Rust DTO、每请求 oneshot reply，以及 Frontend/Renderer 两端的有界 channel。
- `app/editor/web`：Vite + React + TypeScript 页面；真实 backend 只通过 Tauri invoke/event 访问。
- `../truvis-app/src/editor_ipc.rs`：Tauri request、notification dispatcher、两秒 timeout 和 shutdown owner。
- [editor_controller.rs](../truvis-app/src/client/editor_controller.rs) 在 RenderThread 处理 Editor 请求、回复和通知。
- [scene_adapter.rs](../truvis-app/src/client/scene_adapter.rs) 提供 Editor 与 Automation 共用的身份解析、场景查询和材质写入。
- `app/truvis-app/src/client/desktop_command.rs`：RenderThread Client 中的本地特权命令消费者，不属于通用 Editor DTO。

```text
Tauri WebView
  -> truvis_app::editor_ipc
       -> frontend EditorEndpoint
            <bounded in-process channels>
       -> TruvisAppClient (RenderThread)
            -> EditorController / DesktopCommandController / SceneInitializer
                 -> GameWorld / AssetSystem / AssetImports
```

Bridge、Renderer 和 RenderThread Client 都禁止依赖 Tauri。`EditorIpc` 不解释领域请求；controller 不实现
`SubsystemLifecycle`。

## 协议与 IPC

Rust 协议类型定义在 `app/editor/truvis-editor-bridge/src/protocol/`，TypeScript 位于
`app/editor/web/src/protocol/generated/`，由 `ts-rs` 生成，禁止手工修改。`EndpointConfig::connect` 为 Editor 和 Automation 分别创建请求与通知队列。以下为 Editor 端点的配置。

- request inbox 容量为 `256`，每个 request 携带独立 oneshot reply。
- `EditorController` 在 update 阶段消费请求。每帧最多接收 `32` 条，耗时达到 `500 μs` 后不再接收下一条。
- notification outbox 容量为 `64`，队列满时允许丢弃。
- `../truvis-app/capabilities/main-editor.json` 只允许 `main` WebView listen/unlisten notification event。
- 页面保留一秒 `scene_version` 与 selection 轮询，以恢复刷新或事件丢失造成的投影失效。
- session cleanup 使旧查询序号失效，并阻止旧 connect/poll 链继续刷新；StrictMode 再次 setup 后仍保持该隔离。
- Inspector slider 的 pointerup/keyup/blur 共享一次值去重；新的 focus/交互会重新允许提交，避免重复 IPC 又保留失败重试。
- 数值输入保留字符串草稿；空值、非有限值和 min/max 越界不提交，整数字段另检查整数。step 只控制微调步长，不限制手输精度；Enter 与失焦共用提交路径。Alpha Cutoff 允许 World 规定的非负大于 1 值。
- native viewport cleanup 在途矩形完成后再发送零矩形，避免旧布局回包重新覆盖隐藏状态。

`Choose HDRI` 是 Tauri-only 平台动作：完整 `PathBuf` 只经过 App 主线程与 RenderThread Client 之间的私有队列，WebView
只接收文件名和 accepted/cancelled/error。accepted 不表示 decode、GPU upload 或 Alias distribution 已完成。

## Instance Inspector

Instance Inspector 的 `World Transform` 以只读 Location / Rotation / Scale 显示，Location 沿用世界单位，
Rotation 为 intrinsic XYZ Euler 角度。矩阵分解及角度转换由 `truvis-world` 完成，Web 和 app-client
不进行矩阵分解。无法可靠分解时仅显示该分组的提示，Mesh 和 Material Bindings 仍可查看。
`?mock=1` 的最后一个 instance 提供不可分解示例，其余 instance 提供正常 TRS 投影。

## Scene 列表与参数编辑

`useEditorSession` 聚合有界分页，ScenePanel 默认显示 MeshInstance、Point、Spot、Area 和唯一 Environment 条目。
`All / Lights / MeshInstance` 与名称搜索仅过滤列表，Lights 包含 HDRI，不改变渲染可见性。
Web 的 `inspectedObject` 独立于 Renderer selection；左栏不修改 Gizmo 选择，实际视口选择变化才切换 Inspector。
Instance 材质始终从当前 bindings 选择，默认首项或视口命中的 submesh。

Light Inspector 编辑位置、线性 RGB 发光值，以及 Spot 方向/锥角、Area 朝向/宽高。
字段 patch 合并 World 最新值，不会用旧详情覆盖 Gizmo 位置；失败保留草稿，迟到回包受身份和字段 revision 保护。
Area 半轴仍是权威，无法可靠分解时只禁止形状编辑。
Environment Inspector 查询当前纹理文件名与 CPU 加载状态，复用顶部 Tauri 换图动作，并编辑启用和亮度。
CPU Ready 和 command applied 均不代表 GPU 上传或画面完成。独立浏览器 `?mock=1` 提供三类灯光和环境编辑示例，文件选择只在桌面可用。

## 构建与开发

从仓库根目录执行：

```powershell
just editor-web
just editor-web-dev
```

两个命令都会先从 Rust DTO 生成 TypeScript。`editor-web` 构建 Tauri `frontendDist` 加载的生产资源；
`editor-web-dev` 启动 Vite。独立浏览器只支持 `?mock=1`，不访问真实 Renderer。

完整所有权、背压和关闭顺序见
[`docs/design/Editor 规范.md`](../../docs/design/Editor%20规范.md)。
