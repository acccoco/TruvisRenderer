use ash::vk;
use itertools::Itertools;

use truvis_gfx::descriptors::descriptor::GfxDescriptorSet;
use truvis_gfx::gfx::Gfx;
use truvis_gfx::sampler::{GfxSampler, GfxSamplerDesc};
use truvis_gfx::utilities::descriptor_cursor::GfxDescriptorCursor;
use truvis_shader_binding::gpu;

use crate::bindings::descriptor_bindings::StaticDescriptorBinding;

/// 静态 Sampler 表（对应 Set 0）。
pub struct RenderSamplerManager {
    samplers: [GfxSampler; gpu::engine::bindless::ESamplerType__Count_ as usize],
}

impl RenderSamplerManager {
    pub fn new(gfx: &Gfx, sampler_set: &GfxDescriptorSet<StaticDescriptorBinding>) -> Self {
        let _span = tracy_client::span!("RenderSamplerManager::new");

        let descs = Self::sampler_descs();
        assert!(descs.iter().all(|(name, _)| !name.is_empty()), "static sampler table contains an unassigned entry");
        let samplers = descs.map(|(name, desc)| GfxSampler::new(gfx, &desc, format!("bindless-sampler-{name}")));

        let write_sampler = StaticDescriptorBinding::samplers().write_image(
            sampler_set.handle(),
            0,
            samplers.iter().map(|sampler| vk::DescriptorImageInfo::default().sampler(sampler.handle())).collect_vec(),
        );
        gfx.gfx_device().write_descriptor_sets(std::slice::from_ref(&write_sampler));

        Self { samplers }
    }

    pub fn destroy(self, gfx: &Gfx) {
        for sampler in self.samplers {
            sampler.destroy(gfx);
        }
    }

    fn create_sampler_desc(filter: vk::Filter, address_mode: vk::SamplerAddressMode) -> GfxSamplerDesc {
        GfxSamplerDesc {
            mag_filter: filter,
            min_filter: filter,
            address_mode_u: address_mode,
            address_mode_v: address_mode,
            address_mode_w: address_mode,
            ..Default::default()
        }
    }

    fn create_lat_long_sampler_desc() -> GfxSamplerDesc {
        GfxSamplerDesc {
            mag_filter: vk::Filter::LINEAR,
            min_filter: vk::Filter::LINEAR,
            address_mode_u: vk::SamplerAddressMode::REPEAT,
            address_mode_v: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            address_mode_w: vk::SamplerAddressMode::CLAMP_TO_EDGE,
            ..Default::default()
        }
    }

    fn sampler_descs() -> [(String, GfxSamplerDesc); gpu::engine::bindless::ESamplerType__Count_ as usize] {
        let mut sampler_descs =
            [0; gpu::engine::bindless::ESamplerType__Count_ as usize].map(|_| (String::new(), GfxSamplerDesc::default()));

        sampler_descs[gpu::engine::bindless::ESamplerType_PointRepeat as usize] =
            ("PointRepeat".to_string(), Self::create_sampler_desc(vk::Filter::NEAREST, vk::SamplerAddressMode::REPEAT));
        sampler_descs[gpu::engine::bindless::ESamplerType_PointClamp as usize] = (
            "PointClamp".to_string(),
            Self::create_sampler_desc(vk::Filter::NEAREST, vk::SamplerAddressMode::CLAMP_TO_EDGE),
        );
        sampler_descs[gpu::engine::bindless::ESamplerType_LinearRepeat as usize] =
            ("LinearRepeat".to_string(), Self::create_sampler_desc(vk::Filter::LINEAR, vk::SamplerAddressMode::REPEAT));
        sampler_descs[gpu::engine::bindless::ESamplerType_LinearClamp as usize] = (
            "LinearClamp".to_string(),
            Self::create_sampler_desc(vk::Filter::LINEAR, vk::SamplerAddressMode::CLAMP_TO_EDGE),
        );
        sampler_descs[gpu::engine::bindless::ESamplerType_AnisoRepeat as usize] = (
            "AnisoRepeat".to_string(),
            GfxSamplerDesc {
                max_anisotropy: 16,
                ..Self::create_sampler_desc(vk::Filter::LINEAR, vk::SamplerAddressMode::REPEAT)
            },
        );
        sampler_descs[gpu::engine::bindless::ESamplerType_AnisoClamp as usize] = (
            "AnisoClamp".to_string(),
            GfxSamplerDesc {
                max_anisotropy: 16,
                ..Self::create_sampler_desc(vk::Filter::LINEAR, vk::SamplerAddressMode::CLAMP_TO_EDGE)
            },
        );
        sampler_descs[gpu::engine::bindless::ESamplerType_LinearRepeatClamp as usize] =
            ("LinearRepeatClamp".to_string(), Self::create_lat_long_sampler_desc());

        for code in 0..18usize {
            let filter = if code % 2 == 0 { vk::Filter::NEAREST } else { vk::Filter::LINEAR };
            let wrap_t = (code / 2) % 3;
            let wrap_s = code / 6;
            let wraps = [
                vk::SamplerAddressMode::REPEAT,
                vk::SamplerAddressMode::CLAMP_TO_EDGE,
                vk::SamplerAddressMode::MIRRORED_REPEAT,
            ];
            sampler_descs[gpu::engine::bindless::ESamplerType_MaterialBase as usize + code] = (
                format!("Material-{code}"),
                GfxSamplerDesc {
                    mag_filter: filter,
                    min_filter: filter,
                    address_mode_u: wraps[wrap_s],
                    address_mode_v: wraps[wrap_t],
                    ..Default::default()
                },
            );
        }

        sampler_descs
    }
}
