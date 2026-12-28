use std::collections::HashMap;
use std::mem::size_of;

use ash::vk;
use indexmap::IndexSet;
use slotmap::{SecondaryMap, SlotMap};

use truvis_asset::handle::MaterialAssetHandle;
use truvis_asset::material::{CoverageMode, MaterialClass, MaterialData};
use truvis_asset::material_texture::TextureTransform;
use truvis_asset::{MaterialRecord, TextureRecord};
use truvis_gfx::commands::barrier::{GfxBarrierMask, GfxBufferBarrier};
use truvis_gfx::commands::command_buffer::GfxCommandBuffer;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::resources::lifecycle::DestroyReason;
use truvis_gfx::resources::special_buffers::structured_buffer::GfxStructuredBuffer;
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;

use super::gpu_texture_store::GpuTextureStore;
use crate::bindings::bindless_manager::BindlessSrvHandle;

const MAX_MATERIAL_COUNT: usize = 1024;

struct SlotDirtyInfo {
    fif_dirty: [bool; FrameLabel::COUNT],
    dirty_frame_id: u64,
}

struct GpuMaterialEntry {
    slot: usize,
    cpu_render_revision: u64,
    gpu: gpu::engine::material::PbrMaterial,
    /// 每次 GPU 参数或已发布纹理绑定变化时推进，供 `GpuSceneService` 判断材质外观变化。
    gpu_revision: u64,
}

impl GpuMaterialEntry {
    fn waiting_for_texture(
        &self,
        data: &MaterialData,
        gpu_textures: &GpuTextureStore,
        textures: &SlotMap<truvis_asset::handle::TextureAssetHandle, TextureRecord>,
    ) -> bool {
        data.textures.iter().zip(&self.gpu.textures).any(|(source, binding)| {
            binding.image.index == BindlessSrvHandle::null().0.index
                && source.as_ref().is_some_and(|slot| {
                    textures.get(slot.texture).is_some_and(|record| gpu_textures.can_publish(slot.texture, record))
                })
        })
    }
}

struct MaterialBuffers {
    material_buffer: GfxStructuredBuffer<gpu::engine::material::PbrMaterial>,
    material_stage_buffer: GfxStructuredBuffer<gpu::engine::material::PbrMaterial>,
}

impl MaterialBuffers {
    fn new(gfx: &Gfx, frame_label: FrameLabel) -> Self {
        Self {
            material_buffer: GfxStructuredBuffer::new_ssbo(
                gfx,
                MAX_MATERIAL_COUNT,
                format!("MaterialTable::material_buffer-{frame_label}"),
            ),
            material_stage_buffer: GfxStructuredBuffer::new_stage_buffer(
                gfx,
                MAX_MATERIAL_COUNT,
                format!("MaterialTable::material_stage_buffer-{frame_label}"),
            ),
        }
    }

    fn destroy_mut(&mut self, gfx: &Gfx, reason: DestroyReason) {
        self.material_buffer.destroy_mut(gfx, reason);
        self.material_stage_buffer.destroy_mut(gfx, reason);
    }
}

/// 纯 GPU 材质槽位镜像表（不复制保存 CPU `MaterialData`）。
///
/// 通过 `SecondaryMap<MaterialAssetHandle, GpuMaterialEntry>` 对账 `AssetRegistry::materials()`，
/// 根据 `render_revision` 增量更新 GPU SSBO，并在删除后跨过 FIF 窗口延迟归还槽位。
pub(super) struct GpuMaterialStore {
    entries: SecondaryMap<MaterialAssetHandle, GpuMaterialEntry>,
    slot_to_handle: Vec<Option<MaterialAssetHandle>>,
    free_slots: Vec<usize>,
    waiting: IndexSet<MaterialAssetHandle>,
    dirty_slots: HashMap<usize, SlotDirtyInfo>,
    buffers: [MaterialBuffers; FrameLabel::COUNT],
    pending_commits: [Vec<usize>; FrameLabel::COUNT],
}

impl GpuMaterialStore {
    pub(super) fn new(gfx: &Gfx) -> Self {
        Self {
            entries: SecondaryMap::new(),
            slot_to_handle: vec![None; MAX_MATERIAL_COUNT],
            free_slots: (0..MAX_MATERIAL_COUNT).rev().collect(),
            waiting: IndexSet::new(),
            dirty_slots: HashMap::new(),
            buffers: FrameLabel::ALL.map(|label| MaterialBuffers::new(gfx, label)),
            pending_commits: FrameLabel::ALL.map(|_| Vec::new()),
        }
    }

    /// 回收已跨过 FIF 窗口的空 slot，必须在当前 FIF slot timeline 等待完成后调用。
    pub(super) fn reclaim_retired_slots(&mut self, frame_id: u64) {
        let retired = self
            .dirty_slots
            .iter()
            .filter_map(|(&slot, info)| {
                (self.slot_to_handle[slot].is_none()
                    && frame_id.saturating_sub(info.dirty_frame_id) >= FrameLabel::COUNT as u64)
                    .then_some(slot)
            })
            .collect::<Vec<_>>();
        for slot in retired {
            self.dirty_slots.remove(&slot);
            self.free_slots.push(slot);
            log::debug!("GpuMaterialStore: reclaimed slot={slot}");
        }
    }

    /// 与纯 CPU `AssetRegistry` 对账：清理已删除材质、登记新材质、更新渲染参数已变的材质。
    pub(super) fn sync_from_registry(
        &mut self,
        materials: &SlotMap<MaterialAssetHandle, MaterialRecord>,
        textures: &SlotMap<truvis_asset::handle::TextureAssetHandle, TextureRecord>,
        gpu_textures: &GpuTextureStore,
        frame_id: u64,
    ) {
        let stale: Vec<_> = self.entries.keys().filter(|handle| !materials.contains_key(*handle)).collect();
        for handle in stale {
            let entry = self.entries.remove(handle).expect("stale material entry disappeared");
            self.waiting.swap_remove(&handle);
            self.slot_to_handle[entry.slot] = None;
            self.invalidate_recorded_slot(entry.slot);
            self.dirty_slots.insert(
                entry.slot,
                SlotDirtyInfo {
                    fif_dirty: [false; FrameLabel::COUNT],
                    dirty_frame_id: frame_id,
                },
            );
        }

        for (handle, cpu_record) in materials {
            if let Some(entry) = self.entries.get_mut(handle) {
                if entry.cpu_render_revision != cpu_record.render_revision {
                    entry.gpu = Self::build_gpu_material(&cpu_record.data, gpu_textures);
                    entry.cpu_render_revision = cpu_record.render_revision;
                    entry.gpu_revision = entry.gpu_revision.saturating_add(1);
                    let slot = entry.slot;
                    if entry.waiting_for_texture(&cpu_record.data, gpu_textures, textures) {
                        self.waiting.insert(handle);
                    } else {
                        self.waiting.swap_remove(&handle);
                    }
                    self.mark_dirty(slot, frame_id);
                }
                continue;
            }

            let slot = self.free_slots.pop().expect("GpuMaterialStore: material slots exhausted (max 1024)");
            let gpu = Self::build_gpu_material(&cpu_record.data, gpu_textures);
            let entry = GpuMaterialEntry {
                slot,
                cpu_render_revision: cpu_record.render_revision,
                gpu,
                gpu_revision: 1,
            };
            let waiting = entry.waiting_for_texture(&cpu_record.data, gpu_textures, textures);
            self.entries.insert(handle, entry);
            self.slot_to_handle[slot] = Some(handle);
            if waiting {
                self.waiting.insert(handle);
            }
            self.mark_dirty(slot, frame_id);
        }
    }

    /// 补写仍为空、但对应纹理刚完成 GPU 发布的 bindless 通道。
    pub(super) fn resolve_waiting(
        &mut self,
        materials: &SlotMap<MaterialAssetHandle, MaterialRecord>,
        textures: &SlotMap<truvis_asset::handle::TextureAssetHandle, TextureRecord>,
        gpu_textures: &GpuTextureStore,
        frame_id: u64,
    ) {
        for index in (0..self.waiting.len()).rev() {
            let handle = self.waiting[index];
            let Some(cpu_record) = materials.get(handle) else {
                self.waiting.swap_remove_index(index);
                continue;
            };
            let entry = &mut self.entries[handle];
            let mut changed = false;
            for (source, binding) in cpu_record.data.textures.iter().zip(&mut entry.gpu.textures) {
                if binding.image.index == BindlessSrvHandle::null().0.index
                    && let Some(srv) = source.as_ref().and_then(|slot| gpu_textures.binding(slot.texture))
                {
                    binding.image = srv.0;
                    changed = true;
                }
            }
            let slot = entry.slot;
            if !entry.waiting_for_texture(&cpu_record.data, gpu_textures, textures) {
                self.waiting.swap_remove_index(index);
            }
            if changed {
                entry.gpu_revision = entry.gpu_revision.saturating_add(1);
                self.mark_dirty(slot, frame_id);
            }
        }
    }

    pub(super) fn slot(&self, handle: MaterialAssetHandle) -> Option<u32> {
        self.entries.get(handle).map(|entry| entry.slot as u32)
    }

    pub(super) fn gpu_revision(&self, handle: MaterialAssetHandle) -> Option<u64> {
        self.entries.get(handle).map(|entry| entry.gpu_revision)
    }

    pub(super) fn material_buffer_device_address(&self, frame_label: FrameLabel) -> vk::DeviceAddress {
        self.buffers[*frame_label].material_buffer.device_address()
    }

    pub(super) fn upload(
        &mut self,
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        barrier_mask: GfxBarrierMask,
        frame_label: FrameLabel,
    ) {
        let fif_idx = *frame_label;
        self.pending_commits[fif_idx].clear();

        let mut written_slots = Vec::new();
        {
            let stage_slice = self.buffers[fif_idx].material_stage_buffer.mapped_slice();
            for (&slot, info) in &self.dirty_slots {
                let Some(handle) = self.slot_to_handle[slot] else {
                    continue;
                };
                if !info.fif_dirty[fif_idx] {
                    continue;
                }
                stage_slice[slot] = self.entries[handle].gpu;
                written_slots.push(slot);
            }
        }

        if !written_slots.is_empty() {
            let copy_regions = Self::material_copy_regions(&mut written_slots);
            let buf = &mut self.buffers[fif_idx];
            Self::flush_copy_regions_and_barrier(
                gfx,
                cmd,
                &mut buf.material_stage_buffer,
                &mut buf.material_buffer,
                barrier_mask,
                &copy_regions,
            );
            self.pending_commits[fif_idx] = written_slots;
        }
    }

    pub(super) fn commit_submitted_frame(&mut self, frame_label: FrameLabel) {
        let fif_idx = *frame_label;
        let slots = std::mem::take(&mut self.pending_commits[fif_idx]);
        let mut slots_done = Vec::new();
        for slot in slots {
            let Some(info) = self.dirty_slots.get_mut(&slot) else {
                continue;
            };
            info.fif_dirty[fif_idx] = false;
            if info.fif_dirty.iter().all(|&dirty| !dirty) {
                slots_done.push(slot);
            }
        }
        for slot in slots_done {
            self.dirty_slots.remove(&slot);
        }
    }

    pub(super) fn destroy(mut self, gfx: &Gfx) {
        for buffer in &mut self.buffers {
            buffer.destroy_mut(gfx, DestroyReason::Shutdown);
        }
    }

    fn mark_dirty(&mut self, slot: usize, frame_id: u64) {
        self.invalidate_recorded_slot(slot);
        self.dirty_slots.insert(
            slot,
            SlotDirtyInfo {
                fif_dirty: [true; FrameLabel::COUNT],
                dirty_frame_id: frame_id,
            },
        );
    }

    fn invalidate_recorded_slot(&mut self, slot: usize) {
        for pending in &mut self.pending_commits {
            pending.retain(|recorded| *recorded != slot);
        }
    }

    fn build_gpu_material(data: &MaterialData, textures: &GpuTextureStore) -> gpu::engine::material::PbrMaterial {
        let textures = std::array::from_fn(|index| {
            let slot = data.textures[index].as_ref();
            let binding = slot.and_then(|slot| textures.binding(slot.texture)).unwrap_or_else(BindlessSrvHandle::null);
            let rows = slot.map_or(TextureTransform::default(), |slot| slot.transform).affine_rows();
            gpu::engine::material::MaterialTexture {
                uv_row0: glam::Vec4::from_array(rows[0]).into(),
                uv_row1: glam::Vec4::from_array(rows[1]).into(),
                image: binding.0,
                sampler_type: slot.map_or(gpu::engine::bindless::ESamplerType_LinearRepeat, |slot| {
                    gpu::engine::bindless::ESamplerType_MaterialBase + slot.sampler.index()
                }),
                _padding_0: 0,
                _padding_1: 0,
            }
        });
        gpu::engine::material::PbrMaterial {
            base_color: data.base_color.truncate().into(),
            metallic: data.metallic,
            alpha_factor: data.base_color.w,
            roughness: data.roughness,
            material_class: Self::gpu_material_class(data.class),
            coverage_mode: Self::gpu_coverage_mode(data.coverage),
            opacity: data.class.opacity(),
            ior: data.class.ior(),
            alpha_cutoff: data.coverage.alpha_cutoff(),
            normal_scale: data.normal_scale,
            _padding_0: 0.0,
            emissive: (data.emissive_factor + data.class.emissive_radiance()).into(),
            textures,
        }
    }

    fn gpu_material_class(class: MaterialClass) -> u32 {
        match class {
            MaterialClass::Surface => gpu::engine::material::MATERIAL_CLASS_SURFACE,
            MaterialClass::Transmission { .. } => gpu::engine::material::MATERIAL_CLASS_TRANSMISSION,
            MaterialClass::Emissive { .. } => gpu::engine::material::MATERIAL_CLASS_EMISSIVE,
        }
    }

    fn gpu_coverage_mode(coverage: CoverageMode) -> u32 {
        match coverage {
            CoverageMode::Opaque => gpu::engine::material::COVERAGE_OPAQUE,
            CoverageMode::AlphaMask { .. } => gpu::engine::material::COVERAGE_ALPHA_MASK,
        }
    }

    fn material_copy_regions(written_slots: &mut Vec<usize>) -> Vec<vk::BufferCopy> {
        let element_size = size_of::<gpu::engine::material::PbrMaterial>() as vk::DeviceSize;
        debug_assert!(element_size > 0 && element_size % 4 == 0);

        written_slots.sort_unstable();
        written_slots.dedup();

        let mut regions = Vec::new();
        let Some(&first_slot) = written_slots.first() else {
            return regions;
        };

        let mut range_start = first_slot;
        let mut prev_slot = first_slot;
        for &slot in written_slots.iter().skip(1) {
            if slot == prev_slot + 1 {
                prev_slot = slot;
                continue;
            }
            regions.push(Self::material_slot_region(range_start, prev_slot, element_size));
            range_start = slot;
            prev_slot = slot;
        }
        regions.push(Self::material_slot_region(range_start, prev_slot, element_size));
        regions
    }

    fn material_slot_region(start_slot: usize, end_slot: usize, element_size: vk::DeviceSize) -> vk::BufferCopy {
        let slot_count = end_slot - start_slot + 1;
        let offset = start_slot as vk::DeviceSize * element_size;
        let size = slot_count as vk::DeviceSize * element_size;
        vk::BufferCopy {
            src_offset: offset,
            dst_offset: offset,
            size,
        }
    }

    fn flush_copy_regions_and_barrier(
        gfx: &Gfx,
        cmd: &GfxCommandBuffer,
        stage_buffer: &mut GfxStructuredBuffer<gpu::engine::material::PbrMaterial>,
        dst_buffer: &mut GfxStructuredBuffer<gpu::engine::material::PbrMaterial>,
        barrier_mask: GfxBarrierMask,
        regions: &[vk::BufferCopy],
    ) {
        for region in regions {
            stage_buffer.flush(gfx, region.src_offset, region.size);
        }
        cmd.cmd_copy_buffer(stage_buffer, dst_buffer, regions);
        let barriers: Vec<GfxBufferBarrier> = regions
            .iter()
            .map(|region| {
                GfxBufferBarrier::default().mask(barrier_mask).buffer(
                    dst_buffer.vk_buffer(),
                    region.dst_offset,
                    region.size,
                )
            })
            .collect();
        cmd.buffer_memory_barrier(vk::DependencyFlags::empty(), &barriers);
    }
}
