//! Narrow acceptance exercise of the same transaction used by the pass inspector.
use super::{ABI, Editor, PACKAGES, PackageId, active_vulkan_node, binding, discover};
use crate::{
    distribution, game_host, game_package,
    post_effect_verification::{EFFECT, HEIGHT, TICK, WIDTH, verify_player},
    project,
};
use module_engine_core::{GameInput, Graph, GraphDocument};
use module_engine_project::{POST_EFFECT_PACKAGE_BINDING, hash_file};
use serde_json::json;
use std::{fs, path::Path};

pub(crate) fn run(source: &Path, output: &Path) -> Result<(), String> {
    let legacy = project::read(source)?;
    let distribution = distribution::detect(source, &legacy, None)?;
    let backend = &distribution.native_root()?;
    let fixtures = backend.join("examples/modular-post-effect/passes");
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let output = output.canonicalize().map_err(|error| error.to_string())?;
    let personal = output.join("personal");
    fs::create_dir(&personal).map_err(|error| error.to_string())?;

    let a = package("a", "1.0.0");
    let b1 = package("b", "1.0.0");
    let b2 = package("b", "2.0.0");
    let incompatible = package("incompatible", "1.0.0");

    let demo = output.join("demo");
    fs::create_dir(&demo).map_err(|error| error.to_string())?;
    let demo_path = demo.join("project.json");
    project::save(&demo_path, &legacy)?;
    let mut editor = open(&demo_path, &personal)?;
    let round_trip = capture(
        &editor.document,
        &demo,
        backend,
        &output.join("legacy-reopened.png"),
    )?;
    install(&fixtures, &demo, &a)?;
    editor.replace_post_effect_package(EFFECT, &a)?;
    save(&mut editor)?;
    let a_frame = capture(&editor.document, &demo, backend, &output.join("a.png"))?;
    if a_frame != round_trip {
        return Err("Package A differs from the legacy inline reference".into());
    }

    let author = output.join("verification-project");
    fs::create_dir(&author).map_err(|error| error.to_string())?;
    let delivery = Delivery {
        author: &author,
        backend,
        output: &output,
    };
    let author_path = author.join("project.json");
    project::save(&author_path, &editor.document)?;
    install(&fixtures, &author, &a)?;
    drop(editor);
    let mut editor = open(&author_path, &personal)?;
    let original = editor.document.clone();
    install(&fixtures, &author, &b1)?;
    if discover(&author)? != [a.clone(), b1.clone()] || editor.document != original {
        return Err("Installing B v1 must discover it without changing the project".into());
    }
    editor.replace_post_effect_package(EFFECT, &b1)?;
    check_graph(&original, &editor.document, &b1)?;
    let b1_frame = capture(&editor.document, &author, backend, &output.join("b-v1.png"))?;
    if b1_frame == a_frame {
        return Err("The selected B v1 did not change the Game frame".into());
    }
    save(&mut editor)?;
    drop(editor);
    let mut editor = open(&author_path, &personal)?;
    check_graph(&original, &editor.document, &b1)?;
    let player_proof = delivery.verify(
        &editor.document,
        &b1,
        "player-b-v1",
        "player-evidence",
        "b-v1.png",
    )?;

    editor.replace_post_effect_package(EFFECT, &a)?;
    save(&mut editor)?;
    drop(editor);
    let mut editor = open(&author_path, &personal)?;
    check_graph(&original, &editor.document, &a)?;
    let a_restored = capture(
        &editor.document,
        &author,
        backend,
        &output.join("a-restored.png"),
    )?;
    if a_restored != a_frame {
        return Err("Disabling B must restore the original A frame".into());
    }
    let player_a_restored = delivery.verify(
        &editor.document,
        &a,
        "player-a-restored",
        "player-a-restored-evidence",
        "a-restored.png",
    )?;
    editor.replace_post_effect_package(EFFECT, &b1)?;
    save(&mut editor)?;

    install(&fixtures, &author, &b2)?;
    drop(editor);
    let mut editor = open(&author_path, &personal)?;
    if discover(&author)? != [a, b1.clone(), b2.clone()] {
        return Err("Expected A, B v1 and B v2 in the same catalog".into());
    }
    check_graph(&original, &editor.document, &b1)?;
    if capture(
        &editor.document,
        &author,
        backend,
        &output.join("b-v1-reopened.png"),
    )? != b1_frame
    {
        return Err("Adding B v2 changed the saved B v1 frame".into());
    }
    editor.replace_post_effect_package(EFFECT, &b2)?;
    check_graph(&original, &editor.document, &b2)?;
    save(&mut editor)?;
    drop(editor);
    let mut editor = open(&author_path, &personal)?;
    check_graph(&original, &editor.document, &b2)?;
    let b2_frame = capture(&editor.document, &author, backend, &output.join("b-v2.png"))?;
    if b2_frame == b1_frame || b2_frame == a_frame {
        return Err("B v2 must produce a distinct frame".into());
    }
    let player_b2 = delivery.verify(
        &editor.document,
        &b2,
        "player-b-v2",
        "player-b-v2-evidence",
        "b-v2.png",
    )?;
    editor.replace_post_effect_package(EFFECT, &b1)?;
    check_graph(&original, &editor.document, &b1)?;
    if capture(
        &editor.document,
        &author,
        backend,
        &output.join("b-v1-rollback.png"),
    )? != b1_frame
    {
        return Err("Returning to B v1 did not restore its pixels".into());
    }
    save(&mut editor)?;

    install(&fixtures, &author, &incompatible)?;
    let document_before = editor.document.clone();
    let bytes_before = fs::read(&author_path).map_err(|error| error.to_string())?;
    let rejection = editor
        .replace_post_effect_package(EFFECT, &incompatible)
        .expect_err("incompatible color input must be refused");
    if !rejection.contains("Input 'color' expects hdr_linear / rgba32float")
        || document_before != editor.document
        || bytes_before != fs::read(&author_path).map_err(|error| error.to_string())?
    {
        return Err(format!(
            "Incompatible package failed to preserve the accepted project: {rejection}"
        ));
    }

    let wrong_abi = package("wrong-abi", "1.0.0");
    let good_shader = fs::read_to_string(fixtures.join("b/1.0.0/effect.hlsl"))
        .map_err(|error| error.to_string())?;
    install_fixture(&author, &wrong_abi, "render.post_effect@2", &good_shader)?;
    let abi_rejection = editor
        .replace_post_effect_package(EFFECT, &wrong_abi)
        .expect_err("incompatible color ABI must be refused");
    if !abi_rejection.ends_with(
        "Input 'color' expects render.post_effect@2, provider offers render.post_effect@1",
    ) || document_before != editor.document
        || bytes_before != fs::read(&author_path).map_err(|error| error.to_string())?
    {
        return Err(format!(
            "Incompatible ABI changed the accepted project: {abi_rejection}"
        ));
    }

    let bad_shader = package("broken", "1.0.0");
    install_fixture(
        &author,
        &bad_shader,
        ABI,
        "this is deliberately invalid HLSL",
    )?;
    let shader_rejection = editor
        .replace_post_effect_package(EFFECT, &bad_shader)
        .expect_err("invalid HLSL must be refused");
    if document_before != editor.document
        || bytes_before != fs::read(&author_path).map_err(|error| error.to_string())?
    {
        return Err("Shader refusal changed the accepted project".into());
    }
    drop(editor);
    let reopened = project::read(&author_path)?;
    check_graph(&original, &reopened, &b1)?;
    let after = capture(
        &reopened,
        &author,
        backend,
        &output.join("b-v1-after-refusal.png"),
    )?;
    if after != b1_frame {
        return Err("Refusal or reopen changed the accepted B v1 frame".into());
    }
    let catalog = discover(&author)?;
    if !catalog.contains(&b1) || !catalog.contains(&b2) {
        return Err("Both versions must still be installed for the restored export".into());
    }
    let player_restored = delivery.verify(
        &reopened,
        &b1,
        "player-b-v1-restored",
        "player-b-v1-restored-evidence",
        "b-v1-after-refusal.png",
    )?;
    fs::write(output.join("project-before-refusal.json"), bytes_before)
        .map_err(|error| error.to_string())?;
    fs::copy(&author_path, output.join("project-after-refusal.json"))
        .map_err(|error| error.to_string())?;

    fs::write(
        output.join("milestone.json"),
        serde_json::to_vec_pretty(&json!({
            "legacy_reopened_sha256":round_trip,"a_sha256":a_frame,"b_v1_sha256":b1_frame,
            "b_v2_sha256":b2_frame,"player":player_proof,"invalid_input":rejection,
            "a_restored_sha256":a_restored,"player_a_restored":player_a_restored,
            "player_b_v2":player_b2,"player_b_v1_restored":player_restored,
            "invalid_abi":abi_rejection,"invalid_shader":shader_rejection,"saved_project_sha256":hash_file(&author_path)?,
            "demo_project_sha256":hash_file(&demo_path)?
        }))
        .map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

struct Delivery<'a> {
    author: &'a Path,
    backend: &'a Path,
    output: &'a Path,
}

impl Delivery<'_> {
    fn verify(
        &self,
        document: &GraphDocument,
        selected: &PackageId,
        package_dir: &str,
        evidence_dir: &str,
        game_frame: &str,
    ) -> Result<serde_json::Value, String> {
        let package = game_package::export(
            document,
            self.author,
            self.backend,
            &self.output.join(package_dir),
        )?;
        let sealed = game_package::validate_package(&package)?;
        let sealed_graph = graph(&sealed)?;
        if graph(document)? != sealed_graph {
            return Err(format!(
                "{selected}: export changed the active Vulkan graph"
            ));
        }
        let effect = sealed_graph
            .nodes
            .iter()
            .find(|node| node.id == EFFECT)
            .ok_or("The packaged effect was removed")?;
        if binding(effect).as_ref() != Some(selected) {
            return Err(format!(
                "{selected}: export changed the selected package version"
            ));
        }
        let source_id = effect.params["source_id"]
            .as_str()
            .ok_or("The packaged effect has no HLSL source ID")?;
        let shader_path = self
            .author
            .join(PACKAGES)
            .join(&selected.id)
            .join(&selected.version)
            .join("effect.hlsl");
        let expected_source =
            fs::read_to_string(&shader_path).map_err(|error| error.to_string())?;
        if document.shader_sources.get(source_id) != Some(&expected_source)
            || !sealed.shader_sources.is_empty()
        {
            return Err(format!(
                "{selected}: keep HLSL only in the authored project"
            ));
        }
        let catalog: serde_json::Value = serde_json::from_slice(
            &fs::read(package.join("spirv.json")).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let program = catalog["bindings"]
            .as_array()
            .and_then(|items| {
                items.iter().find(|binding| {
                    binding["id"]["source_id"] == source_id
                        && binding["id"]["variant"] == "compatibility"
                })
            })
            .and_then(|binding| binding["artifact"].as_str())
            .ok_or_else(|| format!("{selected}: missing compiled post-effect variant"))?;

        let evidence = self.output.join(evidence_dir);
        let mut proof = verify_player(&package, &evidence)?;
        let prebuilt = self
            .backend
            .join("players/ui-vulkan")
            .join(module_engine_player::package::PLAYER_EXECUTABLE);
        if proof["exe_sha256"] != hash_file(&prebuilt)?
            || fs::read(evidence.join("player-frame.png")).map_err(|error| error.to_string())?
                != fs::read(self.output.join(game_frame)).map_err(|error| error.to_string())?
        {
            return Err(format!(
                "{selected}: standalone Player must use the inventoried binary and match the Game frame"
            ));
        }
        if package_dir == "player-b-v1" {
            proof["shader_refusals"] = rejected_artifacts(&package, &evidence, program)?;
        }
        proof["spirv_manifest_sha256"] = json!(hash_file(&package.join("spirv.json"))?);
        proof["package"] = json!({"id": selected.id, "version": selected.version});
        proof["shader_sha256"] = json!(hash_file(&shader_path)?);
        proof["sealed_project_sha256"] = json!(hash_file(&package.join("project.json"))?);
        Ok(proof)
    }
}

// Exercise the actual standalone binary against a disposable copy. The second
// failure deliberately has an updated outer inventory, testing the catalog's
// independent artifact binding rather than repeating the first check.
fn rejected_artifacts(
    package: &Path,
    output: &Path,
    shader: &str,
) -> Result<serde_json::Value, String> {
    use module_engine_player::package::{PLAYER_EXECUTABLE, PlayerManifest};
    let scratch = module_engine_jobs::TestArtifactGuard::new(output, "damaged-shader")?;
    let root = scratch.path();
    let descriptor = "player.json";
    let mut inventory: PlayerManifest = serde_json::from_slice(
        &fs::read(package.join(descriptor)).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let selected = format!(".spirv/{shader}.spv");
    if !inventory.files.contains_key(&selected) {
        return Err("Selected SPIR-V has no inventory record".into());
    }
    for name in inventory
        .files
        .keys()
        .map(String::as_str)
        .chain([descriptor])
    {
        if name == selected {
            continue;
        }
        let source = module_engine_project::resolve_relative(package, name)?;
        let target = root.join(module_engine_project::normalize_relative(name)?);
        fs::create_dir_all(target.parent().ok_or("Missing copy directory")?)
            .map_err(|error| error.to_string())?;
        fs::copy(source, target).map_err(|error| error.to_string())?;
    }
    let check = |expected: &str| -> Result<String, String> {
        let result = std::process::Command::new(root.join(PLAYER_EXECUTABLE))
            .args(["--verify-package"])
            .arg(root)
            .current_dir(root)
            .env_remove("PATH")
            .env_remove("MODULE_ENGINE_RESOURCE_ROOT")
            .env("MODULE_ENGINE_DXC", root.join("unavailable-dxc"))
            .output()
            .map_err(|error| error.to_string())?;
        let diagnostic = String::from_utf8_lossy(&result.stderr).trim().to_owned();
        if result.status.success()
            || !diagnostic.contains(expected)
            || !diagnostic.contains("re-export")
            || root.join(".work").exists()
        {
            return Err(format!(
                "Expected an isolated rejection of {expected}, received {diagnostic}"
            ));
        }
        Ok(diagnostic)
    };
    let missing = check(&selected)?;
    let path = root.join(&selected);
    let mut bytes = fs::read(package.join(&selected)).map_err(|error| error.to_string())?;
    *bytes.last_mut().ok_or("Empty SPIR-V")? ^= 1;
    fs::write(&path, bytes).map_err(|error| error.to_string())?;
    inventory.files.insert(selected.clone(), hash_file(&path)?);
    fs::write(
        root.join(descriptor),
        serde_json::to_vec_pretty(&inventory).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let changed = check(&selected)?;
    let source = package.join(&selected);
    fs::copy(&source, &path).map_err(|error| error.to_string())?;
    inventory
        .files
        .insert(selected.clone(), hash_file(&source)?);
    inventory.files.remove("spirv.json");
    fs::write(
        root.join(descriptor),
        serde_json::to_vec_pretty(&inventory).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let missing_catalog_entry = check("spirv.json")?;
    Ok(
        json!({"missing_artifact":missing,"changed_artifact":changed,"unlisted_manifest":missing_catalog_entry}),
    )
}

fn install_fixture(author: &Path, key: &PackageId, abi: &str, source: &str) -> Result<(), String> {
    let folder = author.join(PACKAGES).join(&key.id).join(&key.version);
    fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    fs::write(folder.join("effect.hlsl"), source).map_err(|error| error.to_string())?;
    fs::write(
        folder.join("pass.json"),
        json!({
            "id": key.id, "version": key.version, "owner": "Verification fixture", "abi": abi,
            "manifest": module_engine_vulkan::custom_compute_manifest()
        })
        .to_string(),
    )
    .map_err(|error| error.to_string())
}

fn package(id: &str, version: &str) -> PackageId {
    PackageId {
        id: id.into(),
        version: version.into(),
    }
}

fn install(fixtures: &Path, project: &Path, package: &PackageId) -> Result<(), String> {
    let relative = Path::new(&package.id).join(&package.version);
    let source = fixtures.join(&relative);
    let dest = project.join(PACKAGES).join(relative);
    fs::create_dir_all(&dest).map_err(|error| error.to_string())?;
    for name in ["pass.json", "effect.hlsl"] {
        fs::copy(source.join(name), dest.join(name)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn open(path: &Path, personal: &Path) -> Result<Editor, String> {
    let document = project::read(path)?;
    let policy = distribution::detect(path, &document, None)?;
    let render = active_vulkan_node(&document).ok_or("No active Vulkan graph")?;
    let index = document
        .root
        .nodes
        .iter()
        .position(|node| node.id == render.id)
        .ok_or("No active Vulkan graph position")?;
    let mut editor = Editor::new_with_diagnostic_personal_root(
        document,
        path.to_path_buf(),
        policy,
        Some(personal.to_path_buf()),
    );
    editor.playing = false;
    editor.graph_path = vec![index];
    editor.authoring_intent = true;
    Ok(editor)
}

fn save(editor: &mut Editor) -> Result<(), String> {
    if editor.save() {
        Ok(())
    } else {
        Err(editor.status.clone())
    }
}

fn graph(document: &GraphDocument) -> Result<&Graph, String> {
    active_vulkan_node(document)
        .and_then(|node| node.subgraph.as_deref())
        .ok_or_else(|| "No active Vulkan graph".into())
}

fn check_graph(
    before: &GraphDocument,
    after: &GraphDocument,
    selected: &PackageId,
) -> Result<(), String> {
    let before = graph(before)?;
    let mut after = graph(after)?.clone();
    let prev = before
        .nodes
        .iter()
        .find(|node| node.id == EFFECT)
        .ok_or("No original effect")?;
    let current = after
        .nodes
        .iter_mut()
        .find(|node| node.id == EFFECT)
        .ok_or("The effect was removed")?;
    if binding(current).as_ref() != Some(selected) {
        return Err(format!("Expected {selected}"));
    }
    for key in ["source_id", "manifest", POST_EFFECT_PACKAGE_BINDING] {
        current.params[key] = prev.params[key].clone();
    }
    if before != &after {
        return Err(
            "Replacing the effect changed the node, wires, gain or neighboring passes".into(),
        );
    }
    Ok(())
}

fn capture(
    document: &GraphDocument,
    root: &Path,
    backend: &Path,
    path: &Path,
) -> Result<String, String> {
    let mut host = game_host::new_at(
        document.clone(),
        root,
        backend,
        game_host::world_kind(document)?,
    )?;
    for _ in 0..TICK {
        host.step(1. / 60., &GameInput::default())?;
    }
    let frame = host.render(WIDTH, HEIGHT)?;
    module_engine_player::write_png(path, &frame)?;
    hash_file(path)
}
