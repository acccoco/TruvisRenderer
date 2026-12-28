use std::collections::HashMap;
use std::mem::{offset_of, size_of};

use ash::vk;
use indexmap::IndexSet;
use slotmap::SecondaryMap;

use truvis_asset::AssetRegistry;
use truvis_asset::handle::{MaterialAssetHandle, MeshAssetHandle};
use truvis_render_graph::FrameLabel;
use truvis_shader_binding::gpu;
use truvis_world::{GameWorld, NodeHandle};

use crate::assets::GpuAssetSystem;
use crate::assets::mesh_geometry::MeshRenderData;
use crate::base_scene::render_data::{GpuInstanceSlot, InstanceRenderData, RenderData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstanceState {
    Pending,
    Active,
}

struct RenderInstance {
    mesh: MeshAssetHandle,
    materials: Vec<MaterialAssetHandle>,
    world_transform: glam::Mat4,
}

struct InstanceBinding {
    slot: GpuInstanceSlot,
    state: InstanceState,
    instance: RenderInstance,
    requires_any_hit: bool,
    transform_sync: TransformSyncState,
}

#[derive(Clone, Copy)]
struct SubmittedTransform {
    matrix: glam::Mat4,
    version: u64,
}

struct TransformSyncState {
    transform_version: u64,
    last_submitted: Option<SubmittedTransform>,
    uploaded_versions: [Option<(u64, u64)>; FrameLabel::COUNT],
}

struct RetiredSlot {
    slot: GpuInstanceSlot,
    retired_frame_id: u64,
}

/// GPU instance slot 对应的 CPU 身份反查记录（供异步拾取结果还原使用）。
#[derive(Clone)]
pub struct BaseInstanceRecord {
    pub node: NodeHandle,
    pub mesh: MeshAssetHandle,
    pub materials: Vec<MaterialAssetHandle>,
}

pub(crate) struct PreparedInstanceUpload {
    pub(crate) regions: Vec<vk::BufferCopy>,
    frame_label: FrameLabel,
    track_motion_history: bool,
    versions: Vec<(NodeHandle, (u64, u64))>,
    history: Vec<(NodeHandle, u64)>,
}

#[derive(Default)]
pub(crate) struct InstanceChanges {
    pub(crate) structure_changed: bool,
    pub(crate) transform_changed: bool,
    pub(crate) requires_any_hit_changed: bool,
    pub(crate) material_binding_changed: bool,
}

/// Render-side runtime instance table（不缓存 `current_frame_id`，通过参数显式传入）。
pub struct RenderInstanceTable {
    bindings: SecondaryMap<NodeHandle, InstanceBinding>,
    initialized: bool,
    pending_candidates: IndexSet<NodeHandle>,
    pending_update: InstanceChanges,
    free_slots: Vec<GpuInstanceSlot>,
    retired_slots: Vec<RetiredSlot>,
    instance_records: Vec<Option<BaseInstanceRecord>>,
    dirty_instances: IndexSet<NodeHandle>,
    pending_upload: Option<PreparedInstanceUpload>,
    pending_history: Vec<(NodeHandle, u64)>,
}

impl Default for RenderInstanceTable {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderInstanceTable {
    pub fn new() -> Self {
        Self {
            bindings: SecondaryMap::new(),
            initialized: false,
            pending_candidates: IndexSet::new(),
            pending_update: InstanceChanges::default(),
            free_slots: Vec::new(),
            retired_slots: Vec::new(),
            instance_records: Vec::new(),
            dirty_instances: IndexSet::new(),
            pending_upload: None,
            pending_history: Vec::new(),
        }
    }

    pub fn reclaim_retired_slots(&mut self, frame_id: u64) {
        let fif_count = FrameLabel::COUNT as u64;
        for retired in &self.retired_slots {
            if frame_id.saturating_sub(retired.retired_frame_id) >= fif_count {
                log::debug!("RenderInstanceTable: reclaimed stable_slot={}", retired.slot.as_u32());
            }
        }
        self.retired_slots.retain(|retired| {
            if frame_id.saturating_sub(retired.retired_frame_id) >= fif_count {
                self.free_slots.push(retired.slot);
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn record_transform_uploads(&mut self, upload: PreparedInstanceUpload) {
        assert!(self.pending_upload.is_none() && self.pending_history.is_empty(), "previous frame was not finished");
        for &(handle, _) in &upload.versions {
            self.dirty_instances.insert(handle);
        }
        self.pending_upload = Some(upload);
    }

    pub(crate) fn commit_uploaded_frame(&mut self, frame_label: FrameLabel) {
        let upload = self.pending_upload.as_ref().expect("instance upload was not recorded");
        assert_eq!(*upload.frame_label, *frame_label, "instance upload confirmed for another FIF");
        for &(handle, (current, previous)) in &upload.versions {
            let binding = self.bindings.get(handle).expect("uploaded instance disappeared within frame");
            assert_eq!(binding.transform_sync.transform_version, current, "instance changed after recording");
            let expected_previous = if upload.track_motion_history {
                binding.transform_sync.last_submitted.map(|last| last.version).unwrap_or(current)
            } else {
                current
            };
            assert_eq!(expected_previous, previous, "instance history changed after recording");
        }
        for &(handle, version) in &upload.history {
            let binding = self.bindings.get(handle).expect("recorded instance history disappeared within frame");
            assert_eq!(binding.transform_sync.transform_version, version, "instance changed after recording");
        }
        for &(handle, versions) in &upload.versions {
            self.bindings.get_mut(handle).unwrap().transform_sync.uploaded_versions[*frame_label] = Some(versions);
        }
        self.pending_history = self.pending_upload.take().unwrap().history;
    }

    pub(crate) fn finish_rendered_frame(&mut self, scene_submitted: bool) {
        assert!(self.pending_upload.is_none(), "instance upload was not confirmed before render");
        if scene_submitted {
            for &(handle, version) in &self.pending_history {
                let binding = self.bindings.get(handle).expect("rendered instance disappeared within frame");
                assert_eq!(binding.transform_sync.transform_version, version, "instance changed after prepare");
            }
            for &handle in &self.dirty_instances {
                assert!(self.bindings.contains_key(handle), "dirty instance disappeared within frame");
            }
            for &(handle, version) in &self.pending_history {
                let binding = self.bindings.get_mut(handle).unwrap();
                binding.transform_sync.last_submitted = Some(SubmittedTransform {
                    matrix: binding.instance.world_transform,
                    version,
                });
            }
            self.dirty_instances.retain(|handle| {
                let binding = &self.bindings[*handle];
                let version = binding.transform_sync.transform_version;
                binding.transform_sync.last_submitted.map(|last| last.version) != Some(version)
                    || binding.transform_sync.uploaded_versions.iter().any(|pair| *pair != Some((version, version)))
            });
        }
        self.pending_history.clear();
    }

    pub(crate) fn prepare_transform_uploads(
        &self,
        frame_label: FrameLabel,
        full_records: bool,
        track_motion_history: bool,
        stage: &mut [gpu::engine::scene::Instance],
    ) -> PreparedInstanceUpload {
        assert!(self.pending_upload.is_none() && self.pending_history.is_empty(), "previous frame was not finished");
        let handles = if full_records {
            self.bindings
                .iter()
                .filter(|(_, binding)| binding.state == InstanceState::Active)
                .map(|(handle, _)| handle)
                .collect::<Vec<_>>()
        } else {
            self.dirty_instances.iter().copied().collect::<Vec<_>>()
        };
        let mut upload = PreparedInstanceUpload {
            regions: Vec::new(),
            frame_label,
            track_motion_history,
            versions: Vec::new(),
            history: Vec::new(),
        };
        for handle in handles {
            let binding = &self.bindings[handle];
            let current = binding.transform_sync.transform_version;
            let previous = if track_motion_history {
                binding.transform_sync.last_submitted.map(|last| last.version).unwrap_or(current)
            } else {
                current
            };
            let uploaded = binding.transform_sync.uploaded_versions[*frame_label];
            let write_current = full_records || uploaded.is_none_or(|pair| pair.0 != current);
            let write_previous = full_records || uploaded.is_none_or(|pair| pair.1 != previous);
            let slot = binding.slot.as_usize();
            let record = &mut stage[slot];
            if write_current {
                record.model = binding.instance.world_transform.into();
                record.inv_model = binding.instance.world_transform.inverse().into();
            }
            if write_previous {
                record.prev_model = if track_motion_history {
                    binding
                        .transform_sync
                        .last_submitted
                        .map_or(binding.instance.world_transform, |last| last.matrix)
                        .into()
                } else {
                    binding.instance.world_transform.into()
                };
            }
            if full_records {
                upload.regions.push(Self::instance_region(slot, 0, size_of::<gpu::engine::scene::Instance>()));
            } else {
                if write_current {
                    upload.regions.push(Self::instance_region(
                        slot,
                        offset_of!(gpu::engine::scene::Instance, model),
                        size_of_val(&record.model),
                    ));
                    upload.regions.push(Self::instance_region(
                        slot,
                        offset_of!(gpu::engine::scene::Instance, inv_model),
                        size_of_val(&record.inv_model),
                    ));
                }
                if write_previous {
                    upload.regions.push(Self::instance_region(
                        slot,
                        offset_of!(gpu::engine::scene::Instance, prev_model),
                        size_of_val(&record.prev_model),
                    ));
                }
            }
            if write_current || write_previous {
                upload.versions.push((handle, (current, previous)));
            }
            if binding.transform_sync.last_submitted.map(|last| last.version) != Some(current) {
                upload.history.push((handle, current));
            }
        }
        upload
    }

    fn instance_region(slot: usize, field_offset: usize, size: usize) -> vk::BufferCopy {
        let offset = (slot * size_of::<gpu::engine::scene::Instance>() + field_offset) as vk::DeviceSize;
        vk::BufferCopy {
            src_offset: offset,
            dst_offset: offset,
            size: size as vk::DeviceSize,
        }
    }

    pub(crate) fn instance_record(&self, instance_slot: u32) -> Option<&BaseInstanceRecord> {
        self.instance_records.get(instance_slot as usize)?.as_ref()
    }

    pub(crate) fn instance_slot_of(&self, node: NodeHandle) -> Option<u32> {
        let binding = self.bindings.get(node)?;
        (binding.state == InstanceState::Active).then(|| binding.slot.as_u32())
    }

    pub(crate) fn queue_changes(&mut self, candidates: impl IntoIterator<Item = NodeHandle>) {
        self.pending_candidates.extend(candidates);
    }

    pub fn prepare_render_data<'a>(
        &mut self,
        scene: &GameWorld,
        assets: &AssetRegistry,
        gpu_assets: &'a GpuAssetSystem,
        require_blas: bool,
        frame_id: u64,
    ) -> (RenderData<'a>, InstanceChanges) {
        assert!(self.pending_upload.is_none() && self.pending_history.is_empty(), "previous frame was not finished");
        if !self.initialized {
            self.pending_candidates.extend(scene.mesh_instances().map(|(id, _)| id));
            self.initialized = true;
        }
        self.pending_candidates.extend(self.bindings.iter().filter_map(|(handle, binding)| {
            (binding.state == InstanceState::Pending && gpu_assets.mesh_is_ready(binding.instance.mesh, require_blas))
                .then_some(handle)
        }));
        self.sync_scene_instances(scene, gpu_assets, require_blas, frame_id);

        let mut mesh_handle_to_index = HashMap::new();
        let mut all_meshes: Vec<MeshRenderData<'a>> = Vec::new();
        let mut mesh_geometry_start_indices: Vec<usize> = Vec::new();
        let mut total_geometry_count = 0usize;
        let mut all_instances: Vec<InstanceRenderData> = Vec::new();
        self.instance_records.fill(None);

        let mut active_instances = self
            .bindings
            .iter_mut()
            .filter(|(_, binding)| binding.state == InstanceState::Active)
            .collect::<Vec<_>>();
        active_instances.sort_by_key(|(_, binding)| binding.slot);

        for (handle, binding) in active_instances {
            let instance = &binding.instance;
            let mesh_index = if let Some(&index) = mesh_handle_to_index.get(&instance.mesh) {
                index
            } else {
                let mesh_render_data =
                    gpu_assets.resolve_mesh(instance.mesh).expect("active instance mesh must remain published");
                let index = all_meshes.len();
                mesh_handle_to_index.insert(instance.mesh, index);
                mesh_geometry_start_indices.push(total_geometry_count);
                total_geometry_count = total_geometry_count
                    .checked_add(mesh_render_data.geometries.len())
                    .expect("render geometry count overflow");
                all_meshes.push(mesh_render_data);
                index
            };
            let mut material_slots = Vec::with_capacity(instance.materials.len());
            let mut requires_any_hit = false;
            for &material in &instance.materials {
                let slot = gpu_assets.material_slot(material).expect("active instance requires a GPU material slot");
                let data = assets.material_data(material).expect("active instance requires a registered material");
                requires_any_hit |= data.coverage.requires_any_hit();
                material_slots.push(slot);
            }
            self.pending_update.requires_any_hit_changed |= binding.requires_any_hit != requires_any_hit;
            binding.requires_any_hit = requires_any_hit;

            all_instances.push(InstanceRenderData {
                instance_slot: binding.slot,
                mesh_index,
                material_slots,
                material_handles: instance.materials.clone(),
                requires_any_hit,
                transform: instance.world_transform,
            });
            self.instance_records[binding.slot.as_usize()] = Some(BaseInstanceRecord {
                node: handle,
                mesh: instance.mesh,
                materials: instance.materials.clone(),
            });
        }

        let render_data = RenderData {
            all_instances,
            all_meshes,
            mesh_geometry_start_indices,
        };
        (render_data, std::mem::take(&mut self.pending_update))
    }

    fn sync_scene_instances(
        &mut self,
        scene: &GameWorld,
        gpu_assets: &GpuAssetSystem,
        require_blas: bool,
        frame_id: u64,
    ) {
        for index in 0..self.pending_candidates.len() {
            let id = self.pending_candidates[index];
            let Some(old) = self.bindings.get(id) else { continue };
            if scene.mesh_binding(id).is_none_or(|new| new.mesh != old.instance.mesh) {
                self.pending_update.structure_changed |= self.retire_instance_binding(id, frame_id);
            }
        }

        for index in 0..self.pending_candidates.len() {
            let id = self.pending_candidates[index];
            let Some(mesh) = scene.mesh_binding(id) else { continue };
            let world_transform = scene.node(id).expect("binding without node").world_transform;
            if !self.bindings.contains_key(id) {
                self.register_instance(
                    id,
                    RenderInstance {
                        mesh: mesh.mesh,
                        materials: mesh.materials.clone(),
                        world_transform,
                    },
                );
            }

            let binding = &mut self.bindings[id];
            let active = binding.state == InstanceState::Active;
            if binding.instance.world_transform != world_transform {
                binding.instance.world_transform = world_transform;
                binding.transform_sync.transform_version += 1;
                if active {
                    self.dirty_instances.insert(id);
                    self.pending_update.transform_changed = true;
                }
            }
            if binding.instance.materials != mesh.materials {
                binding.instance.materials.clone_from(&mesh.materials);
                self.pending_update.material_binding_changed |= active;
            }
            if !active && gpu_assets.mesh_is_ready(mesh.mesh, require_blas) {
                binding.state = InstanceState::Active;
                self.dirty_instances.insert(id);
                self.pending_update.structure_changed = true;
            }
        }
        self.pending_candidates.clear();
    }

    fn register_instance(&mut self, handle: NodeHandle, instance: RenderInstance) {
        let slot = self.free_slots.last().copied().unwrap_or_else(|| {
            let index = u32::try_from(self.instance_records.len())
                .expect("RenderInstanceTable: GPU instance slot index exceeds u32");
            let slot = GpuInstanceSlot::new(index);
            slot.validate_tlas_custom_index();
            slot
        });
        if self.free_slots.pop().is_none() {
            self.instance_records.push(None);
        }
        self.bindings.insert(
            handle,
            InstanceBinding {
                slot,
                state: InstanceState::Pending,
                instance,
                requires_any_hit: false,
                transform_sync: TransformSyncState {
                    transform_version: 1,
                    last_submitted: None,
                    uploaded_versions: [None; FrameLabel::COUNT],
                },
            },
        );
    }

    fn retire_instance_binding(&mut self, handle: NodeHandle, frame_id: u64) -> bool {
        if let Some(binding) = self.bindings.remove(handle) {
            self.dirty_instances.swap_remove(&handle);
            self.instance_records[binding.slot.as_usize()] = None;
            let was_active = binding.state == InstanceState::Active;
            self.retired_slots.push(RetiredSlot {
                slot: binding.slot,
                retired_frame_id: frame_id,
            });
            return was_active;
        }
        false
    }
}
