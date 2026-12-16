# renderer

`renderer/` 放置构建在通用 Engine 之上的具体 Renderer、Subsystem、RenderGraph pass、shader 和产品控件。
该层可以依赖 `engine/`，但不能依赖 Tauri、WebView 或 `app/`。

当前 `truvis-renderer` 拥有 Truvis 产品 Renderer 和 App Client 注入边界；[`renderer-kit`](renderer-kit/README.md) 提供共享类型和图像分配，
[`renderer-passes`](renderer-passes/README.md) 录制具体 GPU 工作，[`renderer-subsystems`](renderer-subsystems/README.md) 持有算法资源与历史。
[`renderer-imgui`](renderer-imgui/README.md) 提供 ImGui 集成和共享控件。[`renderer-dlss`](renderer-dlss/README.md) 提供主视图 DLSS 配置和 SR/RR pass。`renderer/samples/*` 分别拥有 Triangle 与 ShaderToy Renderer。
具体 Renderer 决定 ImGui 的输入消费：UI 捕获按下/滚轮意图时，坐标和按键释放仍须
更新 InputManager，避免返回 viewport 后留下旧位置或按下状态；失焦/resize 继续取消交互。
Triangle/ShaderToy 的 graphics pass 与共用 ImGui pipeline 在 resize 安全点核对 present format，
仅格式变化才重建；viewport/scissor 继续使用当前尺寸，不因普通尺寸变化重建 pipeline。
两个 sample pass 把 pipeline layout 唯一持有权移交给 `GfxGraphicsPipeline`，不另存仅用于销毁的 Rc；
未提交的构造失败和正常销毁都沿同一底层 owner 回收。格式替换先创建候选，成功后才销毁旧 pipeline。
Truvis Tauri App 与 Cornell standalone App 共用完整的 `TruvisRenderer`，场景来自 App 层共享模块。
`renderer/shader` 保存 Renderer shader、ABI 与 binding。
Native CXX project 与 Rust FFI binding 统一位于 [`../cxx/`](../cxx/README.md)，不镜像 Renderer 物理分层。
