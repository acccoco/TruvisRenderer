use ash::vk;
use itertools::Itertools;

use truvis_gfx::descriptors::descriptor::{GfxDescriptorSet, GfxDescriptorSetLayout};
use truvis_gfx::descriptors::descriptor_pool::GfxDescriptorPool;
use truvis_gfx::gfx::Gfx;
use truvis_render_graph::FrameLabel;

pub use crate::bindings::descriptor_bindings::{
    BindlessDescriptorBinding, PerFrameDescriptorBinding, StaticDescriptorBinding,
};

/// 全局 3 套描述符集（Static Sampler Set 0、Bindless SRV Set 1、Per-Frame UBO Set 2）。
pub struct GlobalDescriptorSets {
    layout_0_static: GfxDescriptorSetLayout<StaticDescriptorBinding>,
    set_0_static: GfxDescriptorSet<StaticDescriptorBinding>,

    layout_1_bindless: GfxDescriptorSetLayout<BindlessDescriptorBinding>,
    set_1_bindless: GfxDescriptorSet<BindlessDescriptorBinding>,

    layout_2_perframe: GfxDescriptorSetLayout<PerFrameDescriptorBinding>,
    set_2_perframe: [GfxDescriptorSet<PerFrameDescriptorBinding>; FrameLabel::COUNT],

    descriptor_pool: GfxDescriptorPool,
}

impl GlobalDescriptorSets {
    pub fn new(gfx: &Gfx) -> Self {
        let _span = tracy_client::span!("GlobalDescriptorSets::new");
        let descriptor_pool = Self::init_descriptor_pool(gfx);

        let layout_0_static = GfxDescriptorSetLayout::<StaticDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL,
            "global-layout",
        );
        let set_0_static = GfxDescriptorSet::<StaticDescriptorBinding>::new(
            gfx,
            &descriptor_pool,
            &layout_0_static,
            "global-descriptor-set",
        );

        let layout_1_bindless = GfxDescriptorSetLayout::<BindlessDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::UPDATE_AFTER_BIND_POOL,
            "bindless-layout",
        );
        let set_1_bindless = GfxDescriptorSet::<BindlessDescriptorBinding>::new(
            gfx,
            &descriptor_pool,
            &layout_1_bindless,
            "bindless-descriptor-set",
        );

        let layout_2_perframe = GfxDescriptorSetLayout::<PerFrameDescriptorBinding>::new(
            gfx,
            vk::DescriptorSetLayoutCreateFlags::empty(),
            "perframe-layout",
        );
        let set_2_perframe = FrameLabel::ALL.map(|frame_label| {
            GfxDescriptorSet::<PerFrameDescriptorBinding>::new(
                gfx,
                &descriptor_pool,
                &layout_2_perframe,
                format!("perframe-descriptor-set-{frame_label}"),
            )
        });

        Self {
            layout_0_static,
            set_0_static,
            layout_1_bindless,
            set_1_bindless,
            layout_2_perframe,
            set_2_perframe,
            descriptor_pool,
        }
    }

    fn init_descriptor_pool(gfx: &Gfx) -> GfxDescriptorPool {
        let pool_sizes = [
            (vk::DescriptorType::SAMPLED_IMAGE, BindlessDescriptorBinding::descriptor_count() as u32),
            (vk::DescriptorType::SAMPLER, StaticDescriptorBinding::samplers().count),
            (vk::DescriptorType::UNIFORM_BUFFER, 32),
        ]
        .iter()
        .map(|(ty, count)| vk::DescriptorPoolSize {
            ty: *ty,
            descriptor_count: *count,
        })
        .collect_vec();

        GfxDescriptorPool::new(
            gfx,
            vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET | vk::DescriptorPoolCreateFlags::UPDATE_AFTER_BIND,
            32,
            &pool_sizes,
            "render-backend",
        )
    }

    pub fn destroy(self, gfx: &Gfx) {
        self.layout_0_static.destroy(gfx);
        self.layout_1_bindless.destroy(gfx);
        self.layout_2_perframe.destroy(gfx);
        self.descriptor_pool.destroy(gfx);
    }

    #[inline]
    pub fn sampler_set(&self) -> &GfxDescriptorSet<StaticDescriptorBinding> {
        &self.set_0_static
    }

    #[inline]
    pub fn bindless_set(&self) -> &GfxDescriptorSet<BindlessDescriptorBinding> {
        &self.set_1_bindless
    }

    #[inline]
    pub fn current_perframe_set(&self, frame_label: FrameLabel) -> &GfxDescriptorSet<PerFrameDescriptorBinding> {
        &self.set_2_perframe[*frame_label]
    }

    #[inline]
    pub fn global_set_layouts(&self) -> Vec<vk::DescriptorSetLayout> {
        vec![
            self.layout_0_static.handle(),
            self.layout_1_bindless.handle(),
            self.layout_2_perframe.handle(),
        ]
    }

    #[inline]
    pub fn global_sets(&self, frame_label: FrameLabel) -> Vec<vk::DescriptorSet> {
        vec![
            self.set_0_static.handle(),
            self.set_1_bindless.handle(),
            self.set_2_perframe[*frame_label].handle(),
        ]
    }
}
