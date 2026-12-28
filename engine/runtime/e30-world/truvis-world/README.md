# truvis-world

`GameWorld` 持有节点层级、可选几何绑定、纯 CPU `glam::Vec3` 灯光和环境（无 shader-binding 依赖或 `_padding` 字段）。`NodeHandle` 同时索引节点和独立绑定表。
资产由 `truvis-asset::AssetRegistry` 管理。World 仅保留共享 Mesh 和 Material 句柄。

- [game_world/nodes.rs](src/game_world/nodes.rs) 提供节点创建、Prefab 放入、改名、挂接和卸下 Mesh、变换与删除子树。
  `instantiate` 借用模板并预检所选范围，按原顺序返回新根。`set_mesh` 需要实际 Submesh 数量，调用方先核对资产身份。
- 父节点编辑成功后立即传播到子树。`take_instance_changes` 交付受影响的节点身份，包含已删除的旧 generation。
- [handle.rs](src/handle.rs) 定义节点和灯光身份，资源身份由 `truvis-asset` 定义，GPU slot 由渲染 owner 分配。
- [transform.rs](src/transform.rs) 定义变换表示。[lights.rs](src/game_world/lights.rs) 和 [sky.rs](src/game_world/sky.rs) 分别处理灯光与天空。
- `GameWorld::update_light` 合并完整 patch 后校验并提交。位置编辑复用这一入口。
  `SceneSkyState` 保存贴图引用、亮度、启用状态和语义版本。

共享资产、加载任务及 GPU scene 由 Runtime 内各自的 owner 管理。上层决定替换或移除引用，
独立提交场景编辑和资产删除。相关生命周期见[场景同步设计](../../../../docs/design/场景以及%20World%20划分.md)。
