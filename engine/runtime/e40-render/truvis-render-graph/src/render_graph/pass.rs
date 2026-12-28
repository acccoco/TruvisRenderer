use slotmap::SecondaryMap;

use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::resources::image::GfxImage;
use truvis_gfx::resources::image_view::GfxImageView;

use crate::image_registry::{GfxImageHandle, GfxImageRegistry, GfxImageViewHandle};
use crate::render_graph::{RgImageHandle, RgImageState};

/// Pass 执行时的上下文，提供物理资源查询与命令缓冲录制入口。
pub struct RgPassContext<'a> {
    pub cmd: &'a GfxCommandBuffer,
    pub images: &'a GfxImageRegistry,
    /// 录制前核验后的物理查询表；无 view 的导入保留 None。
    pub(crate) image_handles: &'a SecondaryMap<RgImageHandle, (GfxImageHandle, Option<GfxImageViewHandle>)>,
}

impl<'a> RgPassContext<'a> {
    #[inline]
    pub fn get_image_and_view_handle(&self, handle: RgImageHandle) -> Option<(GfxImageHandle, GfxImageViewHandle)> {
        let (image, view) = self.image_handles.get(handle)?;
        Some((*image, (*view)?))
    }

    #[inline]
    pub fn get_image_handle(&self, handle: RgImageHandle) -> Option<GfxImageHandle> {
        self.image_handles.get(handle).map(|(h, _)| *h)
    }

    #[inline]
    pub fn get_image_view_handle(&self, handle: RgImageHandle) -> Option<GfxImageViewHandle> {
        self.image_handles.get(handle).and_then(|(_, view)| *view)
    }

    #[inline]
    pub fn get_image(&self, handle: RgImageHandle) -> Option<&GfxImage> {
        self.images.get_image(self.get_image_handle(handle)?)
    }

    #[inline]
    pub fn get_image_view(&self, handle: RgImageHandle) -> Option<&GfxImageView> {
        self.images.get_image_view(self.get_image_view_handle(handle)?)
    }

    #[inline]
    pub fn get_image_and_view(&self, handle: RgImageHandle) -> Option<(&GfxImage, &GfxImageView)> {
        let (image_handle, view_handle) = self.get_image_and_view_handle(handle)?;
        Some((self.images.get_image(image_handle)?, self.images.get_image_view(view_handle)?))
    }
}

/// Pass 构建器，在 Setup 阶段声明资源读写依赖。
pub struct RgPassBuilder {
    #[allow(dead_code)]
    pub(crate) name: String,
    pub(crate) image_reads: Vec<(RgImageHandle, RgImageState)>,
    pub(crate) image_writes: Vec<(RgImageHandle, RgImageState)>,
}

impl RgPassBuilder {
    #[inline]
    pub fn read_image(&mut self, handle: RgImageHandle, state: RgImageState) -> RgImageHandle {
        self.image_reads.push((handle, state));
        handle
    }

    pub fn write_image(&mut self, handle: RgImageHandle, state: RgImageState) -> RgImageHandle {
        self.image_writes.push((handle, state));
        handle
    }

    pub fn read_write_image(&mut self, handle: RgImageHandle, state: RgImageState) -> RgImageHandle {
        self.read_image(handle, state);
        self.write_image(handle, state)
    }
}

/// Pass 节点数据，直接持有 `Box<dyn RgPass + 'a>`。
pub struct RgPassNode<'a> {
    pub name: String,
    pub image_reads: Vec<(RgImageHandle, RgImageState)>,
    pub image_writes: Vec<(RgImageHandle, RgImageState)>,
    pub(crate) pass: Box<dyn RgPass + 'a>,
}

/// 渲染图中的单个 Pass。
pub trait RgPass {
    fn setup(&mut self, builder: &mut RgPassBuilder);
    fn execute(&self, ctx: &RgPassContext<'_>);
}

/// 基于闭包的 Pass 实现。
pub struct RgLambdaPassWrapper<'a, S, E>
where
    S: FnMut(&mut RgPassBuilder) + 'a,
    E: Fn(&RgPassContext<'_>) + 'a,
{
    setup_fn: S,
    execute_fn: E,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a, S, E> RgLambdaPassWrapper<'a, S, E>
where
    S: FnMut(&mut RgPassBuilder) + 'a,
    E: Fn(&RgPassContext<'_>) + 'a,
{
    pub fn new(setup_fn: S, execute_fn: E) -> Self {
        Self {
            setup_fn,
            execute_fn,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<S, E> RgPass for RgLambdaPassWrapper<'_, S, E>
where
    S: FnMut(&mut RgPassBuilder),
    E: Fn(&RgPassContext<'_>),
{
    fn setup(&mut self, builder: &mut RgPassBuilder) {
        (self.setup_fn)(builder);
    }

    fn execute(&self, ctx: &RgPassContext<'_>) {
        (self.execute_fn)(ctx);
    }
}
