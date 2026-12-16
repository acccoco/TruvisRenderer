mod cornell;
mod manual;
mod sponza;

use renderer_kit::camera::Camera;
use truvis_asset::handle::{CoverageMode, LoadState, MaterialAssetHandle, MaterialClass, MeshAssetHandle, PrefabAssetHandle};
use truvis_asset::material::MaterialData;
use truvis_asset::prefab::{MeshBinding, PrefabSelection};
use truvis_render_runtime::asset_imports::AssetImports;
use truvis_render_runtime::asset_system::AssetSystem;
use truvis_world::GameWorld;

/// App 启动时选择的固定场景预设。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InitialScene {
    #[default]
    Manual,
    Sponza,
    Cornell,
}

impl InitialScene {
    pub fn parse_name(value: &str) -> Option<Self> {
        match value {
            "manual" => Some(Self::Manual),
            "sponza" => Some(Self::Sponza),
            "cornell" => Some(Self::Cornell),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Sponza => "sponza",
            Self::Cornell => "cornell",
        }
    }
}

/// 场景初始化和异步导入状态的唯一 owner。
///
/// `GameWorld` 仍然拥有最终 CPU scene；本类型只保存启动预设和一个待收敛的
/// Prefab handle，不保存 GPU 资源、Runtime 或跨线程状态。
pub struct SceneInitializer {
    preset: InitialScene,
    pending_prefab: Option<PrefabAssetHandle>,
}

impl SceneInitializer {
    pub fn new(preset: InitialScene) -> Self {
        Self {
            preset,
            pending_prefab: None,
        }
    }

    /// 程序化预设复用层级和绑定写入口。
    fn spawn(
        world: &mut GameWorld,
        assets: &AssetSystem,
        name: String,
        mesh: MeshAssetHandle,
        material: MaterialAssetHandle,
        local: glam::Mat4,
    ) -> anyhow::Result<()> {
        let binding = MeshBinding {
            mesh,
            materials: vec![material],
        };
        assets.validate_binding(&binding).map_err(anyhow::Error::msg)?;
        let node = world.create_node(name, None, local)?;
        world.set_mesh(node, binding, 1)?;
        Ok(())
    }

    pub fn initialize(&mut self, world: &mut GameWorld, assets: &mut AssetSystem, imports: &mut AssetImports, camera: &mut Camera) {
        self.pending_prefab = match self.preset {
            InitialScene::Manual => {
                manual::ManualScene::initialize(world, assets, imports, camera);
                None
            }
            InitialScene::Sponza => Some(sponza::SponzaScene::initialize(world, assets, imports, camera)),
            InitialScene::Cornell => Some(cornell::CornellScene::initialize(world, assets, imports, camera)),
        };
    }

    /// 模板只借用到放入结束，加载错误由资产表报告一次。
    pub fn update(&mut self, world: &mut GameWorld, assets: &AssetSystem) {
        let Some(id) = self.pending_prefab else { return };
        let record = assets.prefab(id).expect("missing preset prefab");
        if matches!(record.load, LoadState::Loading) {
            return;
        }
        self.pending_prefab = None;
        if let LoadState::Ready(data) = &record.load {
            if let Err(error) =
                world.instantiate(data, PrefabSelection::Default, None, glam::Mat4::IDENTITY, |binding| {
                    assets.validate_binding(binding)
                })
            {
                log::error!("failed to instantiate {}: {error}", self.preset.name());
            }
        }
    }
}

/// 两个启动场景共用的五种材质样本。
///
/// 只保存 CPU material handles；每个场景仍独立决定这些材质如何绑定到几何实例。
pub(super) struct MaterialSamples {
    handles: [MaterialAssetHandle; 5],
}

impl MaterialSamples {
    const NAMES: [&'static str; 5] = [
        "glass",
        "mirror",
        "glossy-plastic",
        "rough-plastic",
        "emissive-reference",
    ];

    pub(super) fn register(assets: &mut AssetSystem) -> Self {
        let specs = [
            (
                Self::NAMES[0],
                glam::vec4(0.65, 0.85, 1.0, 1.0),
                0.0,
                0.0,
                MaterialClass::transmission(0.25, MaterialClass::DEFAULT_IOR),
            ),
            (Self::NAMES[1], glam::vec4(0.96, 0.96, 0.92, 1.0), 1.0, 0.0, MaterialClass::Surface),
            (Self::NAMES[2], glam::vec4(0.95, 0.08, 0.18, 1.0), 0.0, 0.18, MaterialClass::Surface),
            (Self::NAMES[3], glam::vec4(0.18, 0.95, 0.25, 1.0), 0.0, 0.75, MaterialClass::Surface),
            (
                Self::NAMES[4],
                glam::vec4(1.0, 0.65, 0.18, 1.0),
                0.0,
                1.0,
                MaterialClass::emissive(glam::vec3(4.0, 2.2, 0.5)),
            ),
        ];

        let handles = specs.map(|(name, base_color, metallic, roughness, class)| {
            assets
                .register_material(MaterialData {
                    base_color,
                    metallic,
                    roughness,
                    class,
                    coverage: CoverageMode::Opaque,
                    textures: Default::default(),
                    normal_scale: 1.0,
                    emissive_factor: glam::Vec3::ZERO,
                    name: format!("material-test-{name}"),
                })
                .expect("failed to register material sample")
        });

        Self { handles }
    }

    pub(super) fn get(&self, index: usize) -> MaterialAssetHandle {
        self.handles[index]
    }

    pub(super) fn name(&self, index: usize) -> &'static str {
        Self::NAMES[index]
    }

    pub(super) fn register_ground(assets: &mut AssetSystem) -> MaterialAssetHandle {
        assets
            .register_material(MaterialData {
                base_color: glam::vec4(0.32, 0.34, 0.38, 1.0),
                metallic: 0.0,
                roughness: 0.85,
                class: MaterialClass::Surface,
                coverage: CoverageMode::Opaque,
                textures: Default::default(),
                normal_scale: 1.0,
                emissive_factor: glam::Vec3::ZERO,
                name: "manual-ground".to_string(),
            })
            .expect("failed to register manual ground material")
    }
}
