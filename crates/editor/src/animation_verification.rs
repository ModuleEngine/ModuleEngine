//! Exercises the accepted authoring transaction and relocated Player on the P0 fixture.
use super::Editor;
use crate::{distribution, game_host, game_package, post_effect_verification, project};
use module_engine_core::{GameInput, GraphDocument, MESH_ANIMATION_KEY, PoseParameterKind};
use module_engine_project::{hash_bytes, hash_file};
use serde_json::{Value, json};
use std::{fs, path::Path};

const MODEL: &str = "assets/models/wave.gltf";
const P0_PROJECT: &str = "e0b32770ca11b27e54ac1aa22701cc9d4441c7d33ea896969416c939cf345298";
const P0_FRAME: &str = "44c918cd07809c964c14455f2e9f64228b709e0bc724ebf61e682660f965097f";

pub(crate) fn run(source: &Path, output: &Path) -> Result<(), String> {
    if hash_file(source)? != P0_PROJECT {
        return Err("The animation check requires the pinned native P0 project JSON".into());
    }
    let legacy = project::read(source)?;
    let package = distribution::detect(source, &legacy, None)?;
    let backend = &package.package_root;
    let compiler = package.native_root()?;
    fs::create_dir(output).map_err(|e| e.to_string())?;
    let output = output.canonicalize().map_err(|e| e.to_string())?;
    let working = output.join("working");
    fs::create_dir_all(working.join("assets/models")).map_err(|e| e.to_string())?;
    fs::copy(source.parent().unwrap().join(MODEL), working.join(MODEL))
        .map_err(|e| e.to_string())?;
    let personal = output.join("personal");
    fs::create_dir(&personal).map_err(|e| e.to_string())?;
    let path = working.join("project.json");
    project::save(&path, &legacy)?;

    let composition = crate::host::composition_at(backend)?;
    let default = composition
        .animation
        .default_solver()
        .ok_or("No legacy animation provider")?;
    let capture = |document: &GraphDocument, name: &str| {
        capture(document, &working, backend, &compiler, &output, name)
    };
    let export = |document: &GraphDocument, name: &str, frame: &Value| -> Result<Value, String> {
        let player = game_package::export(
            document,
            &working,
            backend,
            &compiler,
            &output.join(format!("player-{name}")),
        )?;
        let evidence = post_effect_verification::verify_player(
            &player,
            &output.join(format!("player-{name}-evidence")),
        )?;
        if frame["png_sha256"] != evidence["png_sha256"] {
            return Err(format!("{name}: exported Player pixels differ from Game"));
        }
        Ok(evidence)
    };

    let legacy_frame = capture(&legacy, "legacy")?;
    if legacy_frame["png_sha256"] != P0_FRAME {
        return Err(format!(
            "P0 Wave at tick 3 differs from the reference: {legacy_frame}"
        ));
    }
    let legacy_player = export(&legacy, "legacy", &legacy_frame)?;
    let mut editor = open(&path, &personal)?;
    let mut binding = json!({"solver": default.selection(), "settings": {
        (default.id): {"clip":0,"speed":1.75}
    }});
    apply(&mut editor, binding.clone())?;
    let explicit = capture(&editor.document, "gltf-speed")?;
    if explicit["posed_geometry_sha256"] == legacy_frame["posed_geometry_sha256"] {
        return Err("Changing the glTF speed must change the pose at tick 3".into());
    }
    let mut disabled = binding.clone();
    disabled["solver"] = Value::Null;
    apply(&mut editor, disabled)?;
    let off = capture(&editor.document, "off")?;
    let mut content = module_engine_content::ContentLibrary::new(&working)?;
    let model = content.load_model(MODEL)?;
    let rest = geometry_digest(
        model
            .primitives
            .iter()
            .map(|part| (&part.mesh, part.transform)),
    )?;
    if off["posed_geometry_sha256"] != rest {
        return Err("Off must use the rest pose at tick 3".into());
    }
    let mut extension_evidence = Value::Null;
    let extension = composition
        .animation
        .solvers()
        .find(|solver| solver.id != default.id);
    if let Some(solver) = extension {
        let bone = solver
            .parameters
            .iter()
            .find(|parameter| matches!(parameter.kind, PoseParameterKind::Bone))
            .ok_or("The additional verification provider must expose a bone")?;
        let amount = solver
            .parameters
            .iter()
            .find(|parameter| matches!(parameter.kind, PoseParameterKind::Number { .. }))
            .ok_or("The additional verification provider must expose an amplitude")?;
        binding["solver"] = solver.selection();
        binding["settings"][solver.id][bone.id] = json!("Right arm");
        binding["settings"][solver.id][amount.id] = json!(18.);
        apply(&mut editor, binding.clone())?;
        let small = capture(&editor.document, "extension-small")?;

        binding["settings"][solver.id][amount.id] = json!(70.);
        apply(&mut editor, binding.clone())?;
        let large = capture(&editor.document, "extension-large")?;
        if small["png_sha256"] == large["png_sha256"]
            || small["posed_geometry_sha256"] == large["posed_geometry_sha256"]
            || large["posed_geometry_sha256"] == large["tick_zero_geometry_sha256"]
        {
            return Err(
                "An amplitude change must produce a different visible animated pose".into(),
            );
        }
        drop(editor);
        editor = open(&path, &personal)?;
        assert_binding(&editor.document, &binding)?;
        let extension_player = export(&editor.document, "extension", &large)?;
        let features =
            game_package::selected_features_at(&editor.document, backend, Some(&working))?;
        if !features.contains("animation-solvers") || features.contains("animation-gltf") {
            return Err("Extension export did not select the compiled solver feature".into());
        }
        let team = project::export_team_with_package_root(
            &output.join("team"),
            &editor.document,
            &working,
            &backend.join(distribution::EDITOR_EXECUTABLE),
            backend,
        )?;
        let team_editor = team.join(distribution::EDITOR_EXECUTABLE);
        let team_project = team.join("project.json");
        let team_result = std::process::Command::new(&team_editor)
            .arg("--check")
            .arg(&team_project)
            .current_dir(&team)
            .output()
            .map_err(|error| error.to_string())?;
        if !team_result.status.success()
            || team.join("crates/animation-composition").exists()
            || hash_file(
                &team
                    .join("players/animation-solvers-ui-vulkan")
                    .join(module_engine_player::package::PLAYER_EXECUTABLE),
            )? != extension_player["exe_sha256"]
        {
            return Err(format!(
                "Team composition did not retain the verified native Player: {}",
                String::from_utf8_lossy(&team_result.stderr)
            ));
        }
        let mut disabled = binding.clone();
        disabled["solver"] = Value::Null;
        apply(&mut editor, disabled.clone())?;
        drop(editor);
        editor = open(&path, &personal)?;
        assert_binding(&editor.document, &disabled)?;
        let extension_off = capture(&editor.document, "extension-off")?;
        if extension_off != off {
            return Err("Disabling Bone sway must restore the rest pose".into());
        }
        extension_evidence = json!({"solver":solver.selection(), "label":solver.label,
            "small":small,"large":large,"binding":binding,"player":extension_player,"native_features":features,
            "off":extension_off,"team_editor_sha256":hash_file(&team_editor)?,
            "team_project_sha256":hash_file(&team_project)?});
    }

    binding["solver"] = default.selection();
    apply(&mut editor, binding.clone())?;
    drop(editor);
    let editor = open(&path, &personal)?;
    assert_binding(&editor.document, &binding)?;
    let restored = capture(&editor.document, "gltf-restored")?;
    if restored != explicit {
        return Err("Returning to glTF changed the previously authored clip or speed".into());
    }
    let gltf_player = export(&editor.document, "gltf", &restored)?;
    let features = game_package::selected_features_at(&editor.document, backend, Some(&working))?;
    if features.contains("animation-solvers") || !features.contains("animation-gltf") {
        return Err("Inactive solver settings added the optional native feature".into());
    }
    fs::write(output.join("animation.json"), serde_json::to_vec_pretty(&json!({
        "legacy_project_sha256":hash_file(source)?, "legacy":legacy_frame,"legacy_player":legacy_player,
        "off":off,"gltf":restored,"gltf_player":gltf_player,"default_native_features":features,
        "extension":extension_evidence,"tick":post_effect_verification::TICK,
    })).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn open(path: &Path, personal: &Path) -> Result<Editor, String> {
    let document = project::read(path)?;
    let policy = distribution::detect(path, &document, None)?;
    let mut editor = Editor::new_with_diagnostic_personal_root(
        document,
        path.to_path_buf(),
        policy,
        Some(personal.to_path_buf()),
    );
    editor.playing = false;
    Ok(editor)
}

fn mesh(document: &mut GraphDocument) -> Result<&mut Value, String> {
    let game = document.game.as_mut().ok_or("P0 has no game")?;
    let scene = game
        .scenes
        .get_mut(&game.entry_scene)
        .ok_or("P0 has no scene")?;
    scene
        .objects
        .iter_mut()
        .find(|object| object.object.id == 1)
        .and_then(|object| object.components.get_mut("mesh"))
        .ok_or_else(|| "P0 has no mesh on character 1".into())
}

fn apply(editor: &mut Editor, binding: Value) -> Result<(), String> {
    let mut candidate = editor.document.clone();
    mesh(&mut candidate)?[MESH_ANIMATION_KEY] = binding;
    editor.commit_scene_document(candidate, "Animation verification")?;
    if editor.save() {
        Ok(())
    } else {
        Err(editor.status.clone())
    }
}

fn assert_binding(document: &GraphDocument, expected: &Value) -> Result<(), String> {
    if &mesh(&mut document.clone())?[MESH_ANIMATION_KEY] == expected {
        Ok(())
    } else {
        Err("Saved animation binding did not survive a full reopen".into())
    }
}

pub(crate) fn geometry_digest<'a>(
    parts: impl Iterator<Item = (&'a module_engine_core::Mesh, module_engine_core::BoneMatrix)>,
) -> Result<String, String> {
    let mut coordinates = Vec::new();
    for (mesh, transform) in parts {
        for coordinate in mesh
            .vertices
            .iter()
            .flatten()
            .chain(transform.iter().flatten())
        {
            coordinates.extend_from_slice(&coordinate.to_le_bytes());
        }
    }
    if coordinates.is_empty() {
        return Err("P0 has no character geometry".into());
    }
    Ok(hash_bytes(&coordinates))
}

fn capture(
    document: &GraphDocument,
    root: &Path,
    backend: &Path,
    compiler: &Path,
    output: &Path,
    name: &str,
) -> Result<Value, String> {
    use post_effect_verification::{HEIGHT, TICK, WIDTH};
    let mut host = game_host::new_at(
        document.clone(),
        root,
        backend,
        Some(compiler),
        game_host::world_kind(document)?,
    )?;
    host.set_detailed_stats(true);
    let geometry = |host: &mut module_engine_host::GameHost| -> Result<String, String> {
        let snapshot = host.author_snapshot()?;
        geometry_digest(
            snapshot
                .items
                .iter()
                .filter(|item| item.id == 1)
                .map(|item| (&item.mesh, item.model)),
        )
    };
    let rest = geometry(&mut host)?;
    for _ in 0..TICK {
        host.step(1. / 60., &GameInput::default())?;
    }
    let posed = geometry(&mut host)?;
    let frame = host.render(WIDTH, HEIGHT)?;
    let path = output.join(format!("{name}.png"));
    module_engine_player::write_png(&path, &frame)?;
    Ok(
        json!({"png_sha256":hash_file(&path)?,"tick_zero_geometry_sha256":rest,"posed_geometry_sha256":posed}),
    )
}
