use super::{SIZE, fixtures::Fixture, lighting::s4_lights, write};
use module_engine_core::{Camera, Frame, GpuTimings, RenderOverrides, SceneUpdate};
use module_engine_vulkan::{RenderPath, ResidentScene, SceneInput, VulkanRenderer, temporal_graph};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const WARMUP: usize = 10;
const FRAMES: usize = 12;
const EDGE_THRESHOLD: f32 = 0.05;
const EXPOSURE: [f32; 3] = [1.4, 1. / 60., 400.];

pub(super) fn run(root: &Path, output: &Path) -> Result<(), String> {
    let mut fixture = Fixture::load("S4", root)?;
    fixture.scene.lights = s4_lights(&fixture)?;
    let configs = [
        overrides(true, false),
        overrides(false, true),
        overrides(false, false),
        RenderOverrides {
            parameters: BTreeMap::from([(
                "taa".into(),
                BTreeMap::from([("history_weight".into(), json!(0.))]),
            )]),
            ..overrides(true, false)
        },
    ];
    let linear = std::array::from_fn::<_, 256, _>(|value| {
        let srgb = value as f32 / 255.;
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    });
    let mut graphs = Vec::new();
    let mut adapter = String::new();
    let mut passed = true;
    for (label, path) in [
        ("forward", RenderPath::Forward),
        ("deferred", RenderPath::Deferred),
    ] {
        let render = || -> Result<VulkanRenderer, String> {
            let mut renderer =
                VulkanRenderer::new_at(root.to_owned()).map_err(|err| err.to_string())?;
            if !renderer.device_name().contains("RTX 4080 SUPER")
                || !renderer.capabilities().clustered_resident_scene
            {
                return Err(format!(
                    "R5.5 S4 requires the reference discrete GPU and resident lighting; selected {}",
                    renderer.device_name()
                ));
            }
            renderer.set_detailed_stats(false);
            renderer.set_frame_profiling(true);
            Ok(renderer)
        };
        let [mut taa, mut fxaa, mut spatial, mut jitter] =
            [render()?, render()?, render()?, render()?];
        let scene = || -> Result<ResidentScene, String> {
            let mut resident = ResidentScene::default();
            resident.apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: fixture.scene.clone(),
            })?;
            Ok(resident)
        };
        let [
            mut taa_scene,
            mut fxaa_scene,
            mut spatial_scene,
            mut jitter_scene,
        ] = [scene()?, scene()?, scene()?, scene()?];
        adapter = taa.device_name().to_owned();
        let mut graph = temporal_graph(path);
        let tone = graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "tonemap")
            .unwrap();
        tone.module = "gpu.camera_tonemap".into();
        tone.params =
            json!({"f_number":EXPOSURE[0],"shutter_seconds":EXPOSURE[1],"iso":EXPOSURE[2]});
        let sources = BTreeMap::new();
        let draw = |renderer: &mut VulkanRenderer,
                    resident: &mut ResidentScene,
                    camera,
                    size: [usize; 2],
                    config: usize| {
            renderer
                .render_scene(
                    SceneInput::Retained(resident),
                    camera,
                    size[0],
                    size[1],
                    &graph,
                    &sources,
                    &configs[config],
                )
                .map_err(|err| err.to_string())
        };
        let folder = output.join(label);
        std::fs::create_dir(&folder).map_err(|error| error.to_string())?;
        let mut scores = Vec::new();
        let mut previous: Option<EdgeSamples> = None;
        let mut total = Score::default();
        for index in 0..WARMUP + FRAMES {
            let camera = camera_at(fixture.camera, index);
            let current = draw(&mut taa, &mut taa_scene, camera, SIZE, 0)?;
            let legacy = draw(&mut fxaa, &mut fxaa_scene, camera, SIZE, 1)?;
            let no_history = draw(&mut jitter, &mut jitter_scene, camera, SIZE, 3)?;
            if index < WARMUP {
                continue;
            }
            let reference = draw(
                &mut spatial,
                &mut spatial_scene,
                camera,
                [2 * SIZE[0], 2 * SIZE[1]],
                2,
            )?;
            let samples = edge_samples([&current, &legacy, &no_history], &reference, &linear);
            let score = score_edges(&samples, previous.as_ref());
            let num = index - WARMUP;
            crate::write_png(&folder.join(format!("taa-{num:02}.png")), &current)?;
            crate::write_png(&folder.join(format!("fxaa-{num:02}.png")), &legacy)?;
            if [0, FRAMES / 2, FRAMES - 1].contains(&num) {
                crate::write_png(&folder.join(format!("spatial-2x-{num:02}.png")), &reference)?;
                crate::write_png(&folder.join(format!("jitter-{num:02}.png")), &no_history)?;
            }
            scores.push(json!({
                "frame":num,"camera":camera,"edge_score":score.summary(),
                "taa_timings":current.timings,"fxaa_timings":legacy.timings,
                "taa_ms":gpu_pass_ms(&current, "taa")?,"fxaa_ms":gpu_pass_ms(&legacy, "aa")?,
                "taa_culling":taa.last_frame_work().and_then(|work| work.culling_mode).map(|mode|format!("{mode:?}")),
            }));
            total.accumulate(score);
            previous = Some(samples);
        }
        let good = total.edge_count > 0
            && total.churn_count > 0
            && total.churn[0] < total.churn[1]
            && total.error[0] <= total.error[1] * 1.05;
        passed &= good;

        // A bypass followed by the first enabled frame isolates the ordinary
        // geometry path with zero jitter and zero temporal weight.
        let camera = camera_at(fixture.camera, WARMUP + FRAMES - 1);
        let ordinary = draw(&mut jitter, &mut jitter_scene, camera, SIZE, 2)?;
        let unjittered = draw(&mut jitter, &mut jitter_scene, camera, SIZE, 3)?;
        let changed_pixels = ordinary
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(unjittered.rgba.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        draw(&mut taa, &mut taa_scene, camera, SIZE, 2)?;
        let reference = draw(
            &mut spatial,
            &mut spatial_scene,
            camera,
            [2 * SIZE[0], 2 * SIZE[1]],
            2,
        )?;
        let legacy = draw(&mut fxaa, &mut fxaa_scene, camera, SIZE, 1)?;
        let mut held = Score::default();
        let mut previous = None;
        for frame in 0..WARMUP + FRAMES {
            let current = draw(&mut taa, &mut taa_scene, camera, SIZE, 0)?;
            let no_history = draw(&mut jitter, &mut jitter_scene, camera, SIZE, 3)?;
            if frame >= WARMUP {
                let samples = edge_samples([&current, &legacy, &no_history], &reference, &linear);
                held.accumulate(score_edges(&samples, previous.as_ref()));
                previous = Some(samples);
            }
        }
        graphs.push(json!({"path":label,"passed":good,"aggregate":total.summary(),"frames":scores,
            "diagnostic":{"unjittered_geometry_path_changed_pixels":changed_pixels,"held_camera":held.summary()}}));
    }
    write(
        &output.join("temporal-report.json"),
        &json!({
            "schema_version":2,"scene":"S4","fixture":fixture.inventory,"adapter":adapter,
            "status":if passed {"passed"} else {"over_error_budget"},
            "resolution":SIZE,"spatial_reference_resolution":[2 * SIZE[0], 2 * SIZE[1]],
            "lights":fixture.scene.lights.len(),"warmup_frames":WARMUP,"scored_frames":FRAMES,
            "ssao":false,"linear_edge_threshold":EDGE_THRESHOLD,"max_taa_relative_edge_error":1.05,
            "camera_exposure":{"f_number":EXPOSURE[0],"shutter_seconds":EXPOSURE[1],"iso":EXPOSURE[2],"curve":"ACES"},
            "columns":["taa","fxaa","jitter_without_history"],"graphs":graphs,
        }),
    )?;
    if passed {
        Ok(())
    } else {
        Err("TAA did not improve moving-edge stability within the spatial error budget on both stock paths".into())
    }
}

fn camera_at(mut camera: Camera, index: usize) -> Camera {
    camera.pitch = 0.10;
    camera.target = [-5.0 - index as f32 * 0.025, 0.45, index as f32 * 0.0125];
    camera
}

fn overrides(taa: bool, fxaa: bool) -> RenderOverrides {
    RenderOverrides {
        enabled: BTreeMap::from([
            ("taa".into(), taa),
            ("aa".into(), fxaa),
            ("ao".into(), false),
        ]),
        ..Default::default()
    }
}

fn luma(pixel: &[u8], linear: &[f32; 256]) -> f32 {
    0.2126 * linear[pixel[0] as usize]
        + 0.7152 * linear[pixel[1] as usize]
        + 0.0722 * linear[pixel[2] as usize]
}

fn downsample_luma(frame: &Frame, linear: &[f32; 256]) -> Vec<f32> {
    let stride = frame.width * 4;
    let mut output = Vec::with_capacity(SIZE[0] * SIZE[1]);
    for rows in frame.rgba.chunks_exact(2 * stride) {
        let (top, bottom) = rows.split_at(stride);
        output.extend(
            top.as_chunks::<8>()
                .0
                .iter()
                .zip(bottom.as_chunks::<8>().0)
                .map(|(a, b)| {
                    (luma(a, linear)
                        + luma(&a[4..], linear)
                        + luma(b, linear)
                        + luma(&b[4..], linear))
                        * 0.25
                }),
        );
    }
    output
}

fn edge_samples(frames: [&Frame; 3], reference: &Frame, linear: &[f32; 256]) -> EdgeSamples {
    let reference = downsample_luma(reference, linear);
    let errors = frames[0]
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frames[1].rgba.as_chunks::<4>().0)
        .zip(frames[2].rgba.as_chunks::<4>().0)
        .zip(&reference)
        .map(|(((t, f), j), &r)| {
            [
                luma(t, linear) - r,
                luma(f, linear) - r,
                luma(j, linear) - r,
            ]
        })
        .collect();
    EdgeSamples { reference, errors }
}

#[derive(Default)]
struct Score {
    edge_count: u64,
    churn_count: u64,
    error: [f64; 3],
    churn: [f64; 3],
}

impl Score {
    fn accumulate(&mut self, other: Self) {
        self.edge_count += other.edge_count;
        self.churn_count += other.churn_count;
        for index in 0..self.error.len() {
            self.error[index] += other.error[index];
            self.churn[index] += other.churn[index];
        }
    }

    fn summary(&self) -> Value {
        json!({"edge_samples":self.edge_count,"adjacent_edge_samples":self.churn_count,
            "edge_mean_absolute_error":self.error.map(|e|e / self.edge_count.max(1) as f64),
            "edge_mean_absolute_error_change":self.churn.map(|e|e / self.churn_count.max(1) as f64)})
    }
}

struct EdgeSamples {
    reference: Vec<f32>,
    errors: Vec<[f32; 3]>,
}

fn score_edges(current: &EdgeSamples, previous: Option<&EdgeSamples>) -> Score {
    let [width, height] = SIZE;
    let edge = |image: &[f32], pixel: usize| {
        (image[pixel - 1] - image[pixel + 1])
            .abs()
            .max((image[pixel - width] - image[pixel + width]).abs())
            >= EDGE_THRESHOLD
    };
    let mut output = Score::default();
    for row in 1..height - 1 {
        for column in 1..width - 1 {
            let pixel = row * width + column;
            let current_edge = edge(&current.reference, pixel);
            if current_edge {
                output.edge_count += 1;
                for index in 0..output.error.len() {
                    output.error[index] += f64::from(current.errors[pixel][index].abs());
                }
            }
            if let Some(before) = previous
                && (current_edge || edge(&before.reference, pixel))
            {
                output.churn_count += 1;
                for index in 0..output.churn.len() {
                    output.churn[index] += f64::from(
                        (current.errors[pixel][index] - before.errors[pixel][index]).abs(),
                    );
                }
            }
        }
    }
    output
}

fn gpu_pass_ms(frame: &Frame, id: &str) -> Result<f64, String> {
    let Some(GpuTimings::Available { passes, .. }) =
        frame.timings.as_deref().and_then(|t| t.gpu.as_ref())
    else {
        return Err("GPU timestamps are unavailable for the R5.5 S4 frame".into());
    };
    passes
        .iter()
        .find(|pass| pass.id == id && !pass.bypassed)
        .map(|pass| pass.ms)
        .ok_or_else(|| format!("GPU timestamps do not include active pass {id}"))
}
