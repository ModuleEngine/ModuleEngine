use super::{Fixture, SIZE, lighting, write};
use module_engine_core::{
    Camera, Frame, GpuTimings, LightKind, LightShadows, RenderOverrides, SceneLight, SceneUpdate,
};
use module_engine_vulkan::{RenderPath, ResidentScene, SceneInput, VulkanRenderer, default_graph};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const WARMUP: usize = 90;
const SAMPLES: usize = 60;
const BUDGET_MS: f64 = 2.5;
const SHADOWED_POINT: u64 = 60;
const SPOT: u64 = 258;
const EXPECTED_VIEWS: usize = 11;
const QUALITY_EXPOSURE: f32 = 0.65;
const QUALITY_LOCAL_INTENSITY: f32 = 30.;
type CaseStats = (Value, f64, Vec<u8>);

fn scene_with_lights(fixture: &Fixture, lights: &[SceneLight]) -> Result<ResidentScene, String> {
    let mut scene = ResidentScene::default();
    let mut snapshot = fixture.scene.clone();
    snapshot.lights = lights.to_vec();
    scene.apply(SceneUpdate::Reset {
        revision: 0,
        snapshot,
    })?;
    Ok(scene)
}

fn profile(gpu: &Frame, scope: &str, expect_atlas: bool) -> Result<(f64, f64, Value), String> {
    let Some(GpuTimings::Available { graph_ms, passes }) =
        gpu.timings.as_ref().and_then(|timing| timing.gpu.as_ref())
    else {
        return Err("R5.3 requires hardware GPU timestamps".into());
    };
    let pass = |id| passes.iter().find(|pass| pass.id == id);
    let receiver = pass(scope)
        .filter(|timing| !timing.bypassed)
        .map(|timing| timing.ms)
        .ok_or("Missing R5.3 receiver scope")?;
    let atlas = pass("Shadow atlas");
    if expect_atlas != atlas.is_some() || !receiver.is_finite() || receiver <= 0. {
        return Err("Invalid R5.3 GPU timing scopes".into());
    }
    let atlas_ms = atlas
        .filter(|pass| !pass.bypassed)
        .map_or(0., |pass| pass.ms);
    if !atlas_ms.is_finite() {
        return Err("Invalid R5.3 atlas time".into());
    }
    Ok((
        receiver,
        atlas_ms,
        json!({"graph_ms":graph_ms,"passes":passes}),
    ))
}

fn timed<T>(render: impl FnOnce() -> Result<T, String>) -> Result<(T, f64), String> {
    let started = std::time::Instant::now();
    let frame = render()?;
    Ok((frame, started.elapsed().as_secs_f64() * 1000.))
}

fn measure(
    case: (&str, &str, bool),
    fixture: &Fixture,
    scope: &str,
    renderers: [&mut VulkanRenderer; 2],
    mut control: impl FnMut(&mut VulkanRenderer, Camera) -> Result<Frame, String>,
    mut shadowed: impl FnMut(&mut VulkanRenderer, Camera) -> Result<(Frame, usize), String>,
    output: &Path,
) -> Result<CaseStats, String> {
    let (label, mode, redraw) = case;
    let mut warmup = Vec::new();
    let mut samples = Vec::new();
    let mut incremental = Vec::new();
    let mut observed = Vec::new();
    let mut pixel_count = 0;
    let [control_renderer, shadowed_renderer] = renderers;
    let before_warmup = [
        control_renderer.performance(),
        shadowed_renderer.performance(),
    ];
    let mut after_warmup = before_warmup;
    for index in 0..WARMUP + SAMPLES {
        if index == WARMUP {
            after_warmup = [
                control_renderer.performance(),
                shadowed_renderer.performance(),
            ];
        }
        // Alternate order to keep thermal drift and fixed rendering order out of
        // the paired comparison.
        let (baseline, with_shadows) = if index % 2 == 0 {
            (
                timed(|| control(control_renderer, fixture.camera))?,
                timed(|| shadowed(shadowed_renderer, fixture.camera))?,
            )
        } else {
            let candidate = timed(|| shadowed(shadowed_renderer, fixture.camera))?;
            (
                timed(|| control(control_renderer, fixture.camera))?,
                candidate,
            )
        };
        let (baseline, control_render_ms) = baseline;
        let ((with_shadows, updated), shadowed_render_ms) = with_shadows;
        let (base_ms, _, base_gpu) = profile(&baseline, scope, false)?;
        let (candidate_ms, atlas_ms, shadow_gpu) = profile(&with_shadows, scope, true)?;
        let delta = (candidate_ms - base_ms).max(0.);
        let sample = json!({
            "shadow_ms":atlas_ms + delta, "atlas_ms":atlas_ms,
            "sampling_increment_ms":delta, "atlas_tiles_redrawn":updated,
            "control":base_gpu,"shadowed":shadow_gpu,
            "control_render_ms":control_render_ms, "shadowed_render_ms":shadowed_render_ms,
            "control_cpu_record_ms":baseline.timings.as_ref().and_then(|t| t.cpu_record_ms),
            "shadowed_cpu_record_ms":with_shadows.timings.as_ref().and_then(|t| t.cpu_record_ms),
        });
        if index < WARMUP {
            warmup.push(sample);
        } else {
            let expected = if redraw { EXPECTED_VIEWS } else { 0 };
            if updated != expected || redraw && atlas_ms <= 0. {
                return Err(format!(
                    "{label}/{mode} expected {expected} redraws, got {updated}"
                ));
            }
            samples.push(sample);
            incremental.push(atlas_ms + delta);
        }
        if index == WARMUP + SAMPLES - 1 {
            pixel_count = baseline
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(with_shadows.rgba.as_chunks::<4>().0)
                .filter(|(plain, lit)| {
                    plain
                        .iter()
                        .take(3)
                        .zip(lit.iter())
                        .any(|(a, b)| b.saturating_add(4) < *a)
                })
                .count();
            crate::write_png(
                &output.join(format!("{label}-{mode}-shadows.png")),
                &with_shadows,
            )?;
            crate::write_png(
                &output.join(format!("{label}-{mode}-control.png")),
                &baseline,
            )?;
            observed = with_shadows.rgba;
        }
    }
    if pixel_count < 100 {
        return Err(format!("{label}/{mode} only dimmed {pixel_count} pixels"));
    }
    let stats = lighting::summarize(incremental);
    let budget = stats["p95"].as_f64().ok_or("Missing R5.3 p95")?;
    Ok((
        json!({
            "mode":mode, "shadow_cost_ms":stats, "dimmed_pixels":pixel_count,
            "warmup":warmup, "samples":samples,
            "renderer_performance":{
                "control":{"before_warmup":before_warmup[0], "after_warmup":after_warmup[0],
                    "after_measurement":control_renderer.performance()},
                "shadowed":{"before_warmup":before_warmup[1], "after_warmup":after_warmup[1],
                    "after_measurement":shadowed_renderer.performance()},
            },
        }),
        budget,
        observed,
    ))
}

pub(super) fn run(root: &Path, output: &Path) -> Result<(), String> {
    let mut fixture = Fixture::load("S4", root)?;
    let mut baseline_lights = lighting::s4_lights(&fixture)?;
    baseline_lights.push(SceneLight {
        id: SPOT,
        kind: LightKind::Spot,
        position: [7.8, 4.7, 0.4],
        direction: [-0.6, -0.8, 0.],
        color: [0.9, 0.94, 1.],
        intensity: 420.,
        range: 10.,
        inner_angle_cos: 20.0_f32.to_radians().cos(),
        outer_angle_cos: 35.0_f32.to_radians().cos(),
        shadows: None,
    });
    let casts_shadow = |light: &SceneLight| {
        light.kind == LightKind::Directional || [SHADOWED_POINT, SPOT].contains(&light.id)
    };
    let quality_control: Vec<_> = baseline_lights
        .iter()
        .filter(|light| casts_shadow(light))
        .map(|&light| SceneLight {
            intensity: if light.kind == LightKind::Directional {
                light.intensity
            } else {
                QUALITY_LOCAL_INTENSITY
            },
            ..light
        })
        .collect();
    let quality_shadowed: Vec<_> = quality_control
        .iter()
        .map(|&light| SceneLight {
            shadows: Some(LightShadows {
                cache_static: false,
            }),
            ..light
        })
        .collect();
    let quality_cameras = [
        ("original", fixture.camera),
        (
            "low-nave",
            Camera {
                pitch: -0.05,
                distance: 11.,
                target: [-4., 1.6, 0.],
                ..fixture.camera
            },
        ),
        (
            "courtyard",
            Camera {
                yaw: 1.22,
                pitch: 0.13,
                distance: 9.,
                target: [0., 4., 1.1],
            },
        ),
    ];
    let standard = RenderOverrides::default();
    let quality = RenderOverrides {
        parameters: BTreeMap::from([(
            "tonemap".into(),
            BTreeMap::from([("exposure".into(), json!(QUALITY_EXPOSURE))]),
        )]),
        ..Default::default()
    };
    let mut adapter = String::new();
    let mut results = Vec::new();
    let mut passed = true;
    for (label, route, scope) in [
        ("forward", RenderPath::Forward, "geometry"),
        ("deferred", RenderPath::Deferred, "lighting"),
    ] {
        let mut control_renderer =
            VulkanRenderer::new_at(root.to_owned()).map_err(|e| e.to_string())?;
        let mut candidate_renderer =
            VulkanRenderer::new_at(root.to_owned()).map_err(|e| e.to_string())?;
        for renderer in [&mut control_renderer, &mut candidate_renderer] {
            if !renderer.device_name().contains(lighting::REFERENCE_ADAPTER)
                || !renderer.capabilities().shadowed_resident_scene
            {
                return Err(format!(
                    "R5.3 requires RTX 4080 SUPER resident rendering, selected {}",
                    renderer.device_name()
                ));
            }
            adapter = renderer.device_name().to_owned();
            renderer.set_detailed_stats(false);
            renderer.set_frame_profiling(true);
        }
        let graph = default_graph(route);
        let render =
            |renderer: &mut VulkanRenderer, scene: &mut ResidentScene, camera, overrides| {
                renderer
                    .render_scene(
                        SceneInput::Retained(scene),
                        camera,
                        SIZE[0],
                        SIZE[1],
                        &graph,
                        &BTreeMap::new(),
                        overrides,
                    )
                    .map_err(|e| e.to_string())
            };
        let mut control_scene = scene_with_lights(&fixture, &baseline_lights)?;
        let mut candidate_scene = scene_with_lights(&fixture, &baseline_lights)?;
        let mut modes = Vec::new();
        let mut cached_pixels = Vec::new();
        for (index, (mode, cache_static)) in [("cached", true), ("redraw", false)]
            .into_iter()
            .enumerate()
        {
            let lights: Vec<_> = baseline_lights
                .iter()
                .map(|&light| SceneLight {
                    shadows: casts_shadow(&light).then_some(LightShadows { cache_static }),
                    ..light
                })
                .collect();
            candidate_scene.apply(SceneUpdate::Delta {
                base: index as u64,
                revision: index as u64 + 1,
                time: 0.,
                environment: None,
                lights: &lights,
                changes: &[],
            })?;
            let (stats, p95, pixels) = measure(
                (label, mode, !cache_static),
                &fixture,
                scope,
                [&mut control_renderer, &mut candidate_renderer],
                |renderer, camera| render(renderer, &mut control_scene, camera, &standard),
                |renderer, camera| {
                    let frame = render(renderer, &mut candidate_scene, camera, &standard)?;
                    let work = renderer
                        .last_frame_work()
                        .ok_or("R5.3 missing completed work")?;
                    if work.shadow_views != EXPECTED_VIEWS
                        || work.clustered_local_lights != 257
                        || !work.resident_scene
                    {
                        return Err("R5.3 selected the wrong scene workload".into());
                    }
                    Ok((frame, work.shadow_views_redrawn))
                },
                output,
            )?;
            if cache_static {
                cached_pixels = pixels;
            } else if cached_pixels != pixels {
                return Err(format!("{label}: cached and redrawn shadow images differ"));
            }
            passed &= p95 <= BUDGET_MS;
            modes.push(stats);
        }
        control_scene.apply(SceneUpdate::Delta {
            base: 0,
            revision: 1,
            time: 0.,
            environment: None,
            lights: &quality_control,
            changes: &[],
        })?;
        candidate_scene.apply(SceneUpdate::Delta {
            base: 2,
            revision: 3,
            time: 0.,
            environment: None,
            lights: &quality_shadowed,
            changes: &[],
        })?;
        let mut quality_recording = Vec::new();
        for (name, camera) in quality_cameras {
            let before_control = control_renderer.performance();
            let before_shadowed = candidate_renderer.performance();
            let baseline = render(&mut control_renderer, &mut control_scene, camera, &quality)?;
            let candidate = render(
                &mut candidate_renderer,
                &mut candidate_scene,
                camera,
                &quality,
            )?;
            quality_recording.push(json!({
                "camera":name,
                "control":{"before":before_control,"after":control_renderer.performance()},
                "shadowed":{"before":before_shadowed,"after":candidate_renderer.performance()},
            }));
            crate::write_png(
                &output.join(format!("{label}-quality-{name}-control.png")),
                &baseline,
            )?;
            crate::write_png(
                &output.join(format!("{label}-quality-{name}-shadows.png")),
                &candidate,
            )?;
        }
        results.push(json!({"path":label,"receiver":scope,"modes":modes,
            "quality_recording":quality_recording,"identical_cached_and_redrawn_rgba8":true}));
    }
    let inventory = fixture
        .inventory
        .as_object_mut()
        .ok_or("Invalid S4 fixture inventory")?;
    inventory.remove("point_lights_rendered");
    inventory.insert("point_lights_submitted".into(), json!(256));
    fixture.inventory["sun"]["binding"] = json!("ECS-compatible directional record in every mode");
    write(
        &output.join("shadows-report.json"),
        &json!({
            "status":if passed {"passed"} else {"over_budget"},
            "schema_version":1,"adapter":adapter,"resolution":SIZE,"fixture":fixture.inventory,
            "camera":fixture.camera,"shadowed_point":SHADOWED_POINT,"spot":baseline_lights.last(),
            "sun_cascades":4,"atlas_views":EXPECTED_VIEWS,"budget_p95_ms":BUDGET_MS,
            "warmup_pairs":WARMUP,"pairs_per_mode":SAMPLES,"graphs":results,
            "quality_captures":{"camera_presets":quality_cameras,"lights":quality_shadowed,"exposure":QUALITY_EXPOSURE},
        }),
    )?;
    if !passed {
        return Err("R5.3 shadows exceeded the 2.5 ms p95 budget".into());
    }
    Ok(())
}
