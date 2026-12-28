# Scene Sync 与 RenderWorld

> 类型：设计文档。本文定义 CPU scene、资源身份和 GPU scene mirror 之间的同步边界。

## 权威状态

Runtime 持有一组 World 和一个设备域内共享的 `AssetSystem`。`GameWorld` 保存节点、几何绑定、灯光和环境的权威状态，
`RenderWorld` 直接借用 `&GameWorld` 与 `&AssetSystem`，产出同一个场景的 GPU 表示。资源生命周期独立于 World。
`GpuSkyStore` 随 World 保存天空采样分布，HDRI 纹理属于共享资产。

## glTF 层级与 PrefabAsset

`PrefabAssetHandle` 指向共享的纯 CPU 模板。加载模板不修改任何 World。上层选择放入哪个
`GameWorld`、挂在哪个父节点下。每次放入都创建独立的运行时层级，只有实例化期间需要读取模板。

```mermaid
flowchart TD
    File["glTF / GLB"] -->|Import| Model["内部节点描述与子资源"]
    Model -->|Load| Prefab["PrefabAsset · 模板节点树"]
    Model -->|登记与加载| Assets["共享 Mesh、Material、Texture"]
    Prefab -->|Instantiate 时复制节点| World["GameWorld · 运行时节点树"]
    Prefab -->|模板绑定| Assets
    World -->|实例独立引用| Assets
    World -->|实例与最终世界变换| Render["RenderWorld · 扁平渲染实例"]
    Assets -->|Upload 与发布| Render
```

### Import 与 Load

- **Import** 由 worker 读取文件和必要的 buffer，校验有序单父森林与最终几何。`ImportedModel` 保留局部矩阵、空节点和全部 scene。无 scene 时用所有无父节点组成默认根集合。FBX 沿用 Assimp 的扁平输出，每个实例成为一个根，原世界矩阵作为 local。
- 一个 glTF mesh 生成一份 `MeshData`。每个 primitive 按原序占一个 Submesh 和一个材质槽。只有缺少材质的 primitive 才需要模型内共用的默认材质。
- **Load** 由 `AssetImports` 为模型和纹理各维护一张 `SlotMap`。派发时插入目标资产句柄，以生成的任务键关联后台请求。update 收到 `LoadResult` 后移除对应项并写回结果，成功和失败都只交付一次。登记前检查引用、槽数、参数、路径和最终材质总数。按模型局部索引登记一次 Mesh 和 Material，把节点的局部绑定解析为共享资产句柄。放弃临时索引表后，只有 `PrefabRecord.load` 持有 `LoadState<PrefabData>`。
- 模型按规范路径查重。纹理按外部路径或内嵌图片来源与颜色空间查重。模型中的全部材质引用都会发起或复用解码。重复请求返回原句柄或已有错误，共享材质的运行时编辑得以保留。
- `Ready` 表示可以读取节点和放入 World。纹理解码与 GPU 发布独立完成。必要数据错误阻止整包登记，可选贴图失败保留空绑定。失败记录不自动重试。

### Instantiate 与所有权

1. 上层临时借用 `&PrefabData`，选择默认 scene、指定 scene 或单个子树。默认 scene 未指定时取第一项。模板内的 `NodeId` 只用来索引这份节点表。
2. `GameWorld::instantiate` 先检查目标父节点、全部选中绑定和变换。每个根取 `placement * original_local`，后代保留原 local。父节点世界矩阵参与预检。非法输入不会写入任何节点。
3. 按原顺序建根，栈中携带新父句柄并逆序压入子节点。返回根的 `NodeHandle` 列表。`nodes` 和可选的 `mesh_instances` 使用同一个键，每个节点至多有一个 `MeshBinding`。
4. 借用结束后，World 只持有自己的层级、矩阵和资产句柄。节点可独立改绑或卸下几何。编辑共享材质会影响所有引用它的节点。模板、资产常驻，首期不做反向同步、自动卸载和重载。

### 从节点层级到渲染实例

层级中以节点的局部变换为权威状态。World 按 `world = parent_world * local` 计算世界矩阵，
编辑前检查整棵受影响子树，成功后立即更新世界矩阵。挂在节点上的 Mesh 实例使用派生的世界矩阵，
仍需满足有限、仿射且可求逆的约束。[编辑器](Editor%20规范.md)和 Gizmo 的修改也必须写回节点。

`RenderWorld` 按节点句柄读取扁平的最终变换和资产绑定，复用下文的就绪、对账和历史规则。
例如同一个汽车模板放入两次，移动第一辆车的空轮组节点只影响它的轮子。放入结束后，
两辆车也能继续独立编辑和渲染，引用相同轮胎 Mesh 的实例仍共享几何和 BLAS。

## 身份、材质表和就绪

- `AssetSystem` 持有 `MaterialTable`。材质注册成功同时交付 generational handle 与稳定 GPU slot。
  当前帧副本在 prepare 上传，之后才可提交使用该行的 pass。
- `RenderWorld` 持有每个 FIF 的 `MaterialSlotTable`。它为实例的 submesh 保存共享材质 slot，
  shader 由 instance 和 submesh 经该表定位 `MaterialTable`。
- 合法场景引用由上层提交。实例等待 mesh 的几何 buffer 和 BLAS 发布，随后进入 GPUScene、
  TLAS、draw cache 和拾取快照。材质 slot 在实例提交前已经存在。
- 材质所有未发布纹理通道都使用 null binding。AssetSystem 逐帧查询等待集合，只补写仍为空的通道；
  采样使用材质参数和对应通道的 shader 常量。材质和贴图内容变化保持 MaterialSlotTable 的索引。

## 最终状态对账

`GameWorld::changed_instances` 只交付去重后的 `NodeHandle`，包括删除前的旧 generation。
`RenderInstanceTable` 首次扫描所有绑定，之后合并变更和已就绪的等待项。先撤下删除、卸下和换 Mesh 的旧实例，
再按最终 Mesh、世界矩阵及材质序列对账。两次 prepare 之间改回原值时，保留原 slot 和运动历史。

`InstanceChanges` 区分结构、变换、材质绑定和实例汇总后的 Any-Hit 需求。结构或绑定变化更新间接表。
结构、变换或 Any-Hit 需求变化才使 TLAS 失效。各 World 只观察活跃材质的 `render_revision`。
共享颜色、发光和实际纹理绑定变化会刷新外观历史。单改 cutoff 无需重建 TLAS。

## Prepare 顺序

1. update 应用加载完成和上层编辑，GameWorld 收集变更身份。
2. AssetSystem 从全部节点绑定及当前天空提交实际需要的几何和贴图，已发布或在途的资源直接复用。模板本身无需上传。
   即使没有新增绑定，Runtime 也继续推进共享 transfer queue 和 mesh graphics timeline，纹理发布由 AssetSystem 接收，
   天空分布完成由 RenderWorld 接收。
3. Runtime 更新 bindless descriptor，录制当前 FIF 的 MaterialTable dirty rows。
4. RenderWorld 查询 GameWorld 和 AssetSystem，准备场景各表、TLAS、draw cache 和 scene root。
5. graphics submit 等待所发布 transfer 资源的 timeline，提交成功确认对应 FIF。RenderGraph 和同步拾取读取准备后的场景。

## 删除边界

上层保证下一次提交中的引用有效。移除纹理前，可在同一 tick 清空或替换相关材质和环境引用；
移除材质或 mesh 前，可改绑或移除相关实例。AssetSystem 的删除只处理目标资产自身的登记与退役。
已发布纹理的引用由上层通过普通材质或环境编辑调整。晚到的异步完成通过 generational handle 校验，
仅释放失效任务的结果。GPU 退役条件见[资源生命周期](资源生命周期与显式销毁.md)。

## FIF 与 capacity

每个 material buffer、scene buffer 和 instance buffer 维护 per-FIF 副本。本帧只写当前 label；落后副本在再次使用前补写最新目标。

`RenderInstanceTable` 只在最终 transform 改变时推进实例版本。dirty 集合保存尚需运动历史或 FIF
同步的 Active 身份；各副本记录上传的 current/previous 版本对。常规上传仅写不匹配的
`model/inv_model` 或 `prev_model`，不比较 staging 矩阵，不复制完整 instance 表。
结构 revision 仅控制集合、绑定布局与容量变化的完整上传；transform 仍更新 TLAS 和累计签名。

上传 submit 返回只确认 GPU 副本版本；主视图 render submit 返回才推进上一渲染帧 transform。
矩阵准备结果先由调用者持有，copy/barrier 完整录制后才移交 table；提交确认必须匹配
同一 FIF 和冻结的身份/版本。历史与副本确认均先整批校验，不允许后项违约留下部分推进。
已录制但未确认时拒绝再次 prepare，不能通过丢弃记录绕过 command/提交结果的处置。
相机历史使用同一提交边界。无主视图提交保留历史；present 失败不回滚已提交历史。
物体停止后继续保持 dirty，直到全部 FIF 都为 `(current, current)` 且渲染历史已追平。
新增/重新激活令 previous=current；buffer 重建只重写当前副本，保留 CPU 运动历史。

动态容量扩展必须同时更新 CPU mirror、GPU buffer、descriptor count 和当前 FIF 的上传路径。扩展不能改变已有 handle 语义，也不能在 GPU 仍使用旧 buffer 时直接销毁旧资源。

SceneBuffers 的 device/stage 成对交付；当前 FIF 安全点之后才替换旧 pair。替换产生的
完整上传需求必须保留到提交确认，不能只依赖一次 ensure_capacity 的临时返回值或 CPU
scene revision。后续准备中断时新 pair 仍有 owner，成功确认只清除当前 FIF 的需求。

## 实现入口

- [Prefab 数据结构](../../engine/runtime/e20-asset/truvis-asset/src/prefab.rs)
- [AssetImports](../../engine/runtime/e20-asset/truvis-asset/src/imports.rs)
- [AssetRegistry](../../engine/runtime/e20-asset/truvis-asset/src/registry.rs)
- [节点放入与编辑](../../engine/runtime/e30-world/truvis-world/src/game_world/nodes.rs)
- [GameWorld](../../engine/runtime/e30-world/truvis-world/src/game_world/mod.rs)
- [GpuAssetSystem](../../engine/runtime/e40-render/truvis-render-runtime/src/assets/mod.rs)
- [GpuMaterialStore](../../engine/runtime/e40-render/truvis-render-runtime/src/assets/material_table.rs)
- [BaseSceneServices / BaseSceneView](../../engine/runtime/e40-render/truvis-render-runtime/src/base_scene/mod.rs)
- [RenderInstanceTable](../../engine/runtime/e40-render/truvis-render-runtime/src/base_scene/render_instance_table.rs)

`BaseSceneView`（具体类型，无多余 trait）只暴露当前 FIF 可安全使用的 scene root、TLAS、slot 映射和天空倍率。源资产、实例编辑和 GPU 同步只发生在各自的 Runtime phase。

## 版本语义

CPU 句柄的 generation 防止槽位复用后旧引用命中新对象。编辑器使用 World 编辑版本与资产登记和编辑版本之和，
贴图解码与发布不推进该版本。渲染端按最终值维护材质、变换、TLAS 和外观版本。
每份 FIF 的已上传版本与上次主视图提交的历史分别确认。

## 变更检查

- 新资源是否先进入 CPU owner 再进入 RenderWorld？
- GPU slot 是否能从 CPU handle 安全反查？
- 实例是否在 mesh 和该帧材质表有效之后提交？
- 删除是否记录完整 generational handle 并在局部对账中退役？
- late completion 是否会重新 publish stale handle？
- 新 buffer capacity 是否同步 descriptor 和每个 FIF？

## 非目标

本文不定义完整 glTF/FBX importer 格式，不描述具体 RenderGraph pass，也不把当前支持范围写成未来能力承诺。

资源导入、CPU scene mutation 和 GPU upload 分属不同阶段；需要解释某个协议或 UI 恢复行为时链接 Editor design，而不在此复制。

## 灯光与环境参数编辑

`GameWorld::update_light` 按 patch 合并当前三张灯光表；位置 Gizmo 复用该入口。
所有候选值校验后一次写入，失败和 no-op 不推进 light/scene revision。
Area 以 center/half_u/half_v 为权威，旋转和尺寸不另存缓存。

`SceneSkyState` 拥有 enabled、texture、brightness 和语义 revision；有效倍率为 enabled ? brightness : 0。
prepare 将倍率和 Sky revision 写入当前 FIF 的 CPU 渲染投影，通过 `BaseSceneView` 只读提供给 pass，
仍使用已有 RT push constant，不增加 shader ABI。关闭环境保留纹理资源，亮度改变不重建 importance distribution。
Sky 语义 revision 与异步 distribution 发布版本独立，均参与各自消费者的历史判定。
