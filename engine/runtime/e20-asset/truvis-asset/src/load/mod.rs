//! 任务键由请求方分配，worker 原样交回。这里不持有长期资产记录。

mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use slotmap::new_key_type;

use crate::prefab::ImportedModel;
use crate::texture::{EmbeddedTextureId, TextureColorSpace, TextureData};

pub use worker::AssetLoadWorker;

new_key_type! {
    /// 仅用于把解码结果交还给发起请求的纹理记录。
    pub struct TextureLoadHandle;

    /// 仅标识一次后台模型导入，由 `AssetImports` 关联到 Prefab。
    pub struct ModelLoadHandle;
}

/// 每个任务仅产生一个结果，接收方取走任务对应的资产身份并写回 CPU 状态。
pub enum LoadResult {
    Model(ModelLoadHandle, Result<ImportedModel, String>),
    Texture(TextureLoadHandle, Result<TextureData, String>),
}

/// 只表示 CPU 状态。失败保留首次错误，GPU 的发布与退役由 Store 独立管理。
#[derive(Debug)]
pub enum LoadState<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> LoadState<T> {
    pub fn data(&self) -> Option<&T> {
        if let Self::Ready(data) = self { Some(data) } else { None }
    }
}

/// 一次 texture CPU decode task 的输入描述。
///
/// `AssetSystem` 按来源和颜色空间查重，首次请求才派发解码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextureLoadDesc {
    File { path: PathBuf, color_space: TextureColorSpace },
    Embedded {
        identity: EmbeddedTextureId,
        bytes: Arc<[u8]>,
        mime_type: Option<String>,
        color_space: TextureColorSpace,
    },
}

impl TextureLoadDesc {
    pub fn color_space(&self) -> TextureColorSpace {
        match self {
            Self::File { color_space, .. } | Self::Embedded { color_space, .. } => *color_space,
        }
    }

    /// 返回不包含像素 payload 的诊断文本，避免把 embedded bytes 写入日志。
    pub fn source_label(&self) -> String {
        match self {
            Self::File { path, color_space } => format!("file:{},color_space:{color_space:?}", path.display()),
            Self::Embedded {
                identity,
                mime_type,
                bytes,
                color_space,
            } => format!(
                "embedded:image={},mime={},bytes={},color_space:{color_space:?}",
                identity.image_index,
                mime_type.as_deref().unwrap_or("unknown"),
                bytes.len()
            ),
        }
    }
}
