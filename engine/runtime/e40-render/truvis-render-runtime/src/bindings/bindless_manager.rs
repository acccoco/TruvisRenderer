use std::collections::HashMap;

use ash::vk;
use slotmap::{Key, SecondaryMap};

use truvis_gfx::descriptors::descriptor::GfxDescriptorSet;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_render_graph::{FrameLabel, GfxImageRegistry, GfxImageViewHandle};
use truvis_shader_binding::gpu;

use crate::bindings::descriptor_bindings::BindlessDescriptorBinding;

#[derive(Copy, Clone)]
pub struct BindlessSrvHandle(pub gpu::engine::bindless::SrvHandle);
impl BindlessSrvHandle {
    #[inline]
    pub fn new(index: usize) -> Self {
        Self(gpu::engine::bindless::SrvHandle {
            index: i32::try_from(index).expect("bindless SRV index exceeds shader integer range"),
        })
    }
    #[inline]
    pub fn null() -> Self {
        Self(gpu::engine::bindless::SrvHandle {
            index: gpu::engine::bindless::INVALID_TEX_ID,
        })
    }
    #[inline]
    pub fn index(&self) -> usize {
        usize::try_from(self.0.index).expect("null bindless SRV has no slot index")
    }
}
impl Default for BindlessSrvHandle {
    fn default() -> Self {
        Self::null()
    }
}

/// 数据驱动 sampled image 的全局 bindless 描述符管理器。
///
/// 使用单套 descriptor set（配合 `UPDATE_UNUSED_WHILE_PENDING_BIT`）；被注销的 slot 跨过
/// FIF 窗口后才归还 `free_slots`，不在结构体内缓存易过期的 `current_frame_id`。
pub struct BindlessManager {
    srvs_slots: Vec<Option<GfxImageViewHandle>>,
    srvs_free_slots: Vec<usize>,
    srvs_handle_to_slot: SecondaryMap<GfxImageViewHandle, usize>,
    /// Some slot 等待写入，None slot 等待退役（保存修改发生时的 `frame_id`）。
    dirty_srvs: HashMap<usize, u64>,
}

impl Default for BindlessManager {
    fn default() -> Self {
        Self::new()
    }
}

impl BindlessManager {
    pub fn new() -> Self {
        let _span = tracy_client::span!("BindlessManager::new");
        let bindless_count = BindlessDescriptorBinding::descriptor_count();
        let free_slots: Vec<usize> = (0..bindless_count).rev().collect();
        Self {
            srvs_slots: vec![None; bindless_count],
            srvs_free_slots: free_slots,
            srvs_handle_to_slot: SecondaryMap::new(),
            dirty_srvs: HashMap::new(),
        }
    }

    /// 调用前须完成 `frame_id - FIF` 的 timeline 等待；归还到期的已注销 slot。
    pub fn reclaim_retired_slots(&mut self, frame_id: u64) {
        self.dirty_srvs.retain(|&slot, dirty_frame_id| {
            if self.srvs_slots[slot].is_none()
                && frame_id.checked_sub(*dirty_frame_id).is_some_and(|age| age >= FrameLabel::COUNT as u64)
            {
                self.srvs_free_slots.push(slot);
                false
            } else {
                true
            }
        });
    }

    pub fn prepare_render_data(
        &mut self,
        gfx: &Gfx,
        images: &GfxImageRegistry,
        bindless_set: &GfxDescriptorSet<BindlessDescriptorBinding>,
    ) {
        let _span = tracy_client::span!("BindlessManager::prepare_render_data");

        let dst_set = bindless_set.handle();
        let mut writes = Vec::new();
        let mut srvs_to_remove: Vec<usize> = Vec::new();

        for &slot in self.dirty_srvs.keys() {
            if let Some(view_handle) = self.srvs_slots[slot] {
                let image_view = images.get_image_view(view_handle).unwrap();
                let image_info = vk::DescriptorImageInfo::default()
                    .image_view(image_view.handle())
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
                writes.push(BindlessDescriptorBinding::srvs().write_image(dst_set, slot as u32, vec![image_info]));
                srvs_to_remove.push(slot);
            }
        }

        if !writes.is_empty() {
            gfx.gfx_device().write_descriptor_sets(&writes);
        }

        for slot in srvs_to_remove {
            self.dirty_srvs.remove(&slot);
        }
    }

    pub fn register_srv(&mut self, image_view_handle: GfxImageViewHandle, frame_id: u64) {
        assert!(!image_view_handle.is_null(), "cannot register a null image view");
        if self.srvs_handle_to_slot.contains_key(image_view_handle) {
            log::error!("SRV handle {:?} is already registered", image_view_handle);
            return;
        }
        let slot = self.srvs_free_slots.pop().expect("Bindless SRV slots exhausted");
        self.srvs_slots[slot] = Some(image_view_handle);
        self.srvs_handle_to_slot.insert(image_view_handle, slot);
        self.dirty_srvs.insert(slot, frame_id);
    }

    pub fn unregister_srv(&mut self, image_view_handle: GfxImageViewHandle, frame_id: u64) {
        assert!(!image_view_handle.is_null(), "cannot unregister a null image view");
        let slot = self.srvs_handle_to_slot.remove(image_view_handle).unwrap();
        self.srvs_slots[slot] = None;
        self.dirty_srvs.insert(slot, frame_id);
    }

    #[inline]
    pub fn get_shader_srv_handle(&self, image_view_handle: GfxImageViewHandle) -> BindlessSrvHandle {
        assert!(!image_view_handle.is_null(), "cannot query a null image view");
        let slot = *self.srvs_handle_to_slot.get(image_view_handle).unwrap();
        BindlessSrvHandle::new(slot)
    }
}
