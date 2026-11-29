//! End-to-end material authoring and Player capture on pinned Khronos models.
use super::{BrowserAction, Editor, import_resource_transaction};
use crate::{distribution, game_package, project, workspace_files};
use eframe::egui;
use module_engine_content::{ContentLibrary, LoadedModel};
use module_engine_core::{
    AuthoredName, AuthoredObject, GpuTimings, LIGHT_COMPONENT, MATERIAL_ASSET_COMPONENT,
    TextureEncoding, Transform, WorldObject, transform_point,
};
use module_engine_project::{AssetManifest, AssetWorkspace, asset_reference, hash_file};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const REVISION: &str = "e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea";
const SAMPLES: [(&str, &str, usize); 2] = [
    (
        "DamagedHelmet",
        "Models/DamagedHelmet/glTF-Binary/DamagedHelmet.glb",
        1,
    ),
    (
        "FlightHelmet",
        "Models/FlightHelmet/glTF/FlightHelmet.gltf",
        6,
    ),
];

pub fn run(source: &Path, fixtures: &Path, output: &Path) -> Result<Value, String> {
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    let original_hash = hash_file(&source)?;
    let original = project::read(&source)?;
    let distribution = distribution::detect(&source, &original, None)?;
    let compiler = distribution.compile_root()?;
    let backend = &distribution.package_root;
    let fixtures = fixtures.canonicalize().map_err(|e| e.to_string())?;
    let source_hashes = verify_originals(&fixtures)?;
    fs::create_dir(output).map_err(|e| format!("Material evidence directory: {e}"))?;
    let output = output.canonicalize().map_err(|e| e.to_string())?;
    let personal = output.join("editor-personal");
    fs::create_dir(&personal).map_err(|e| e.to_string())?;

    let created = workspace_files::new_project(
        &source,
        &output.join("author"),
        &original,
        &distribution,
        workspace_files::ProjectTemplate::Empty,
    )?;
    let root = created.path.parent().ok_or("Author project has no root")?;
    let mut document = created.document;
    let workspace = AssetWorkspace::new(root, Vec::<String>::new())?;
    let mut imported = Vec::new();
    let mut inventory = Vec::new();
    for (ordinal, (name, relative, primitives)) in SAMPLES.into_iter().enumerate() {
        let path = import_resource_transaction(root, &fixtures.join(relative), "assets", |path| {
            Ok((path.clone(), workspace.adopt_import(&document, &[path])?))
        })?;
        let (model_path, operation) = path;
        document = operation.document;
        let manifest = AssetManifest::from_value(&document.asset_manifest)?;
        let mut content = ContentLibrary::new(root)?;
        let model = content.load_model(&model_path)?;
        inventory.push(inspect_model(name, primitives, &model)?);
        let id = manifest
            .assets
            .iter()
            .find(|(_, asset)| asset.path == model_path)
            .map(|(id, _)| id)
            .ok_or("Imported model has no stable asset ID")?;
        let mut object = AuthoredObject::new(WorldObject {
            id: (ordinal + 1) as u64,
            parent: None,
            transform: frame_sample(&model, if ordinal == 0 { -1.15 } else { 1.15 })?,
            color: [255; 4],
        });
        object.name = AuthoredName::Text(name.into());
        object
            .components
            .insert("mesh".into(), json!({"path": asset_reference(id)}));
        imported.push(object);
    }
    let game = document
        .game
        .as_mut()
        .ok_or("Acceptance project has no game")?;
    game.scenes
        .get_mut(&game.entry_scene)
        .ok_or("Acceptance project has no scene")?
        .objects = imported;
    project::save(&created.path, &document)?;
    let author_distribution = distribution::detect(&created.path, &document, None)?;
    let mut editor = Editor::new_with_diagnostic_personal_root(
        document,
        created.path.clone(),
        author_distribution,
        Some(personal),
    );
    let context = egui::Context::default();
    let material_path = "assets/Helmet surface.material";
    asset_command(
        &mut editor,
        &context,
        BrowserAction::NewMaterial {
            path: material_path.into(),
        },
    )?;
    let manifest = AssetManifest::from_value(&editor.document.asset_manifest)?;
    let (material_id, _) = manifest
        .assets
        .iter()
        .find(|(_, entry)| entry.path == material_path)
        .ok_or("New Material did not create an asset entry")?;

    let mut candidate = editor.document.clone();
    let game = candidate.game.as_mut().unwrap();
    game.scenes.get_mut(&game.entry_scene).unwrap().objects[0]
        .components
        .insert(
            MATERIAL_ASSET_COMPONENT.into(),
            json!({"asset": asset_reference(material_id)}),
        );
    editor.commit_scene_document(candidate, "Assign Helmet surface")?;
    if !editor.save_workflow() {
        return Err(editor.status.clone());
    }
    let lighting = edit_light_in_retained_preview(&mut editor, &output)?;

    let mut captures = Vec::new();
    for (label, roughness) in [("before", 0.95), ("after", 0.12)] {
        let manifest = AssetManifest::from_value(&editor.document.asset_manifest)?;
        let draft = json!({"schema_version":1,"roughness":roughness});
        let (sphere_adapter, sphere) = crate::material_preview::capture_draft(
            root,
            backend,
            &draft,
            &editor.document.asset_manifest,
        )?;
        if sphere.stats.triangles == 0
            || hash_file(&root.join(material_path))? != manifest.assets[material_id].sha256
        {
            return Err(
                "Draft preview did not render without changing the authored material".into(),
            );
        }
        let sphere_path = output.join(format!("{label}-draft-sphere.png"));
        module_engine_player::write_png(&sphere_path, &sphere)?;
        let sphere_hash = hash_file(&sphere_path)?;
        let bytes = serde_json::to_vec_pretty(&draft).map_err(|e| e.to_string())?;
        asset_command(
            &mut editor,
            &context,
            BrowserAction::SaveMaterial {
                id: material_id.clone(),
                expected_hash: manifest.assets[material_id].sha256.clone(),
                bytes,
            },
        )?;
        let document = project::read(&created.path)?;
        let (preview_root, preview_compiler, world) = editor.game_context()?;
        editor.game_workbench.ensure_preview(
            &editor.document,
            &preview_root,
            preview_compiler.as_deref(),
            world,
        )?;
        let authored = editor
            .game_workbench
            .preview_host
            .as_mut()
            .ok_or("Authored preview was not retained")?;
        let snapshot = authored.author_snapshot()?;
        if snapshot
            .items
            .iter()
            .filter(|item| item.id == 1)
            .any(|item| {
                item.material
                    .pbr
                    .as_ref()
                    .is_none_or(|surface| surface.roughness != roughness as f32)
            })
            || !snapshot.items.iter().any(|item| item.id == 1)
        {
            return Err("Saved material roughness did not reach the authored snapshot".into());
        }

        let mut graph_evidence = Vec::new();
        let mut gpu = module_engine_vulkan::VulkanRenderer::new_at(backend.clone())
            .map_err(|e| e.to_string())?;
        for (name, path) in [
            ("forward", module_engine_vulkan::RenderPath::Forward),
            ("deferred", module_engine_vulkan::RenderPath::Deferred),
        ] {
            let evidence = output.join(format!("{label}-{name}.png"));
            let frame = gpu
                .render(
                    &snapshot,
                    authored.camera,
                    960,
                    540,
                    &module_engine_vulkan::default_graph(path),
                    &Default::default(),
                    &Default::default(),
                )
                .map_err(|e| e.to_string())?;
            if frame.stats.triangles == 0 {
                return Err(format!("{label} {name}: no rendered triangles"));
            }
            let work = gpu.last_frame_work().ok_or("GPU work receipt missing")?;
            if work.material_bc7_images != 14 || work.material_bc5_images != 6 {
                return Err(format!(
                    "{label} {name}: expected 14 BC7 and six BC5 images, got {} BC7 and {} BC5 on {}",
                    work.material_bc7_images,
                    work.material_bc5_images,
                    gpu.device_name()
                ));
            }
            module_engine_player::write_png(&evidence, &frame)?;
            graph_evidence.push(json!({"path":name,"adapter":gpu.device_name(),"width":frame.width,"height":frame.height,
                "file":evidence.file_name(),"sha256":hash_file(&evidence)?,"work":work}));
        }
        drop(gpu);
        let mut evidence = capture_authored_player(
            authored, &document, root, backend, &compiler, &output, label,
        )?;
        evidence["roughness"] = json!(roughness);
        evidence["graphs"] = json!(graph_evidence);
        evidence["draft_sphere"] = json!({"sha256":sphere_hash,"adapter":sphere_adapter,"width":sphere.width,"height":sphere.height});
        captures.push(evidence);
    }
    if captures[0]["player_png_sha256"] == captures[1]["player_png_sha256"] {
        return Err("Material edit produced identical Player pixels".into());
    }
    if captures[0]["draft_sphere"]["sha256"] == captures[1]["draft_sphere"]["sha256"] {
        return Err("Draft roughness produced identical material sphere pixels".into());
    }
    if hash_file(&source)? != original_hash {
        return Err("Material check changed the input project".into());
    }
    let report = json!({"schema_version":3,"check":"Khronos material draft, live Editor light and Player", "khronos_revision":REVISION,
        "fixture_hashes":source_hashes,"models":inventory,"lighting":lighting,"captures":captures,"input_project_unchanged":true});
    fs::write(
        output.join("material-report.json"),
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(report)
}

/// Reopen the project saved by the native Details Apply, render it and verify
/// the independently launched Player exported from that same saved project.
pub fn run_applied(source: &Path, baseline: &Path, output: &Path) -> Result<Value, String> {
    let source = source.canonicalize().map_err(|error| error.to_string())?;
    let root = source.parent().ok_or("Missing project root")?;
    let source_hash = hash_file(&source)?;
    let document = project::read(&source)?;
    let distribution = distribution::detect(&source, &document, None)?;
    let compiler = distribution.compile_root()?;
    let backend = distribution.package_root.clone();
    let manifest = AssetManifest::from_value(&document.asset_manifest)?;
    let path = "assets/Helmet surface.material";
    let material = manifest
        .assets
        .values()
        .find(|entry| entry.path == path)
        .ok_or("The applied material is missing from the saved project")?;
    let material_hash = hash_file(&root.join(path))?;
    if material_hash != material.sha256 {
        return Err("Saved material bytes differ from the saved Project manifest".into());
    }
    let value: Value =
        serde_json::from_slice(&fs::read(root.join(path)).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
    let roughness = value["roughness"].as_f64().ok_or("No saved Roughness")?;
    if roughness <= 0.22 {
        return Err(format!(
            "Expected a value changed by dragging Roughness, got {roughness}"
        ));
    }
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let personal = output.join("personal");
    fs::create_dir(&personal).map_err(|error| error.to_string())?;
    let mut editor = Editor::new_with_diagnostic_personal_root(
        document.clone(),
        source.clone(),
        distribution,
        Some(personal),
    );
    let (preview_root, preview_compiler, world) = editor.game_context()?;
    editor.game_workbench.ensure_preview(
        &editor.document,
        &preview_root,
        preview_compiler.as_deref(),
        world,
    )?;
    let authored = editor
        .game_workbench
        .preview_host
        .as_mut()
        .ok_or("Missing authored preview")?;
    let snapshot = authored.author_snapshot()?;
    let mut items = snapshot.items.iter().filter(|item| item.id == 1).peekable();
    if items.peek().is_none()
        || items.any(|item| {
            item.material
                .pbr
                .as_ref()
                .is_none_or(|surface| surface.roughness != roughness as f32)
        })
    {
        return Err("Roughness saved through Details did not reach DamagedHelmet in Game".into());
    }
    let mut report = capture_authored_player(
        authored, &document, root, &backend, &compiler, output, "applied",
    )?;
    let baseline_hash = hash_file(baseline)?;
    if report["author_png_sha256"] == baseline_hash || hash_file(&source)? != source_hash {
        return Err(
            "Expected changed Game pixels and an unchanged saved Project during export".into(),
        );
    }
    report["source_sha256"] = json!(source_hash);
    report["material_sha256"] = json!(material_hash);
    report["roughness"] = json!(roughness);
    report["baseline_png_sha256"] = json!(baseline_hash);
    fs::write(
        output.join("applied-report.json"),
        serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    Ok(report)
}

fn capture_authored_player(
    authored: &mut crate::game_host::GameHost,
    document: &module_engine_core::GraphDocument,
    root: &Path,
    backend: &Path,
    compiler: &Path,
    output: &Path,
    label: &str,
) -> Result<Value, String> {
    let preview = output.join(format!("{label}-authored.png"));
    authored.set_frame_profiling(true);
    let frame = authored.render(960, 540)?;
    let Some(GpuTimings::Available { passes, .. }) = frame
        .timings
        .as_deref()
        .and_then(|timings| timings.gpu.as_ref())
    else {
        return Err("Authored frame did not provide Vulkan pass timings".into());
    };
    if !passes.iter().any(|pass| !pass.bypassed && pass.ms > 0.) {
        return Err("Authored frame has no measured active GPU passes".into());
    }
    module_engine_player::write_png(&preview, &frame)?;

    let player = game_package::export(
        document,
        root,
        backend,
        compiler,
        &output.join(format!("{label}-player")),
    )?;
    let player_output = output.join(format!("{label}-player-evidence"));
    let executable = player.join(module_engine_player::package::PLAYER_EXECUTABLE);
    let status = Command::new(&executable)
        .arg("--verify-package")
        .arg(&player)
        .arg(&player_output)
        .current_dir(&player)
        .output()
        .map_err(|e| e.to_string())?;
    fs::write(
        output.join(format!("{label}-player-stdout.log")),
        &status.stdout,
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        output.join(format!("{label}-player-stderr.log")),
        &status.stderr,
    )
    .map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err(format!(
            "{label} standalone Player: {}",
            String::from_utf8_lossy(&status.stderr)
        ));
    }
    let player_frame = player_output.join("player-frame.png");
    let authored_hash = hash_file(&preview)?;
    let player_hash = hash_file(&player_frame)?;
    if authored_hash != player_hash {
        return Err(format!(
            "{label}: authored preview and standalone Player produced different pixels"
        ));
    }
    let manifest_bytes = fs::read(player.join("player.json")).map_err(|e| e.to_string())?;
    let package: game_package::PlayerManifest =
        serde_json::from_slice(&manifest_bytes).map_err(|e| e.to_string())?;
    let block_count = package
        .files
        .keys()
        .filter(|path| path.starts_with(".textures/"))
        .count();
    if block_count != 20 {
        return Err(format!(
            "Player sealed {block_count} BC texture files, expected 20"
        ));
    }
    Ok(
        json!({"label": label, "author_png_sha256": authored_hash, "player_png_sha256": player_hash,
        "player_executable_sha256": hash_file(&executable)?, "player_block_textures": block_count,
        "authored_frame_timings": frame.timings}),
    )
}
fn edit_light_in_retained_preview(editor: &mut Editor, output: &Path) -> Result<Value, String> {
    let mut candidate = editor.document.clone();
    let game = candidate.game.as_mut().ok_or("No authored game project")?;
    let mut key = AuthoredObject::new(WorldObject {
        id: 3,
        parent: None,
        color: [255; 4],
        transform: Transform {
            translation: [-1.6, 2.0, 2.8],
            ..Default::default()
        },
    });
    key.name = AuthoredName::Text("Key light".into());
    let starting_value = json!({"kind":"point", "color":[1.,0.91,0.78], "intensity":1.,
        "range":12.,"inner_angle_degrees":20.,"outer_angle_degrees":35.});
    key.components
        .insert(LIGHT_COMPONENT.into(), starting_value);
    game.scenes
        .get_mut(&game.entry_scene)
        .ok_or("No authored entry scene")?
        .objects
        .push(key);
    editor.commit_scene_document(candidate, "Add point light")?;
    let (root, compiler, world) = editor.game_context()?;
    editor
        .game_workbench
        .ensure_preview(&editor.document, &root, compiler.as_deref(), world)?;

    let mut captures = Vec::new();
    for (label, intensity) in [("before", 1.), ("after", 35.)] {
        let mut candidate = editor.document.clone();
        let game = candidate.game.as_mut().unwrap();
        let scene = game.scenes.get_mut(&game.entry_scene).unwrap();
        scene
            .objects
            .iter_mut()
            .find(|object| object.object.id == 3)
            .unwrap()
            .components
            .get_mut(LIGHT_COMPONENT)
            .unwrap()["intensity"] = json!(intensity);
        editor.commit_scene_document(candidate, "Scene light intensity changed")?;
        let host = editor
            .game_workbench
            .preview_host
            .as_mut()
            .ok_or("No retained authored scene")?;
        let snapshot = host.author_snapshot()?;
        if !snapshot
            .lights
            .iter()
            .any(|light| light.id == 3 && light.intensity == intensity)
            || snapshot.items.iter().any(|item| item.id == 3)
        {
            return Err("The live editor scene did not receive the light intensity edit".into());
        }
        let frame = host.render(960, 540)?;
        let path = output.join(format!("{label}-authored-light.png"));
        module_engine_player::write_png(&path, &frame)?;
        captures.push(
            json!({"intensity_cd":intensity,"file":path.file_name(),"sha256":hash_file(&path)?}),
        );
    }
    if captures[0]["sha256"] == captures[1]["sha256"] {
        return Err("The accepted light intensity edit produced identical preview pixels".into());
    }
    if !editor.save_workflow() {
        return Err(editor.status.clone());
    }
    Ok(json!({"light_id":3,"captures":captures,"material_comparison_intensity_cd":35.}))
}

fn verify_originals(fixtures: &Path) -> Result<Value, String> {
    let mut paths = serde_json::Map::new();
    for line in include_str!("material_khronos_sha256.txt").lines() {
        let (expected, relative) = line
            .split_once("  ")
            .ok_or("Invalid fixture checksum entry")?;
        let file = module_engine_project::resolve_relative(fixtures, relative)?;
        let actual = hash_file(&file)?;
        if actual != expected {
            return Err(format!("Unexpected Khronos input SHA-256: {relative}"));
        }
        paths.insert(relative.into(), actual.into());
    }
    Ok(Value::Object(paths))
}

fn inspect_model(name: &str, primitive_count: usize, model: &LoadedModel) -> Result<Value, String> {
    if model.primitives.len() != primitive_count {
        return Err(format!("{name}: expected {primitive_count} primitives"));
    }
    let mut images = BTreeSet::new();
    let mut emissive = 0;
    for primitive in &model.primitives {
        let material = &primitive.material;
        let surface = material.pbr.as_ref().ok_or("glTF PBR data is missing")?;
        if primitive.mesh.normals.len() != primitive.mesh.vertices.len()
            || name == "FlightHelmet"
                && primitive.mesh.tangents.len() != primitive.mesh.vertices.len()
        {
            return Err(format!(
                "{name}: missing source normal or tangent attributes"
            ));
        }
        emissive += usize::from(surface.emissive_texture.is_some());
        for (role, texture, encoding) in [
            (
                "base color",
                &material.base_color_texture,
                material.base_color_encoding(),
            ),
            ("normal", &surface.normal_texture, TextureEncoding::Normal),
            (
                "metallic/roughness",
                &surface.metallic_roughness_texture,
                TextureEncoding::Linear,
            ),
            (
                "occlusion",
                &surface.occlusion_texture,
                TextureEncoding::Linear,
            ),
            (
                "emissive",
                &surface.emissive_texture,
                TextureEncoding::SrgbOpaque,
            ),
        ] {
            if role == "emissive" && name == "FlightHelmet" && texture.is_none() {
                continue;
            }
            let texture = texture
                .as_ref()
                .ok_or_else(|| format!("{name} is missing its {role} map"))?;
            let blocks = texture
                .blocks
                .as_ref()
                .ok_or_else(|| format!("{name} {role} has no BC mips"))?;
            if blocks.encoding != encoding {
                return Err(format!("{name} {role} has the wrong BC format"));
            }
            images.insert(std::sync::Arc::as_ptr(texture) as usize);
        }
    }
    Ok(
        json!({"name":name,"primitives":primitive_count,"distinct_maps":images.len(),"emissive_primitives":emissive,
        "imported_dependencies":model.dependencies}),
    )
}

fn frame_sample(model: &LoadedModel, x: f32) -> Result<Transform, String> {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for primitive in &model.primitives {
        for vertex in &primitive.mesh.vertices {
            let point = transform_point(primitive.transform, *vertex);
            for axis in 0..3 {
                lo[axis] = lo[axis].min(point[axis]);
                hi[axis] = hi[axis].max(point[axis]);
            }
        }
    }
    let span = lo
        .into_iter()
        .zip(hi)
        .map(|(low, high)| high - low)
        .fold(0., f32::max);
    if !span.is_finite() || span <= 0. {
        return Err("Khronos mesh bounds are invalid".into());
    }
    let scale = 1.9 / span;
    let center: [f32; 3] = std::array::from_fn(|axis| lo[axis].midpoint(hi[axis]));
    Ok(Transform {
        translation: [
            x - center[0] * scale,
            -center[1] * scale,
            -center[2] * scale,
        ],
        scale: [scale; 3],
        ..Default::default()
    })
}

fn asset_command(
    editor: &mut Editor,
    context: &egui::Context,
    action: BrowserAction,
) -> Result<(), String> {
    editor.request_asset_action(action, context);
    if editor.workflow.job.is_none() {
        return Err(format!(
            "Editor did not start the asset command: {}",
            editor.status
        ));
    }
    let started = Instant::now();
    while editor.workflow.job.is_some() && started.elapsed() < Duration::from_secs(90) {
        context
            .run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            })
            .drop_without_applying_deltas();
        std::thread::sleep(Duration::from_millis(5));
    }
    if editor.workflow.job.is_some() || editor.workflow.show_report {
        return Err(format!(
            "Editor asset command did not complete: {}",
            editor.workflow.report
        ));
    }
    Ok(())
}
