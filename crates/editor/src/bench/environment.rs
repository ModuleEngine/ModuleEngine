use super::write;
use module_engine_content::ContentLibrary;
use module_engine_core::{
    Camera, EnvironmentSource, RenderEnvironment, RenderItem, RenderOverrides, SceneSnapshot,
    SkyParameters, transform_point,
};
use module_engine_vulkan::{RenderPath, VulkanRenderer, default_graph};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

const SIZE: usize = 640;
const MODELS: [(&str, &str); 2] = [
    (
        "DamagedHelmet",
        "Models/DamagedHelmet/glTF-Binary/DamagedHelmet.glb",
    ),
    ("FlightHelmet", "Models/FlightHelmet/glTF/FlightHelmet.gltf"),
];

pub(super) fn run(root: &Path, output: &Path) -> Result<(), String> {
    let assets = root.join(".tools/bench-assets/r54");
    let mut content = ContentLibrary::new(assets)?;
    let panorama = content.load_panorama("Cannon_Exterior.hdr")?;
    let mut renderer =
        VulkanRenderer::new_at(root.to_owned()).map_err(|error| error.to_string())?;
    renderer.set_detailed_stats(false);
    let adapter = renderer.device_name().to_owned();
    let overrides = RenderOverrides {
        enabled: BTreeMap::from([("ao".into(), false), ("aa".into(), false)]),
        ..Default::default()
    };
    let mut models = Vec::new();
    let mut sky_scene = None;
    for (name, path) in MODELS {
        let model = content.load_model(path)?;
        let items: Vec<_> = model
            .primitives
            .iter()
            .enumerate()
            .map(|(index, primitive)| RenderItem {
                id: index as u64 + 1,
                mesh: primitive.mesh.clone(),
                model: primitive.transform,
                color: [255; 4],
                material: primitive.material.clone(),
            })
            .collect();
        let camera = frame_camera(&items)?;
        let eye_offset = [
            camera.yaw.sin() * camera.pitch.cos() * camera.distance,
            camera.pitch.sin() * camera.distance,
            camera.yaw.cos() * camera.pitch.cos() * camera.distance,
        ];
        let eye: [f32; 3] = std::array::from_fn(|i| camera.target[i] + eye_offset[i]);
        let scene = SceneSnapshot {
            items,
            environment: Some(RenderEnvironment {
                source: EnvironmentSource::Panorama(panorama.clone()),
                intensity: 1.,
                rotation_degrees: 0.,
            }),
            ..Default::default()
        };
        let mut mask = scene.clone();
        mask.environment.as_mut().unwrap().intensity = 0.;
        for primitive in &mut mask.items {
            let surface = primitive.material.pbr.get_or_insert_with(Default::default);
            surface.emissive = [1.; 3];
            surface.emissive_texture = None;
        }
        for (label, route) in [
            ("forward", RenderPath::Forward),
            ("deferred", RenderPath::Deferred),
        ] {
            let graph = default_graph(route);
            if graph
                .nodes
                .iter()
                .find(|node| node.id == "tonemap")
                .is_none_or(|node| {
                    node.params.get("mode") != Some(&json!("aces"))
                        || node.params.get("exposure").and_then(|value| value.as_f64()) != Some(1.)
                })
            {
                return Err(format!(
                    "{label} no longer defaults to unit-exposure Narkowicz ACES"
                ));
            }
            for (mode, scene) in [("color", &scene), ("mask", &mask)] {
                let mut frame = None;
                for _ in 0..2 {
                    frame = Some(
                        renderer
                            .render(
                                scene,
                                camera,
                                SIZE,
                                SIZE,
                                &graph,
                                &BTreeMap::new(),
                                &overrides,
                            )
                            .map_err(|error| error.to_string())?,
                    );
                }
                if !renderer
                    .last_frame_work()
                    .is_some_and(|work| work.environment_lighting)
                {
                    return Err(format!("{name} {label} did not use environment lighting"));
                }
                crate::write_png(
                    &output.join(format!("{name}-{label}-{mode}.png")),
                    &frame.unwrap(),
                )?;
            }
        }
        models.push(json!({
            "name":name,"path":path,"camera":camera,"eye":eye,"center":camera.target,
            "fov_y_degrees":55,"near":0.08,"far":2000,
        }));
        if sky_scene.is_none() {
            sky_scene = Some((scene, camera));
        }
    }
    let (mut scene, camera) = sky_scene.ok_or("Missing physical sky fixture")?;
    for (name, elevation) in [("day", 48.), ("dusk", -4.)] {
        scene.environment = Some(RenderEnvironment {
            source: EnvironmentSource::PhysicalSky(SkyParameters {
                sun_elevation_degrees: elevation,
                sun_azimuth_degrees: 22.,
                turbidity: 2.5,
            }),
            intensity: 1.,
            rotation_degrees: 0.,
        });
        let frame = renderer
            .render(
                &scene,
                camera,
                SIZE,
                SIZE,
                &default_graph(RenderPath::Forward),
                &BTreeMap::new(),
                &overrides,
            )
            .map_err(|error| error.to_string())?;
        crate::write_png(&output.join(format!("physical-sky-{name}.png")), &frame)?;
    }
    write(
        &output.join("capture-spec.json"),
        &json!({
            "engine_adapter":adapter,"size":[SIZE,SIZE],"environment":"Cannon_Exterior.hdr",
            "models":models,"color_space":"sRGB","tone_map":"ACES_NARKOWICZ","exposure":1.0,
            "ibl_intensity":1.0,"environment_rotation_degrees":0,
        }),
    )
}

fn frame_camera(items: &[RenderItem]) -> Result<Camera, String> {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for item in items {
        for point in &item.mesh.vertices {
            let point = transform_point(item.model, *point);
            for (axis, value) in point.into_iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
    }
    let target = std::array::from_fn(|i| (min[i] + max[i]) * 0.5);
    let distance = min.iter().zip(max).map(|(a, b)| b - a).fold(0., f32::max) * 1.6;
    if distance <= 0. || !target.into_iter().all(f32::is_finite) {
        return Err("Environment fixture requires finite model geometry".into());
    }
    Ok(Camera {
        yaw: 0.45,
        pitch: 0.12,
        distance: distance.max(0.2),
        target,
    })
}
