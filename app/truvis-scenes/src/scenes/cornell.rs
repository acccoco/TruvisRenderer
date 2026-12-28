use renderer_kit::camera::Camera;
use truvis_asset::handle::PrefabAssetHandle;
use truvis_asset::{AssetImports, AssetRegistry};
use truvis_path::TruvisPath;
use truvis_world::{AreaLight, GameWorld, PointLight, SpotLight};

pub(super) struct CornellScene;

impl CornellScene {
    pub(super) const IMPORT_PATH: &'static str = "fbx/cornell-box.fbx";

    pub(super) fn initialize(
        world: &mut GameWorld,
        assets: &mut AssetRegistry,
        imports: &mut AssetImports,
        camera: &mut Camera,
    ) -> PrefabAssetHandle {
        camera.position = glam::vec3(-4.0, 10.0, 10.0);
        camera.euler_yaw_deg = 330.0;
        camera.euler_pitch_deg = -27.0;

        world
            .register_point_light(PointLight {
                pos: glam::vec3(-0.2, 0.4, 0.0),
                color: glam::vec3(5.0, 6.0, 1.0) * 2.0,
            })
            .expect("invalid built-in point light");
        world
            .register_point_light(PointLight {
                pos: glam::vec3(0.4, 0.4, -0.3),
                color: glam::vec3(1.0, 6.0, 7.0) * 3.0,
            })
            .expect("invalid built-in point light");
        world
            .register_point_light(PointLight {
                pos: glam::vec3(0.4, 0.4, 0.3),
                color: glam::vec3(5.0, 1.0, 8.0) * 3.0,
            })
            .expect("invalid built-in point light");
        world
            .register_spot_light(SpotLight {
                pos: glam::vec3(0.0, 3.2, 1.8),
                inner_angle: 12.0_f32.to_radians(),
                color: glam::vec3(8.0, 6.0, 3.0) * 8.0,
                outer_angle: 28.0_f32.to_radians(),
                dir: glam::vec3(0.0, -0.85, -0.35).normalize(),
            })
            .expect("invalid built-in spot light");
        world
            .register_area_light(AreaLight {
                center: glam::vec3(0.0, 3.8, 0.0),
                half_u: glam::vec3(0.8, 0.0, 0.0),
                half_v: glam::vec3(0.0, 0.0, 0.8),
                radiance: glam::vec3(1.0, 0.92, 0.75) * 2.0,
            })
            .expect("invalid built-in area light");

        log::info!("Loading model...");
        imports.load_prefab(assets, TruvisPath::assets(Self::IMPORT_PATH)).expect("invalid preset path")
    }
}
