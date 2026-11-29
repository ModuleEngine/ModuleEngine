//! Reproducible reference scenes for post-effect replacement.
use crate::{
    distribution, game_host, game_package, project,
    workspace_files::{self, ProjectTemplate},
};
use module_engine_core::{
    AuthoredName, AuthoredObject, GameInput, GpuTimings, GraphDocument, Transform, WorldObject,
    make_edge, make_node,
};
use module_engine_project::hash_file;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Instant};

pub(crate) const WIDTH: usize = 960;
pub(crate) const HEIGHT: usize = 540;
pub(crate) const TICK: u64 = 3;
const GAIN: f64 = 0.72;
pub(crate) const EFFECT: &str = "mf-effect";

pub fn baseline(source: &Path, output: &Path) -> Result<(), String> {
    let source = source.canonicalize().map_err(|error| error.to_string())?;
    let starter = project::read(&source)?;
    let distribution = distribution::detect(&source, &starter, None)?;
    let compiler = distribution.compile_root()?;
    let backend = &distribution.package_root;
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let output = output.canonicalize().map_err(|error| error.to_string())?;
    let before_errors = module_engine_vulkan::validation_error_count();
    let mut scenes = Vec::new();

    for (label, animated) in [("post-effect", false), ("character", true)] {
        let created = workspace_files::new_project_with_choice(
            &source,
            &output.join(label),
            &starter,
            &distribution,
            ProjectTemplate::Empty,
            crate::engine_profiles::EngineChoice::Selected(
                crate::engine_profiles::ProfileKind::Neutral,
            ),
        )?;
        let root = created.path.parent().ok_or("Project has no folder")?;
        let mut document = created.document;
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: if animated {
                [255; 4]
            } else {
                [64, 157, 230, 255]
            },
        });
        object.name = AuthoredName::Text(if animated { "Wave" } else { "Blue cube" }.into());
        let mut model_hash = None;
        if animated {
            let model = "assets/models/wave.gltf";
            let path = root.join(model);
            fs::create_dir_all(path.parent().unwrap()).map_err(|error| error.to_string())?;
            fs::write(
                &path,
                include_bytes!("../../../examples/modular-post-effect/wave.gltf"),
            )
            .map_err(|error| error.to_string())?;
            model_hash = Some(hash_file(&path)?);
            object
                .components
                .insert("mesh".into(), json!({"path":model}));
        } else {
            install_reference_pass(&mut document)?;
        }
        let game = document.game.as_mut().ok_or("Expected a neutral game")?;
        game.scenes
            .get_mut(&game.entry_scene)
            .ok_or("No entry scene")?
            .objects = vec![object];
        project::save(&created.path, &document)?;
        let document = project::read(&created.path)?;
        let project_hash = hash_file(&created.path)?;
        let mut host = game_host::new_at(
            document.clone(),
            root,
            backend,
            Some(&compiler),
            game_host::world_kind(&document)?,
        )?;
        host.set_detailed_stats(true);
        host.set_frame_profiling(true);
        let rest = animated.then(|| host.render(WIDTH, HEIGHT)).transpose()?;
        for _ in 0..TICK {
            host.step(1. / 60., &GameInput::default())?;
        }
        let frame = host.render(WIDTH, HEIGHT)?;
        if !frame.is_valid() || frame.stats.visible_objects != 1 {
            return Err(format!(
                "{label}: expected one visible object, got {:?}",
                frame.stats
            ));
        }
        if rest.is_some_and(|rest| rest.rgba == frame.rgba) {
            return Err(
                "Wave clip produced identical pixels at rest and at the capture tick".into(),
            );
        }
        let game_png = output.join(format!("{label}-game.png"));
        module_engine_player::write_png(&game_png, &frame)?;
        let mut runs = Vec::new();
        for _ in 0..3 {
            let mut samples = Vec::new();
            for _ in 0..30 {
                let start = Instant::now();
                let frame = host.render(WIDTH, HEIGHT)?;
                let wall_ms = start.elapsed().as_secs_f64() * 1000.;
                let timings = frame.timings.ok_or("Frame profiling data is missing")?;
                if !matches!(timings.gpu, Some(GpuTimings::Available { .. })) {
                    return Err(format!("{label}: Vulkan timestamps are unavailable"));
                }
                samples.push(json!({"wall_ms":wall_ms,"timings":timings}));
            }
            runs.push(samples);
        }
        let adapter = host.device.clone();
        let camera = host.camera;
        drop(host);
        let player = game_package::export(
            &document,
            root,
            backend,
            &compiler,
            &output.join(format!("{label}-player")),
        )?;
        let capture = verify_player(&player, &output.join(format!("{label}-player-evidence")))?;
        let game_hash = hash_file(&game_png)?;
        if game_hash != capture["png_sha256"] || project_hash != hash_file(&created.path)? {
            return Err(format!(
                "{label}: Game/Player pixels or saved project bytes differ"
            ));
        }
        scenes.push(json!({"scene":label,"project":created.path,"project_sha256":project_hash,
            "model_sha256":model_hash,"game_png_sha256":game_hash,"player":capture,"adapter":adapter,
            "camera":camera,"tick":TICK,"seconds":TICK as f64 / 60.,"samples":runs}));
    }
    if before_errors != module_engine_vulkan::validation_error_count() {
        return Err("Vulkan validation reported errors".into());
    }
    fs::write(output.join("baseline.json"), serde_json::to_vec_pretty(&json!({
        "scenes":scenes,"pixels":[WIDTH,HEIGHT],"gain":GAIN,"clip":"Wave","bone":"Right arm",
        "timing":"Offscreen profiled render at a held tick, 3 runs of 30 samples after the capture",
        "tolerance":"Exact pixels for the same effect. For paired warm timings use max(5%, twice the baseline run-median spread)."
    })).map_err(|error| error.to_string())?).map_err(|error| error.to_string())
}

fn install_reference_pass(document: &mut GraphDocument) -> Result<(), String> {
    let graph = document
        .root
        .nodes
        .iter_mut()
        .find(|node| node.module == "render.vulkan")
        .and_then(|node| node.subgraph.as_deref_mut())
        .ok_or("No Vulkan render graph")?;
    let tonemap = graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "tonemap")
        .ok_or("No tonemap")?;
    tonemap.params["exposure"] = json!(1.2);
    let ao = graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "ao")
        .ok_or("No ambient occlusion pass")?;
    ao.params["strength"] = json!(0.65);
    graph.nodes.push(make_node(
        EFFECT, "gpu.custom", "Post effect", [865., 230.],
        json!({"source_id": EFFECT, "manifest": module_engine_vulkan::custom_compute_manifest(), "gain": GAIN}),
    ));
    graph
        .edges
        .retain(|edge| !(edge.from_node == "ao" && edge.to_node == "tonemap"));
    graph.edges.extend([
        make_edge("ao", "color", EFFECT, "color"),
        make_edge(EFFECT, "color", "tonemap", "color"),
    ]);
    document.shader_sources.insert(
        EFFECT.into(),
        module_engine_vulkan::demo_custom_compute_source(),
    );
    Ok(())
}

pub(crate) fn verify_player(package: &Path, output: &Path) -> Result<Value, String> {
    let executable = package.join(module_engine_player::package::PLAYER_EXECUTABLE);
    let result = Command::new(&executable)
        .arg("--verify-package")
        .arg(package)
        .arg(output)
        .current_dir(package)
        .env_remove("PATH")
        .env_remove("MODULE_ENGINE_DXC")
        .output()
        .map_err(|error| error.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "Standalone Player failed: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    fs::write(output.join("stdout.log"), result.stdout).map_err(|error| error.to_string())?;
    fs::write(output.join("stderr.log"), result.stderr).map_err(|error| error.to_string())?;
    Ok(
        json!({"exe_sha256":hash_file(&executable)?,"png_sha256":hash_file(&output.join("player-frame.png"))?}),
    )
}
