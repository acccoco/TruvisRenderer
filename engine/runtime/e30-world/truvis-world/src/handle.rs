use slotmap::new_key_type;

new_key_type! {
    /// 节点及可选几何的共同身份，仅在所属 World 和本代节点存活期间有效。
    pub struct NodeHandle;

    /// `GameWorld` 内 live light 的 runtime 身份。
    ///
    /// 该 handle 标识某一类 CPU 侧光源记录；point / spot / area light 分别存放在独立
    /// `SlotMap` 中，因此 handle 只应回到创建它的 light map 查询。光源上传、GPU buffer
    /// 布局和 shader 可见访问仍由 render-side `RenderWorld` / shader `GpuScene` ABI 负责。
    pub struct LightHandle;
}

/// 灯光身份必须包含所属存储；不同 light map 的 SlotMap key 可以相同。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LightTarget {
    Point(LightHandle),
    Spot(LightHandle),
    Area(LightHandle),
}
