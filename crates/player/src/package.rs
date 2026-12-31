//! Strict package loading. No editor policy, migration, compiler root, or source
//! checkout discovery participates in a standalone Player launch.
use module_engine_core::{GraphDocument, SCHEMA_VERSION, SDK_DATA_API_FINGERPRINT, SdkIdentity};
use module_engine_host::{GameHost, HostOptions, RenderMode};
use module_engine_project::{
    AssetManifest, EngineProfile, hash_bytes, hash_file, normalize_relative, resolve_relative,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// Native packages contain binaries for the machine that built them. A Linux
/// export must never look for a Windows executable merely because its source
/// project was authored there.
pub const PLAYER_EXECUTABLE: &str = if cfg!(windows) {
    "Player.exe"
} else {
    "Player"
};
pub const CARGO_PLAYER_EXECUTABLE: &str = if cfg!(windows) {
    "module-engine-player.exe"
} else {
    "module-engine-player"
};

pub fn native_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayerManifest {
    pub schema_version: u32,
    pub engine_version: String,
    pub project: String,
    pub files: BTreeMap<String, String>,
    pub native_features: Vec<String>,
    pub sdk_data_api_fingerprint: String,
    /// Older schema-2 Windows packages omitted this field. New packages make
    /// their native platform explicit without changing authored project data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_platform: Option<String>,
}

/// One validation call owns this snapshot. Never reuse it across launches.
struct CheckedFiles {
    manifest: PlayerManifest,
    descriptor_hash: String,
    project_bytes: Vec<u8>,
}

#[derive(PartialEq)]
pub(crate) struct PackageReceipt {
    project: String,
    files: BTreeMap<String, String>,
    descriptor_hash: String,
}

impl CheckedFiles {
    fn into_receipt(self) -> PackageReceipt {
        PackageReceipt {
            project: self.manifest.project,
            files: self.manifest.files,
            descriptor_hash: self.descriptor_hash,
        }
    }
}

/// Paths reserved for authored Rust and its build products are never game
/// resources. Validate the same normalized name on export and on open.
pub fn reserved_rust_path(relative: &str) -> bool {
    let name = relative.to_ascii_lowercase();
    let leaf = name.rsplit('/').next().unwrap_or_default();
    name == "scripts"
        || name.starts_with("scripts/")
        || name.split('/').any(|part| part == ".sdk")
        || leaf.ends_with(".rs")
        || matches!(leaf, "cargo.toml" | "cargo.lock" | "worker.exe")
}

pub fn shader_source_path(relative: &str) -> bool {
    let name = relative.to_ascii_lowercase();
    name.ends_with(".hlsl") || name.ends_with(".hlsli")
}

/// Opaque project fields can also hold a literal shader, outside the source
/// maps. Recognize HLSL entry-point syntax without treating a mention of a
/// shader, a filename or a system semantic on its own as a source program.
fn embedded_shader(text: &str) -> bool {
    if !text.contains('{') || !text.contains('}') || !text.contains('(') || !text.contains(')') {
        return false;
    }
    text.split(':').skip(1).any(|tail| {
        tail.trim_start()
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sv_"))
    }) || text.split('[').skip(1).any(|tail| {
        tail.trim_start()
            .get(.."numthreads".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("numthreads"))
    })
}

/// Check the decoded wire tree, including extension payloads that a typed
/// reader could ignore. Reject additional source maps instead of deleting
/// somebody else's JSON when producing the game.
pub fn validate_shader_free_project(value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::Object(object) => {
            for (key, child) in object {
                if key == "shader_sources" && !child.as_object().is_some_and(|map| map.is_empty()) {
                    return Err("Player project contains HLSL in shader_sources; re-export the project with compiled shaders".into());
                }
                validate_shader_free_project(child)?;
            }
        }
        serde_json::Value::Array(array) => {
            for child in array {
                validate_shader_free_project(child)?;
            }
        }
        serde_json::Value::String(text) if embedded_shader(text) => {
            return Err("Player project contains embedded shader source in a text field; re-export without HLSL".into());
        }
        _ => {}
    }
    Ok(())
}

fn read_checked_files(root: &Path) -> Result<CheckedFiles, String> {
    let descriptor =
        fs::read(resolve_relative(root, "player.json")?).map_err(|error| error.to_string())?;
    let manifest: PlayerManifest =
        serde_json::from_slice(&descriptor).map_err(|error| format!("Player manifest: {error}"))?;
    if manifest.schema_version != 2 || manifest.engine_version != env!("CARGO_PKG_VERSION") {
        return Err("Player package requires the exact manifest/engine version".into());
    }
    if manifest.sdk_data_api_fingerprint != SDK_DATA_API_FINGERPRINT {
        return Err("Player package SDK data/API fingerprint differs from this build".into());
    }
    if let Some(platform) = &manifest.native_platform
        && platform != &native_platform()
    {
        return Err(format!(
            "Player native platform differs: package {platform}, running {}. Export the package on its target platform.",
            native_platform()
        ));
    }
    let features: BTreeSet<_> = manifest.native_features.iter().cloned().collect();
    if features.len() != manifest.native_features.len()
        || features
            .iter()
            .any(|id| !crate::native_features::KNOWN_NATIVE_FEATURES.contains(&id.as_str()))
    {
        return Err("Player manifest needs unique known native feature IDs".into());
    }
    let project = normalize_relative(&manifest.project)?;
    if project != manifest.project || !manifest.files.contains_key(&project) {
        return Err("Player project must be a normalized file covered by package hashes".into());
    }
    let mut project_bytes = None;
    let mut folded = BTreeSet::new();
    for (relative, hash) in &manifest.files {
        if normalize_relative(relative)? != *relative || !folded.insert(relative.to_lowercase()) {
            return Err(format!(
                "Player paths must be normalized and distinct on Windows: {relative}"
            ));
        }
        if shader_source_path(relative) {
            return Err(format!(
                "Player cannot contain HLSL source files: {relative}; re-export the game"
            ));
        }
        if reserved_rust_path(relative) {
            return Err(format!(
                "Retired Custom Rust workers and Rust sources are not supported in Player: {relative}"
            ));
        }
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!(
                "Player file needs a lowercase SHA-256 hash: {relative}"
            ));
        }
        let shader_artifact = relative == "spirv.json" || relative.starts_with(".spirv/");
        let path = resolve_relative(root, relative).map_err(|error| {
            if shader_artifact {
                format!("Missing Player shader {relative}: {error}; re-export the game")
            } else {
                error
            }
        })?;
        let actual = if relative == &project {
            let bytes = fs::read(path).map_err(|error| error.to_string())?;
            let digest = hash_bytes(&bytes);
            project_bytes = Some(bytes);
            digest
        } else {
            hash_file(&path).map_err(|error| {
                if shader_artifact {
                    format!("Cannot read Player shader {relative}: {error}; re-export the game")
                } else {
                    error
                }
            })?
        };
        if actual != *hash && shader_artifact {
            return Err(format!(
                "Player file changed or corrupt: {relative}; re-export the game"
            ));
        }
        if actual != *hash {
            return Err(format!("Player file changed or corrupt: {relative}"));
        }
    }
    Ok(CheckedFiles {
        manifest,
        descriptor_hash: hash_bytes(&descriptor),
        project_bytes: project_bytes.ok_or("Missing Player project")?,
    })
}

fn validate_sealed_tree(
    root: &Path,
    directory: &Path,
    manifest: &PlayerManifest,
) -> Result<(), String> {
    if !directory.exists() {
        return Ok(());
    }
    if fs::symlink_metadata(directory)
        .map_err(|error| error.to_string())?
        .file_type()
        .is_symlink()
    {
        return Err("Player artifact directories must remain inside the package".into());
    }
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_symlink() {
            return Err("Player artifacts must not be symbolic links".into());
        }
        if kind.is_dir() {
            validate_sealed_tree(root, &entry.path(), manifest)?;
        } else if kind.is_file() {
            let relative = entry
                .path()
                .strip_prefix(root)
                .map_err(|error| error.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            if !manifest.files.contains_key(&relative) {
                return Err(format!(
                    "Player artifact is not covered by package hashes: {relative}"
                ));
            }
        }
    }
    Ok(())
}

/// Check a selected Player package from an Editor compiled with a superset of
/// native packages. Its declared installation still validates every active pin.
pub fn validate_package_metadata(root: &Path) -> Result<GraphDocument, String> {
    let checked = read_checked_files(root)?;
    let features = checked.manifest.native_features.iter().cloned().collect();
    let composition = crate::composition_for_features(root, &features)?;
    validate_package_contents_with(root, &checked, &composition, RenderCheck::Declared)
}

enum RenderCheck {
    /// An inventory check must verify the delivery of any declared viewport.
    Declared,
    /// A simulation may omit all graphics files. Partial deliveries still fail.
    Headless,
}

fn declares_viewport(
    document: &GraphDocument,
    composition: &module_engine_core::CompositionContext,
) -> bool {
    document.root.nodes.iter().any(|node| {
        composition
            .modules
            .has_role(&node.module, module_engine_core::ModuleRole::ViewportOutput)
    })
}

fn validate_package_contents_with(
    root: &Path,
    checked: &CheckedFiles,
    composition: &module_engine_core::CompositionContext,
    render: RenderCheck,
) -> Result<GraphDocument, String> {
    let manifest = &checked.manifest;
    if root.join("scripts").exists() {
        return Err(
            "Retired Custom Rust workers are not supported by native Player packages".into(),
        );
    }
    for directory in [".spirv", "assets", module_engine_core::PACKAGE_TEXTURE_DIR] {
        validate_sealed_tree(root, &root.join(directory), manifest)?;
    }
    // Parse exactly the bytes covered by the project entry, even if the
    // pathname has been replaced since the file was opened.
    validate_shader_free_project(
        &serde_json::from_slice(&checked.project_bytes)
            .map_err(|error| format!("Player project: {error}"))?,
    )?;
    let document: GraphDocument = serde_json::from_slice(&checked.project_bytes)
        .map_err(|error| format!("Player project: {error}"))?;
    if document.schema_version != SCHEMA_VERSION {
        return Err("Player project migration must be completed before packaging".into());
    }
    EngineProfile::from_document(&document)?.validate_with_sdk(
        &document,
        composition,
        Some(&SdkIdentity::current()),
    )?;
    let errors = composition
        .validate_document(&document)
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == module_engine_core::Severity::Error)
        .map(|diagnostic| diagnostic.message)
        .collect::<Vec<_>>();
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let assets = AssetManifest::from_value(&document.asset_manifest)?;
    // Every normalized file was streamed against this inventory above.
    // Check the asset IDs, declarations and dependencies against that same read.
    assets.check_inventory(&manifest.files)?;
    // An incomplete inventory cannot opt the application out of its graph's
    // delivery contract by omitting both the catalog and the shader directory.
    let check_graph = match render {
        RenderCheck::Declared => declares_viewport(&document, composition),
        RenderCheck::Headless => false,
    };
    if check_graph || root.join("spirv.json").exists() || root.join(".spirv").exists() {
        let route = composition.modules.render_route(&document)?;
        let adapter = composition
            .modules
            .renderer_adapter(&route.renderer.module)
            .ok_or("Missing renderer delivery adapter")?;
        if let Some(cache) = adapter.delivery().shader_cache
            && !root.join(cache).is_dir()
        {
            return Err(format!(
                "Player requires its sealed {cache} artifacts. Source compilation is unavailable. Please re-export the game."
            ));
        }
        adapter
            .validate_delivery(route.renderer, root, &manifest.files)
            .map_err(|error| error.to_string())?;
    }
    Ok(document)
}

/// A launched binary must match the exact compiled feature fingerprint, even
/// when a larger build could otherwise execute the document.
pub fn validate_package(root: &Path) -> Result<GraphDocument, String> {
    validate_package_with_inventory(root, |_, _| Ok(()))
}

/// Apply the application's read-only policy to the document and the same
/// normalized file hashes used to validate it. No host or services are created.
pub fn validate_package_with_inventory(
    root: &Path,
    accept: impl FnOnce(&GraphDocument, &BTreeMap<String, String>) -> Result<(), String>,
) -> Result<GraphDocument, String> {
    let composition = crate::composition_at(root)?;
    let (document, receipt) = validate_binary(root, &composition, RenderCheck::Declared)?;
    accept(&document, &receipt.files)?;
    Ok(document)
}

/// Validate against the exact source-installed catalog supplied by a native
/// application. External modules use the ordinary SDK, profile and schema pins;
/// their IDs are not Cargo features and need no stock native-feature exception.
pub fn validate_package_with_composition(
    root: &Path,
    composition: &module_engine_core::CompositionContext,
) -> Result<GraphDocument, String> {
    validate_binary(root, composition, RenderCheck::Declared).map(|(document, _)| document)
}

fn validate_binary(
    root: &Path,
    composition: &module_engine_core::CompositionContext,
    render: RenderCheck,
) -> Result<(GraphDocument, PackageReceipt), String> {
    let checked = read_checked_files(root)?;
    let features: BTreeSet<_> = checked.manifest.native_features.iter().cloned().collect();
    if features != crate::compiled_features() {
        return Err(format!(
            "Player native features differ: package {features:?}, compiled {:?}",
            crate::compiled_features()
        ));
    }
    let document = validate_package_contents_with(root, &checked, composition, render)?;
    Ok((document, checked.into_receipt()))
}

pub fn build_package_host(
    root: &Path,
    headless: bool,
    services_enabled: bool,
) -> Result<GameHost, String> {
    build_package_host_with_state_root(root, headless, services_enabled, None)
}

/// Explicit application/test profile selection, independent of sealed assets.
/// No directory is created unless the game actually requests persistence.
pub fn build_package_host_with_state_root(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    state_root: Option<&Path>,
) -> Result<GameHost, String> {
    build_checked_package_host(root, headless, services_enabled, state_root, |_| Ok(()))
}

/// Keep the original inventory for diagnostics without validating the same
/// package twice. Ordinary launches immediately discard the receipt.
pub(crate) fn start_package(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    state_root: Option<&Path>,
    accept: impl FnOnce(&GraphDocument, &BTreeMap<String, String>) -> Result<(), String>,
) -> Result<(GameHost, PackageReceipt), String> {
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let composition = crate::composition_at(&root)?;
    build_with_services(
        &root,
        headless,
        services_enabled,
        composition,
        accept,
        || default_services(state_root),
    )
}

fn default_services(
    state_root: Option<&Path>,
) -> Result<module_engine_host_services::HostServiceRegistry, String> {
    match state_root {
        Some(state_root) => crate::service_registry_at(state_root.into()),
        None => crate::service_registry(),
    }
}

/// Let a standalone game restrict the packages it runs. The callback sees the
/// validated document that will move into GameHost. It can only reject it.
/// No runtime, service or renderer is started before this additional check.
pub fn build_checked_package_host(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    state_root: Option<&Path>,
    accept: impl FnOnce(&GraphDocument) -> Result<(), String>,
) -> Result<GameHost, String> {
    build_package_host_with_inventory(root, headless, services_enabled, state_root, |doc, _| {
        accept(doc)
    })
}

/// Apply the same inventory policy as in [`validate_package_with_inventory`]
/// before selecting the renderer, opening a save slot or starting the game.
pub fn build_package_host_with_inventory(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    state_root: Option<&Path>,
    accept: impl FnOnce(&GraphDocument, &BTreeMap<String, String>) -> Result<(), String>,
) -> Result<GameHost, String> {
    start_package(root, headless, services_enabled, state_root, accept).map(|(host, _)| host)
}

/// Use one catalog for validation and execution. No second stock composition
/// replaces an application's trusted static registrations after validation.
pub fn build_package_host_with_composition(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    state_root: Option<&Path>,
    composition: module_engine_core::CompositionContext,
    accept: impl FnOnce(&GraphDocument) -> Result<(), String>,
) -> Result<GameHost, String> {
    build_with_services(
        root,
        headless,
        services_enabled,
        composition,
        |doc, _| accept(doc),
        || default_services(state_root),
    )
    .map(|(host, _)| host)
}

/// Run the packaged world with its declared gameplay save service. The caller
/// supplies a separate existing profile. No renderer, sound or preferences.
/// An absent persistence feature or missing gameplay request is an error.
pub fn build_headless_save_host(
    root: &Path,
    state_root: &Path,
    composition: module_engine_core::CompositionContext,
    accept: impl FnOnce(&GraphDocument) -> Result<(), String>,
) -> Result<GameHost, String> {
    build_with_services(
        root,
        true,
        true,
        composition,
        |doc, _| accept(doc),
        || {
            #[cfg(feature = "persistence")]
            {
                module_engine_host_services::HostServiceRegistry::headless_saves_at(
                    state_root.into(),
                )
            }
            #[cfg(not(feature = "persistence"))]
            {
                let _ = state_root;
                Err("Headless saves require the Player persistence feature".into())
            }
        },
    )
    .map(|(host, _)| host)
}

fn build_with_services(
    root: &Path,
    headless: bool,
    services_enabled: bool,
    composition: module_engine_core::CompositionContext,
    accept: impl FnOnce(&GraphDocument, &BTreeMap<String, String>) -> Result<(), String>,
    services: impl FnOnce() -> Result<module_engine_host_services::HostServiceRegistry, String>,
) -> Result<(GameHost, PackageReceipt), String> {
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let check = if headless {
        RenderCheck::Headless
    } else {
        RenderCheck::Declared
    };
    let (document, receipt) = validate_binary(&root, &composition, check)?;
    accept(&document, &receipt.files)?;
    let render = if headless {
        let world = if let Ok(route) = composition.modules.render_route(&document) {
            route.world.id.clone()
        } else {
            let worlds = document
                .root
                .nodes
                .iter()
                .filter(|node| composition.modules.is_world_provider(&node.module))
                .collect::<Vec<_>>();
            if worlds.len() != 1 {
                return Err("Headless package needs one explicitly declared world".into());
            }
            worlds[0].id.clone()
        };
        RenderMode::Headless { world_node: world }
    } else {
        // A world-only package can pass inventory validation. Give the game
        // its policy decision before requiring a target for a graphical run.
        if !declares_viewport(&document, &composition) {
            return Err("Runtime requires exactly one viewport.output".into());
        }
        RenderMode::Graph
    };
    let host = GameHost::build(
        document,
        composition,
        HostOptions {
            asset_root: root.clone(),
            backend_root: Some(root),
            render,
            services: services()?,
            services_enabled,
        },
        None,
    )?;
    Ok((host, receipt))
}

#[cfg(feature = "ui")]
pub(crate) fn check_receipt(
    root: &Path,
    receipt: &PackageReceipt,
) -> Result<BTreeMap<String, String>, String> {
    let mut after = read_checked_files(root)?.into_receipt();
    if after != *receipt {
        return Err("Settings diagnostics changed the sealed package".into());
    }
    // The settings report uses a flat file-to-hash map, including its descriptor.
    after
        .files
        .insert("player.json".into(), after.descriptor_hash);
    Ok(after.files)
}

/// A real relocated binary can emit construction, simulation and pixel evidence
/// without opening a window. This never rewrites or migrates its authored JSON.
pub fn verify_package(root: &Path, output: Option<&Path>, headless: bool) -> Result<Value, String> {
    let (mut host, receipt) = start_package(root, headless, false, None, |_, _| Ok(()))?;
    for _ in 0..3 {
        host.step(1. / 60., &module_engine_core::GameInput::default())?;
    }
    host.set_detailed_stats(true);
    let rendered = if headless {
        None
    } else {
        Some(host.render(960, 540)?)
    };
    if let Some(output) = output {
        fs::create_dir_all(output).map_err(|error| error.to_string())?;
        let output_root = output.canonicalize().map_err(|error| error.to_string())?;
        for filename in ["player-frame.png", "player-verification.json"] {
            let target = output_root.join(filename);
            let target = if target.exists() {
                target.canonicalize().map_err(|error| error.to_string())?
            } else {
                target
            };
            for relative in receipt
                .files
                .keys()
                .map(String::as_str)
                .chain(["player.json"])
            {
                if target == resolve_relative(root, relative)? {
                    return Err(format!(
                        "Player evidence would overwrite a sealed package file: {relative}"
                    ));
                }
            }
        }
        if let Some(frame) = &rendered {
            crate::write_png(&output.join("player-frame.png"), frame)?;
        }
    }
    let project_path = resolve_relative(root, &receipt.project)?;
    if hash_file(&project_path)? != receipt.files[&receipt.project] {
        return Err("Player verification changed authored bytes".into());
    }
    if hash_file(&resolve_relative(root, "player.json")?)? != receipt.descriptor_hash {
        return Err("Player verification changed the package manifest".into());
    }
    let state = serde_json::to_value(host.session.state()).map_err(|error| error.to_string())?;
    let mut report = json!({
        "schema_version":1,"kind":"standalone-player-package","package_root":root.canonicalize().map_err(|error|error.to_string())?,
        "engine_version":env!("CARGO_PKG_VERSION"),"native_features":crate::compiled_features(),"sdk_data_api_fingerprint":SDK_DATA_API_FINGERPRINT,
        "package_hashes_verified":true,"exact_contract_lock_verified":true,"source_compilation":false,"headless":headless,
        "diagnostics":host.game_diagnostics(),"device":host.device,
        "frame":rendered.as_ref().map(|frame|json!({"width":frame.width,"height":frame.height,"stats":frame.stats})),
        "services_enabled":false,"services":host.services.diagnostics(),"authored_project_bytes_unchanged":true,
    });
    report["state"] = state;
    if let Some(output) = output {
        fs::write(
            output.join("player-verification.json"),
            serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::*;
    use std::path::PathBuf;

    struct Fixture {
        root: PathBuf,
        document: GraphDocument,
        manifest: PlayerManifest,
        _artifacts: module_engine_jobs::TestArtifactGuard,
    }
    impl Fixture {
        fn new() -> Self {
            // Tests share a PID. Clock samples alone do not reserve names.
            let artifacts =
                module_engine_jobs::TestArtifactGuard::new(&std::env::temp_dir(), "player-package")
                    .unwrap();
            let root = artifacts.path().to_owned();
            let mut document = demo_document(WorldKind::Ecs);
            document.root.nodes.retain(|node| node.id == "world");
            document.root.edges.clear();
            document.game = Some(GameProject::empty());
            document.engine.enabled_modules.insert("world.ecs".into());
            Self::pin_document(&root, &mut document);
            let mut fixture = Self {
                root,
                _artifacts: artifacts,
                document,
                manifest: PlayerManifest {
                    schema_version: 2,
                    engine_version: env!("CARGO_PKG_VERSION").into(),
                    project: "project.json".into(),
                    files: BTreeMap::new(),
                    native_features: crate::compiled_features().into_iter().collect(),
                    sdk_data_api_fingerprint: SDK_DATA_API_FINGERPRINT.into(),
                    native_platform: Some(native_platform()),
                },
            };
            fixture.write_document();
            fixture
        }
        fn pin_document(root: &Path, document: &mut GraphDocument) {
            let composition = crate::composition_at(root).unwrap();
            Self::pin_with_composition(document, &composition);
        }
        fn pin_with_composition(document: &mut GraphDocument, composition: &CompositionContext) {
            let profile = EngineProfile::new(
                "fixture.player-headless",
                "1",
                module_engine_project::EngineBlueprint {
                    root: document.root.clone(),
                    engine: document.engine.clone(),
                    shader_sources: document.shader_sources.clone(),
                    default_execution: document.game.as_ref().unwrap().execution.clone(),
                    available_modules: composition
                        .required_contracts(document)
                        .unwrap()
                        .module_versions
                        .into_keys()
                        .collect(),
                },
            )
            .unwrap();
            document.engine_profile = Some(profile.document_value().unwrap());
            composition
                .capture_lock(document, profile.identity, None)
                .unwrap()
                .apply_to(document);
        }
        fn add_render_graph(&mut self) {
            let mut graph = demo_document(WorldKind::Ecs).root;
            graph.nodes.retain(|node| {
                matches!(
                    node.id.as_str(),
                    "world" | "extract" | "renderer" | "viewport"
                )
            });
            graph
                .edges
                .retain(|edge| matches!(edge.from_node.as_str(), "world" | "extract" | "renderer"));
            self.document.root = graph;
            Self::pin_document(&self.root, &mut self.document);
            self.write_document();
        }
        fn write_manifest(&self) {
            fs::write(
                self.root.join("player.json"),
                serde_json::to_vec_pretty(&self.manifest).unwrap(),
            )
            .unwrap();
        }
        fn write_document(&mut self) {
            fs::write(
                self.root.join("project.json"),
                serde_json::to_vec_pretty(&self.document).unwrap(),
            )
            .unwrap();
            self.manifest.files.insert(
                "project.json".into(),
                hash_file(&self.root.join("project.json")).unwrap(),
            );
            self.write_manifest();
        }
    }
    #[test]
    fn simultaneous_packages_keep_separate_validation_and_cleanup_scopes() {
        let first = Fixture::new();
        let bytes = fs::read(first.root.join("project.json")).unwrap();
        {
            let second = Fixture::new();
            assert_ne!(first.root, second.root);
            fs::write(second.root.join("project.json"), b"invalid").unwrap();
            assert!(validate_package(&second.root).is_err());
            assert_eq!(validate_package(&first.root).unwrap(), first.document);
        }
        assert_eq!(fs::read(first.root.join("project.json")).unwrap(), bytes);
        assert_eq!(validate_package(&first.root).unwrap(), first.document);
    }

    #[test]
    fn external_catalog_survives_package_validation_and_executes_in_headless_host() {
        struct ExternalDelta;
        impl ExecutableSystem for ExternalDelta {
            fn step(&mut self, _: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
                let sum = state.get("sum").and_then(Value::as_u64).unwrap_or(0);
                *state = json!({"sum": sum + 7});
                Ok(())
            }
        }

        let mut fixture = Fixture::new();
        let composition = crate::composition_with(&fixture.root, |_, systems| {
            systems.register_with_access(
                SystemDescriptor {
                    id: "fixture.external.delta".into(),
                    state_schema: "fixture.external.delta/state-7".into(),
                    components: vec![],
                    ports: vec![],
                    requires: vec![],
                },
                EcsAccess {
                    reads: &[],
                    writes: &[],
                },
                |_| Ok(Box::new(ExternalDelta)),
            )?;
            systems.set_module_version("fixture.external.delta", "7.2.0")
        })
        .unwrap();
        fixture.document.game.as_mut().unwrap().execution.stages = vec![SystemStage {
            name: "external".into(),
            nodes: vec![SystemNode {
                id: "external-counter".into(),
                module: "fixture.external.delta".into(),
                params: Value::Null,
                bindings: BTreeMap::new(),
                after: vec![],
            }],
        }];
        Fixture::pin_with_composition(&mut fixture.document, &composition);
        fixture.write_document();
        let authored = fs::read(fixture.root.join("project.json")).unwrap();

        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("fixture.external.delta")
        );
        assert!(
            build_package_host(&fixture.root, true, false)
                .err()
                .unwrap()
                .contains("fixture.external.delta")
        );
        assert_eq!(
            validate_package_with_composition(&fixture.root, &composition).unwrap(),
            fixture.document
        );
        let mut host = build_package_host_with_composition(
            &fixture.root,
            true,
            false,
            None,
            composition,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(host.session.state().tick, 0);
        assert_eq!(host.step(1. / 60., &GameInput::default()).unwrap(), 1);
        assert_eq!(host.session.state().tick, 1);
        assert_eq!(
            host.session.system_states()["external-counter"],
            json!({"sum": 7})
        );
        assert_eq!(
            fs::read(fixture.root.join("project.json")).unwrap(),
            authored
        );
    }

    #[test]
    fn game_policy_runs_after_validation_and_before_render_or_services() {
        let fixture = Fixture::new();
        let state = fixture.root.with_extension("private-state");
        let project = fixture.root.join("project.json");
        let original = fs::read(&project).unwrap();
        // A world without a renderer would fail render routing if reached.
        let result = build_checked_package_host(&fixture.root, false, true, Some(&state), |doc| {
            assert_eq!(doc, &fixture.document);
            Err("wrong game".into())
        });
        assert_eq!(result.err().as_deref(), Some("wrong game"));
        assert!(!state.exists());
        assert_eq!(fs::read(&project).unwrap(), original);

        let mut accepted = false;
        let no_viewport = build_with_services(
            &fixture.root,
            false,
            true,
            crate::composition_at(&fixture.root).unwrap(),
            |_, _| {
                accepted = true;
                Ok(())
            },
            || panic!("a graphical launch without a viewport must not start services"),
        );
        assert!(accepted);
        assert!(no_viewport.err().unwrap().contains("viewport.output"));

        fs::write(&project, b"{}").unwrap();
        assert!(
            build_checked_package_host(&fixture.root, true, false, None, |_| {
                panic!("must not delegate validation of a broken seal to the game")
            })
            .is_err()
        );
    }

    #[test]
    fn application_policy_uses_one_inventory_per_check_and_reopens_before_launch() {
        let mut fixture = Fixture::new();
        let root = fixture.root.clone();
        let previous = fixture.manifest.files.clone();
        let state = root.join("must-stay-absent");
        let extra = "next.txt";
        fs::write(root.join(extra), b"next").unwrap();
        let checked = validate_package_with_inventory(&root, |doc, files| {
            // A later installation changes the descriptor, not this operation's
            // document and proof of the exact files it checked.
            fixture
                .manifest
                .files
                .insert(extra.into(), hash_bytes(b"next"));
            fixture.write_manifest();
            assert_eq!(doc, &fixture.document);
            assert_eq!(files, &previous);
            Ok(())
        })
        .unwrap();
        assert_eq!(checked, fixture.document);

        let rejected =
            build_package_host_with_inventory(&root, false, true, Some(&state), |doc, files| {
                assert_eq!(doc, &checked);
                assert_eq!(files, &fixture.manifest.files);
                assert!(files.contains_key(extra));
                Err("unexpected application inventory".into())
            });
        assert_eq!(
            rejected.err().as_deref(),
            Some("unexpected application inventory")
        );
        assert!(!state.exists());

        fs::write(root.join(extra), b"bad!").unwrap();
        assert!(
            validate_package_with_inventory(&root, |_, _| {
                panic!("an invalid inventory must fail before application policy")
            })
            .is_err()
        );
    }

    #[test]
    fn player_decodes_the_same_project_bytes_it_checked_and_reopens_on_next_validation() {
        let fixture = Fixture::new();
        let checked = read_checked_files(&fixture.root).unwrap();
        let composition = crate::composition_at(&fixture.root).unwrap();
        let mut replacement = fixture.document.clone();
        replacement.name.push_str(" replaced");
        fs::write(
            fixture.root.join("project.json"),
            serde_json::to_vec(&replacement).unwrap(),
        )
        .unwrap();

        // This call may use only its owned bytes. A second validation must
        // start at the filesystem boundary and reject the new file.
        let first = validate_package_contents_with(
            &fixture.root,
            &checked,
            &composition,
            RenderCheck::Declared,
        )
        .unwrap();
        assert_eq!(first, fixture.document);
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("changed or corrupt: project.json")
        );
    }

    #[test]
    fn checked_assets_require_both_hashes_and_dependencies_even_for_a_shared_file() {
        let mut fixture = Fixture::new();
        let relative = "assets/shared.txt";
        fs::create_dir(fixture.root.join("assets")).unwrap();
        let file = fixture.root.join(relative);
        fs::write(&file, b"original").unwrap();
        let hash = hash_file(&file).unwrap();
        fixture.manifest.files.insert(relative.into(), hash.clone());
        fixture.document.asset_manifest = json!({
            "schema_version":1,
            "assets":{
                "first":{"path":"assets/./shared.txt","sha256":hash.to_uppercase()},
                "second":{"path":relative,"sha256":hash,"dependencies":["first"]}
            }
        });
        fixture.write_document();
        assert_eq!(validate_package(&fixture.root).unwrap(), fixture.document);
        fs::write(&file, b"replacement").unwrap();
        assert!(
            validate_package_metadata(&fixture.root)
                .unwrap_err()
                .contains("changed or corrupt: assets/shared.txt")
        );
        fixture
            .manifest
            .files
            .insert(relative.into(), hash_file(&file).unwrap());
        fixture.write_manifest();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("content hash mismatch")
        );
        fs::write(&file, b"original").unwrap();
        fixture.manifest.files.insert(relative.into(), hash);
        fixture.document.asset_manifest["assets"]["second"]["dependencies"] = json!(["missing"]);
        fixture.write_document();
        assert!(
            validate_package_metadata(&fixture.root)
                .unwrap_err()
                .contains("missing dependency missing")
        );
        fixture.document.asset_manifest["assets"]["second"]["dependencies"] = json!([]);
        fixture.document.asset_manifest["assets"]["second"]["path"] = json!("elsewhere.txt");
        fs::write(fixture.root.join("elsewhere.txt"), b"original").unwrap();
        fixture.write_document();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("not covered by package hashes: elsewhere.txt")
        );
    }

    #[cfg(feature = "ui")]
    #[test]
    fn settings_receipt_detects_a_manifest_only_edit_after_launch() {
        let fixture = Fixture::new();
        let (host, receipt) =
            start_package(&fixture.root, true, false, None, |_, _| Ok(())).unwrap();
        let reported = check_receipt(&fixture.root, &receipt).unwrap();
        let mut expected = fixture.manifest.files.clone();
        expected.insert(
            "player.json".into(),
            hash_file(&fixture.root.join("player.json")).unwrap(),
        );
        assert_eq!(reported, expected);
        drop(host);
        fs::write(
            fixture.root.join("player.json"),
            serde_json::to_vec(&fixture.manifest).unwrap(),
        )
        .unwrap();
        assert!(
            check_receipt(&fixture.root, &receipt)
                .unwrap_err()
                .contains("changed the sealed package")
        );
    }

    #[test]
    fn strict_package_reads_verify_hashes_sdk_and_format_without_migrating_bytes() {
        let mut fixture = Fixture::new();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        assert_eq!(validate_package(&fixture.root).unwrap(), fixture.document);
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        fixture.manifest.sdk_data_api_fingerprint = "module-engine-data-api/v3".into();
        fixture.write_manifest();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("SDK data/API fingerprint")
        );
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        fixture.manifest.sdk_data_api_fingerprint = SDK_DATA_API_FINGERPRINT.into();
        fixture.manifest.schema_version = 1;
        fixture.write_manifest();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("manifest/engine version")
        );
        fixture.manifest.schema_version = 2;
        fixture.document.schema_version = 3;
        fixture.write_document();
        let legacy = fs::read(fixture.root.join("project.json")).unwrap();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("migration")
        );
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), legacy);
        fs::write(
            fixture.root.join("project.json"),
            b"corrupted authored bytes",
        )
        .unwrap();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("changed or corrupt")
        );
        assert_eq!(
            fs::read(fixture.root.join("project.json")).unwrap(),
            b"corrupted authored bytes"
        );
    }

    #[test]
    fn native_platform_mismatch_is_rejected_without_touching_authored_data() {
        let mut fixture = Fixture::new();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        fixture.manifest.native_platform = Some("foreign-os-foreign-arch".into());
        fixture.write_manifest();
        for error in [
            validate_package(&fixture.root).unwrap_err(),
            validate_package_metadata(&fixture.root).unwrap_err(),
        ] {
            assert!(error.contains("native platform differs"), "{error}");
        }
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        assert!(!fixture.root.join(".work").exists());
        // Existing schema-2 packages retain their compatibility: an omitted
        // optional field is never synthesized into player.json on a read.
        fixture.manifest.native_platform = None;
        fixture.write_manifest();
        let manifest_before = fs::read(fixture.root.join("player.json")).unwrap();
        assert_eq!(validate_package(&fixture.root).unwrap(), fixture.document);
        assert_eq!(
            fs::read(fixture.root.join("player.json")).unwrap(),
            manifest_before
        );
    }

    #[test]
    fn native_executable_names_match_the_compiled_target() {
        assert_eq!(
            PLAYER_EXECUTABLE,
            format!("Player{}", std::env::consts::EXE_SUFFIX)
        );
        assert_eq!(
            CARGO_PLAYER_EXECUTABLE,
            format!("module-engine-player{}", std::env::consts::EXE_SUFFIX)
        );
        assert_eq!(
            native_platform(),
            format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
        );
        #[cfg(target_os = "linux")]
        assert!(!PLAYER_EXECUTABLE.ends_with(".exe"));
    }

    #[test]
    fn normal_player_reads_reject_missing_module_pin_or_lock_without_filling_them() {
        let mut fixture = Fixture::new();
        assert!(
            fixture
                .document
                .module_versions
                .remove("world.ecs")
                .is_some()
        );
        fixture.write_document();
        let bytes = fs::read(fixture.root.join("project.json")).unwrap();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("lock fingerprint")
        );
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), bytes);
        fixture.document.engine_lock = None;
        fixture.write_document();
        let bytes = fs::read(fixture.root.join("project.json")).unwrap();
        assert!(
            validate_package(&fixture.root)
                .unwrap_err()
                .contains("engine lock")
        );
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), bytes);
    }

    #[test]
    fn binary_features_are_exact_while_metadata_can_validate_a_smaller_native_installation() {
        let mut fixture = Fixture::new();
        fixture.manifest.native_features.reverse();
        fixture.write_manifest();
        assert_eq!(validate_package(&fixture.root).unwrap(), fixture.document);
        if fixture.manifest.native_features.is_empty() {
            fixture.manifest.native_features.push("ui".into());
            fixture.write_manifest();
            assert!(
                validate_package(&fixture.root)
                    .unwrap_err()
                    .contains("native features differ")
            );
            assert!(
                validate_package_metadata(&fixture.root)
                    .unwrap_err()
                    .contains("absent from this build")
            );
        } else {
            fixture.manifest.native_features.pop();
            fixture.write_manifest();
            assert_eq!(
                validate_package_metadata(&fixture.root).unwrap(),
                fixture.document
            );
            assert!(
                validate_package(&fixture.root)
                    .unwrap_err()
                    .contains("native features differ")
            );
        }
    }

    #[test]
    fn duplicate_and_unknown_native_features_are_rejected_before_package_construction() {
        let mut fixture = Fixture::new();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        for features in [
            vec!["ui".into(), "ui".into()],
            vec!["unavailable-native".into()],
        ] {
            fixture.manifest.native_features = features;
            fixture.write_manifest();
            for error in [
                validate_package(&fixture.root).unwrap_err(),
                validate_package_metadata(&fixture.root).unwrap_err(),
            ] {
                assert!(error.contains("unique known native feature IDs"), "{error}");
            }
            assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
            assert!(!fixture.root.join(".work").exists());
        }
    }

    #[cfg(feature = "puzzle")]
    #[test]
    fn metadata_uses_declared_native_installation_for_an_active_puzzle_package() {
        let mut fixture = Fixture::new();
        fixture.document.game = Some(module_engine_project_puzzle::project());
        Fixture::pin_document(&fixture.root, &mut fixture.document);
        fixture.write_document();
        assert_eq!(validate_package(&fixture.root).unwrap(), fixture.document);
        let report = verify_package(&fixture.root, None, true).unwrap();
        assert_eq!(report["diagnostics"]["outcome"], json!("Playing"));
        assert_eq!(report["state"]["tick"], json!(3));
        assert!(report["frame"].is_null());
        assert_eq!(report["services"], json!({}));
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        fixture.manifest.native_features.retain(|id| id != "puzzle");
        fixture.write_manifest();
        let error = validate_package_metadata(&fixture.root).unwrap_err();
        assert!(error.contains("puzzle.turn"), "{error}");
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        assert!(!fixture.root.join(".work").exists());
    }

    #[test]
    fn native_artifacts_must_be_covered_by_manifest_hashes() {
        let mut fixture = Fixture::new();
        // A shader directory also selects renderer validation. Provide a
        // software render route so this test isolates file inventory checks.
        fixture.add_render_graph();
        for folder in [".spirv", "assets"] {
            fs::create_dir(fixture.root.join(folder)).unwrap();
            let relative = format!("{folder}/unsealed.bin");
            fs::write(fixture.root.join(&relative), b"native artifact").unwrap();
            assert!(
                validate_package_metadata(&fixture.root)
                    .unwrap_err()
                    .contains("not covered by package hashes")
            );
            fixture.manifest.files.insert(
                relative.clone(),
                hash_file(&fixture.root.join(relative)).unwrap(),
            );
            fixture.write_manifest();
            validate_package_metadata(&fixture.root).unwrap();
        }
    }

    #[test]
    fn native_package_rejects_rust_sources_as_hashed_data() {
        for name in ["assets/game.RS", "assets/Cargo.toml", "data/.SDK/pins.json"] {
            let mut fixture = Fixture::new();
            let path = fixture.root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"unexpected source").unwrap();
            fixture
                .manifest
                .files
                .insert(name.into(), hash_file(&path).unwrap());
            fixture.write_manifest();
            assert!(
                validate_package_metadata(&fixture.root)
                    .unwrap_err()
                    .contains(name)
            );
        }
    }

    #[test]
    fn native_package_rejects_retired_worker_directory_even_when_hashes_match() {
        let mut fixture = Fixture::new();
        fs::create_dir(fixture.root.join("scripts")).unwrap();
        let relative = "scripts/script.json";
        fs::write(fixture.root.join(relative), b"retired worker metadata").unwrap();
        fixture.manifest.files.insert(
            relative.into(),
            hash_file(&fixture.root.join(relative)).unwrap(),
        );
        fixture.write_manifest();
        let before = fs::read(fixture.root.join(relative)).unwrap();
        assert!(
            validate_package_metadata(&fixture.root)
                .unwrap_err()
                .contains("Retired Custom Rust workers")
        );
        assert_eq!(fs::read(fixture.root.join(relative)).unwrap(), before);
    }

    #[test]
    fn headless_package_executes_without_renderer_services_compiler_or_source_discovery() {
        let fixture = Fixture::new();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        let report = verify_package(&fixture.root, None, true).unwrap();
        assert_eq!(report["headless"], json!(true));
        assert_eq!(report["state"]["tick"], json!(3));
        assert!(report["frame"].is_null());
        assert_eq!(report["device"], json!("Headless"));
        assert_eq!(report["services"], json!({}));
        assert_eq!(report["source_compilation"], json!(false));
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        assert!(
            !fixture.root.join("Cargo.toml").exists()
                && !fixture.root.join(".sdk").exists()
                && !fixture.root.join("tools").exists()
        );
    }

    #[test]
    fn headless_saves_fail_closed_without_a_selected_gameplay_service() {
        let fixture = Fixture::new();
        let profile = fixture.root.with_extension("absent");
        let error = build_headless_save_host(
            &fixture.root,
            &profile,
            crate::composition_at(&fixture.root).unwrap(),
            |_| Ok(()),
        )
        .err()
        .unwrap();
        #[cfg(feature = "persistence")]
        assert!(error.contains("explicit"), "{error}");
        #[cfg(not(feature = "persistence"))]
        assert!(error.contains("Player persistence feature"), "{error}");
        assert!(!profile.exists());
    }

    #[cfg(all(feature = "g1", feature = "persistence"))]
    fn garden_with_save_service() -> (Fixture, PathBuf) {
        let mut package = Fixture::new();
        let mut game = module_engine_g1::project();
        let mut assets = AssetManifest::default();
        fs::create_dir(package.root.join("assets")).unwrap();
        // Sealed assets still need valid hashes. No sound decoder may run.
        let relative = "assets/unused.wav";
        let path = package.root.join(relative);
        fs::write(&path, b"not an audio stream").unwrap();
        assets.register("cue", relative, &package.root).unwrap();
        for cue in game.audio_cues.values_mut() {
            *cue = "asset://cue".into();
        }
        package.document.asset_manifest = serde_json::to_value(assets).unwrap();
        package
            .manifest
            .files
            .insert(relative.into(), hash_file(&path).unwrap());
        package.document.game = Some(game);
        Fixture::pin_document(&package.root, &mut package.document);
        package.write_document();
        (package, path)
    }

    #[cfg(all(windows, feature = "g1", feature = "persistence"))]
    #[test]
    fn headless_saves_explicit_retry_recovers_a_win_without_another_move() {
        use module_engine_g1::{Phase, action_input, view};
        use std::os::windows::fs::OpenOptionsExt;
        let (package, _) = garden_with_save_service();
        let profiles = Fixture::new();
        let dir = profiles.root.join("retry");
        fs::create_dir(&dir).unwrap();
        let build = || {
            build_headless_save_host(
                &package.root,
                &dir,
                crate::composition_at(&package.root).unwrap(),
                |_| Ok(()),
            )
            .unwrap()
        };
        let mut host = build();
        host.step(1. / 60., &GameInput::default()).unwrap();
        host.step(1. / 60., &action_input("g1.play")).unwrap();
        let namespace = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let slot = fs::read_dir(namespace)
            .unwrap()
            .map(|f| f.unwrap().path())
            .find(|p| p.extension().is_some_and(|ext| ext == "json"))
            .unwrap();
        let confirmed = fs::read(&slot).unwrap();
        // Allow the source comparison but deny replacement of this exact file.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&slot)
            .unwrap();
        host.step(1. / 60., &action_input("g1.north")).unwrap();
        assert_eq!(view(host.session.state()).unwrap().phase, Phase::Victory);
        assert!(host.services.has_unsaved_effects());
        assert_eq!(
            host.services.diagnostics()["persistence.json"]["error_kind"],
            "write"
        );
        assert_eq!(fs::read(&slot).unwrap(), confirmed);
        drop(held);
        host.step(1. / 60., &GameInput::default()).unwrap();
        assert_eq!(fs::read(&slot).unwrap(), confirmed);
        #[cfg(feature = "ui")]
        crate::ui::retry_rejected_save_on_exit(host);
        #[cfg(not(feature = "ui"))]
        {
            host.retry_saves();
            assert!(
                !host.services.has_unsaved_effects(),
                "retry did not save the win"
            );
            drop(host);
        }
        let mut reopened = build();
        reopened.step(1. / 60., &GameInput::default()).unwrap();
        reopened
            .step(1. / 60., &action_input("g1.continue"))
            .unwrap();
        let victory = view(reopened.session.state()).unwrap();
        assert_eq!(victory.phase, Phase::Victory);
        assert_eq!(victory.moves, 1);
    }

    #[cfg(all(feature = "g1", feature = "persistence"))]
    fn check_garden_world_restart(background: bool) {
        use module_engine_g1::{action_input, profile, view};
        let (package, _) = garden_with_save_service();
        let profiles = Fixture::new();
        let dir = profiles.root.join("restart");
        fs::create_dir(&dir).unwrap();
        let build = || {
            let host = build_headless_save_host(
                &package.root,
                &dir,
                crate::composition_at(&package.root).unwrap(),
                |_| Ok(()),
            )
            .unwrap();
            if background {
                host.with_async_saves().unwrap()
            } else {
                host
            }
        };
        let step = |host: &mut module_engine_host::GameHost, input: GameInput| {
            host.step(1. / 60., &input).unwrap();
            let start = std::time::Instant::now();
            while host.services.has_pending_effects() {
                assert!(start.elapsed() < std::time::Duration::from_secs(10));
                host.poll_services();
                std::thread::yield_now();
            }
            assert!(!host.services.has_unsaved_effects());
        };
        let mut host = build();
        step(&mut host, GameInput::default());
        step(&mut host, action_input("g1.play"));
        step(&mut host, action_input("g1.north"));
        let won = profile(host.session.state()).unwrap();
        assert_eq!(won.campaign.best("level01"), Some(1));
        assert!(view(host.session.state()).unwrap().levels[1].unlocked);
        // This is the host's whole-world Restart, not g1.restart or an explicit reset.
        host.restart().unwrap();
        assert_eq!(host.session.state().tick, 0);
        step(&mut host, GameInput::default());
        let mut volumes = action_input("g1.set_volumes");
        volumes.values.insert("g1.music_volume".into(), json!(0.25));
        volumes.values.insert("g1.sfx_volume".into(), json!(0.5));
        step(&mut host, volumes);
        drop(host);
        let mut reopened = build();
        step(&mut reopened, GameInput::default());
        let saved = profile(reopened.session.state()).unwrap();
        assert_eq!(saved.settings.music_volume, 0.25);
        assert_eq!(saved.settings.sfx_volume, 0.5);
        assert_eq!(
            saved.campaign.best("level01"),
            Some(1),
            "lost the saved win"
        );
        assert_eq!(saved.campaign, won.campaign);
        assert!(view(reopened.session.state()).unwrap().levels[1].unlocked);
    }

    #[cfg(all(feature = "g1", feature = "persistence"))]
    #[test]
    fn headless_saves_world_restart_keeps_confirmed_garden_progress() {
        check_garden_world_restart(false);
    }

    #[cfg(all(feature = "g1", feature = "persistence"))]
    #[test]
    fn headless_saves_world_restart_keeps_confirmed_background_progress() {
        check_garden_world_restart(true);
    }

    #[cfg(all(feature = "g1", feature = "persistence"))]
    #[test]
    fn headless_saves_run_the_packaged_garden_without_audio_or_graphics() {
        use module_engine_g1::{PROFILE_KEY, Phase, action_input, view};
        let (package, path) = garden_with_save_service();
        let profiles = Fixture::new();
        let mut saves = Vec::new();
        for background in [false, true] {
            let profile = profiles.root.join(format!("profile-{background}"));
            fs::create_dir(&profile).unwrap();
            let build = || {
                build_headless_save_host(
                    &package.root,
                    &profile,
                    crate::composition_at(&package.root).unwrap(),
                    |_| Ok(()),
                )
                .unwrap()
            };
            let mut host = build();
            if background {
                host = host.with_async_saves().unwrap();
            }
            assert!(!host.has_renderer());
            assert_eq!(host.background_saves_enabled(), background);
            assert_eq!(host.services.diagnostics().as_object().unwrap().len(), 1);
            assert_eq!(host.player_preferences_diagnostics(), json!({}));
            host.step(1. / 60., &GameInput::default()).unwrap();
            let mut revisions = Vec::new();
            for action in ["g1.play", "g1.east", "g1.undo", "g1.north"] {
                host.step(1. / 60., &action_input(action)).unwrap();
                let start = std::time::Instant::now();
                while host.services.has_pending_effects() {
                    assert!(start.elapsed() < std::time::Duration::from_secs(10));
                    host.poll_services();
                    std::thread::yield_now();
                }
                assert!(!host.services.has_unsaved_effects());
                revisions.push(host.session.state().module_data[PROFILE_KEY].clone());
            }
            assert_ne!(revisions[0], revisions[1]);
            assert_eq!(revisions[0], revisions[2]);
            assert_eq!(
                host.services.diagnostics()["persistence.json"]["writes"],
                json!(4)
            );
            drop(host);
            let mut reopened = build();
            reopened.step(1. / 60., &GameInput::default()).unwrap();
            assert_eq!(
                reopened.session.state().module_data[PROFILE_KEY],
                revisions[3]
            );
            reopened
                .step(1. / 60., &action_input("g1.continue"))
                .unwrap();
            let victory = view(reopened.session.state()).unwrap();
            assert_eq!(victory.phase, Phase::Victory);
            assert_eq!(victory.moves, 1);
            saves.push(revisions);
        }
        assert_eq!(saves[0], saves[1]);
        fs::write(&path, b"changed").unwrap();
        assert!(
            build_headless_save_host(
                &package.root,
                &profiles.root,
                crate::composition_at(&package.root).unwrap(),
                |_| Ok(())
            )
            .err()
            .unwrap()
            .contains("corrupt")
        );
    }

    #[cfg(feature = "arpg")]
    #[test]
    fn headless_package_omits_a_requested_audio_service_even_when_services_are_enabled() {
        let mut fixture = Fixture::new();
        fixture.add_render_graph();
        fs::create_dir(fixture.root.join("assets")).unwrap();
        let relative = "assets/unparsed.wav";
        fs::write(
            fixture.root.join(relative),
            b"sealed bytes, deliberately not a WAV file",
        )
        .unwrap();
        let mut assets = AssetManifest::default();
        assets.register("cue", relative, &fixture.root).unwrap();
        fixture.document.asset_manifest = serde_json::to_value(assets).unwrap();
        fixture.manifest.files.insert(
            relative.into(),
            hash_file(&fixture.root.join(relative)).unwrap(),
        );
        let game = fixture.document.game.as_mut().unwrap();
        game.audio_cues.insert("hit".into(), "asset://cue".into());
        game.execution = ExecutionGraph {
            resources: vec![SystemResource {
                name: "events".into(),
                data_type: "GameEvents".into(),
                external: true,
                initial: json!([]),
            }],
            stages: vec![SystemStage {
                name: "Audio events".into(),
                nodes: vec![SystemNode {
                    id: "audio".into(),
                    module: "game.audio".into(),
                    params: json!({}),
                    bindings: BTreeMap::from([("events".into(), "events".into())]),
                    after: vec![],
                }],
            }],
        };
        Fixture::pin_document(&fixture.root, &mut fixture.document);
        fixture.write_document();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        let mut host = build_package_host(&fixture.root, true, true).unwrap();
        assert_eq!(host.device, "Headless");
        assert!(host.services.is_empty());
        host.step(1. / 60., &GameInput::default()).unwrap();
        assert_eq!(host.session.state().tick, 1);
        assert_eq!(host.services.diagnostics(), json!({}));
        let error = match build_package_host(&fixture.root, false, true) {
            Ok(_) => panic!("Native audio ignored its missing factory or invalid WAV bytes"),
            Err(error) => error,
        };
        assert!(error.contains("Host service 'audio.wav'"), "{error}");
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        assert!(!fixture.root.join(".work").exists());
    }

    #[test]
    fn rendered_package_verification_writes_actual_cpu_pixels_and_state_report() {
        let mut fixture = Fixture::new();
        fixture.add_render_graph();
        fixture
            .document
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects
            .push(AuthoredObject::new(WorldObject {
                id: 11,
                parent: None,
                transform: Transform::default(),
                color: [228, 94, 67, 255],
            }));
        fixture.write_document();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        let evidence = fixture.root.join("evidence");
        let report = verify_package(&fixture.root, Some(&evidence), false).unwrap();
        assert_eq!(report["headless"], json!(false));
        assert_eq!(report["state"]["tick"], json!(3));
        assert_eq!(report["frame"]["width"], json!(960));
        assert_eq!(report["frame"]["height"], json!(540));
        assert!(report["frame"]["stats"]["shaded_pixels"].as_u64().unwrap() > 100);
        assert_eq!(report["services"], json!({}));
        let png = png::Decoder::new(std::io::BufReader::new(
            fs::File::open(evidence.join("player-frame.png")).unwrap(),
        ))
        .read_info()
        .unwrap();
        assert_eq!((png.info().width, png.info().height), (960, 540));
        let saved: Value =
            serde_json::from_slice(&fs::read(evidence.join("player-verification.json")).unwrap())
                .unwrap();
        assert_eq!(saved, report);
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        validate_package(&fixture.root).unwrap();
        assert!(!fixture.root.join(".work").exists());
    }

    #[test]
    fn sealed_player_rejects_source_paths_and_nested_shader_payloads() {
        for name in ["passes/A.HlSl", "assets/gpu/lighting.HLSLI"] {
            assert!(shader_source_path(name));
        }
        assert!(!shader_source_path("assets/image.hlsl.png"));
        for value in [
            json!({"shader_sources":{"a":"text"}}),
            json!({"engine_profile":{"blueprint":{"shader_sources":{"a":"text"}}}}),
            json!({"extension":[{"archived":{"shader_sources":{"unknown":"text"}}}]}),
        ] {
            assert!(
                validate_shader_free_project(&value)
                    .unwrap_err()
                    .contains("shader_sources")
            );
        }
        for text in [
            "float4 main(float2 uv : TEXCOORD0) : SV_Target { return float4(uv,0,1); }",
            "[numthreads(1, 1, 1)] void run() {}",
            "[ NuMtHrEaDs(1, 1, 1)] void run() {}",
        ] {
            let nested =
                json!({"properties":{"inactive":{"global":{"owner":{"notes":{"body":text}}}}}});
            assert!(
                validate_shader_free_project(&nested)
                    .unwrap_err()
                    .contains("embedded shader source")
            );
        }
        assert!(
            validate_shader_free_project(&json!({"label":"HLSL (SV_Target)","shader_sources":{}}))
                .is_ok()
        );
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn headless_package_does_not_construct_its_selected_vulkan_renderer_or_compile_shaders() {
        let mut fixture = Fixture::new();
        fixture.add_render_graph();
        let renderer = fixture
            .document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "render.vulkan".into();
        renderer.subgraph = Some(Box::new(module_engine_vulkan::default_graph(
            module_engine_vulkan::RenderPath::Forward,
        )));
        Fixture::pin_document(&fixture.root, &mut fixture.document);
        fixture.write_document();
        let before = fs::read(fixture.root.join("project.json")).unwrap();
        let report = verify_package(&fixture.root, None, true).unwrap();
        assert_eq!(report["device"], json!("Headless"));
        assert!(report["frame"].is_null());
        assert_eq!(report["services"], json!({}));
        assert_eq!(report["state"]["tick"], json!(3));
        assert!(!fixture.root.join(".spirv").exists());
        assert!(!fixture.root.join("spirv.json").exists());
        // A valid file list with neither shader entry must still fail the
        // Editor check and the native application's --check-content path.
        let metadata_error = validate_package_metadata(&fixture.root).unwrap_err();
        assert!(metadata_error.contains("sealed .spirv artifacts"));
        assert!(metadata_error.contains("re-export"));
        assert_eq!(
            validate_package_with_inventory(&fixture.root, |_, _| {
                panic!("missing graphics must fail before application policy")
            })
            .unwrap_err(),
            metadata_error
        );
        assert!(!fixture.root.join(".work").exists());
        assert!(!fixture.root.join("tools").exists());
        let error = match build_checked_package_host(&fixture.root, false, false, None, |_| {
            panic!("invalid Vulkan delivery must fail before the game sees the package")
        }) {
            Ok(_) => panic!("Unsealed Vulkan package constructed a native renderer"),
            Err(error) => error,
        };
        assert_eq!(error, metadata_error);
        assert_eq!(fs::read(fixture.root.join("project.json")).unwrap(), before);
        assert!(!fixture.root.join(".work").exists());

        fs::create_dir(fixture.root.join(".spirv")).unwrap();
        let partial = verify_package(&fixture.root, None, true).unwrap_err();
        assert!(partial.contains("spirv.json is missing"), "{partial}");
        assert!(partial.contains("re-export"), "{partial}");
        assert!(!fixture.root.join(".work").exists());
    }

    #[cfg(unix)]
    #[test]
    fn verification_output_also_preserves_the_package_descriptor() {
        let fixture = Fixture::new();
        let evidence = fixture.root.join("evidence");
        fs::create_dir(&evidence).unwrap();
        let descriptor = fixture.root.join("player.json");
        let before = fs::read(&descriptor).unwrap();
        std::os::unix::fs::symlink(&descriptor, evidence.join("player-verification.json")).unwrap();
        assert!(
            verify_package(&fixture.root, Some(&evidence), true)
                .unwrap_err()
                .contains("would overwrite a sealed package file: player.json")
        );
        assert_eq!(fs::read(&descriptor).unwrap(), before);
        // The shared fixture guard deliberately refuses trees with links.
        fs::remove_file(evidence.join("player-verification.json")).unwrap();
    }

    #[test]
    fn verification_output_cannot_overwrite_sealed_package_bytes() {
        let mut fixture = Fixture::new();
        fs::create_dir(fixture.root.join("evidence")).unwrap();
        let relative = "evidence/player-verification.json";
        fs::write(fixture.root.join(relative), b"already sealed package data").unwrap();
        fixture.manifest.files.insert(
            relative.into(),
            hash_file(&fixture.root.join(relative)).unwrap(),
        );
        fixture.write_manifest();
        assert!(
            verify_package(&fixture.root, Some(&fixture.root.join("evidence")), true)
                .unwrap_err()
                .contains("would overwrite a sealed package file")
        );
        assert_eq!(
            fs::read(fixture.root.join(relative)).unwrap(),
            b"already sealed package data"
        );
        validate_package(&fixture.root).unwrap();
    }
}
