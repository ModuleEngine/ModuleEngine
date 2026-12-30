//! Explicit delivery profiles and source capability checks, independent of tools.
use module_engine_core::{Graph, GraphDocument, ModuleRegistry};
use module_engine_project::{
    collect_hlsl_source_dependencies, hash_bytes, hash_file, normalize_relative, resolve_relative,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const MANIFEST_NAME: &str = ".module-engine-package.json";
pub const EDITOR_EXECUTABLE: &str = if cfg!(windows) {
    "ModuleEngine.exe"
} else {
    "ModuleEngine"
};
/// Project license and third-party notices shipped with every Full, Team and Player delivery.
pub const LICENSE_FILES: [&str; 3] = ["LICENSE-MIT", "LICENSE-APACHE", "THIRD-PARTY-LICENSES.txt"];
/// Fixed support closure for Team. Verification, CI and development
/// tools in the Full package have no role in a game-author installation.
pub(crate) const TEAM_SUPPORT: [&str; 6] = [
    "scripts/bootstrap.ps1",
    "scripts/env.ps1",
    "scripts/python-runtime.ps1",
    "scripts/python_runtime.py",
    "scripts/linux-toolchain.json",
    "scripts/linux_prerequisites.py",
];
pub const PROJECT_BINDING_NAME: &str = ".module-engine-project.json";
pub fn project_binding_path(project_path: &Path) -> Result<PathBuf, String> {
    let name = project_path
        .file_name()
        .ok_or("Project binding needs a JSON filename")?;
    let mut sidecar = name.to_os_string();
    sidecar.push(PROJECT_BINDING_NAME);
    Ok(project_path.with_file_name(sidecar))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistributionProfile {
    Full,
    Team,
}
/// Project-local locator for the installed engine. Capabilities always come
/// from the package's checked manifest and source/SDK inventory, not this file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectEngineBinding {
    pub schema_version: u32,
    pub engine_version: String,
    pub package_root: PathBuf,
    pub profile: DistributionProfile,
    #[serde(default)]
    pub blueprint_hash: Option<String>,
}
impl ProjectEngineBinding {
    pub fn from_distribution(distribution: &Distribution) -> Result<Self, String> {
        let package_root = distribution
            .package_root
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let manifest = read_manifest(&package_root)?;
        check_manifest_version(&manifest)?;
        if manifest.profile == DistributionProfile::Team
            && distribution.profile != DistributionProfile::Team
        {
            return Err("Team package cannot produce a Full project binding".into());
        }
        Ok(Self {
            schema_version: 1,
            engine_version: env!("CARGO_PKG_VERSION").into(),
            package_root,
            profile: distribution.profile,
            blueprint_hash: (distribution.profile == DistributionProfile::Team)
                .then(|| distribution.frozen_hash.clone()),
        })
    }
}
fn project_binding(project_path: &Path) -> Result<Option<ProjectEngineBinding>, String> {
    let path = project_binding_path(project_path)?;
    if !path.exists() {
        return Ok(None);
    }
    let binding: ProjectEngineBinding = serde_json::from_slice(
        &fs::read(&path).map_err(|e| format!("Project engine binding: {e}"))?,
    )
    .map_err(|e| format!("Project engine binding: {e}"))?;
    if binding.schema_version != 1 || binding.engine_version != env!("CARGO_PKG_VERSION") {
        return Err("Project engine binding version does not match executable".into());
    }
    #[cfg(target_os = "linux")]
    let binding = resolve_foreign_binding_root(binding, windows_binding_in_wsl)?;
    if !binding.package_root.is_absolute() {
        return Err("Project engine binding requires an absolute installed package path".into());
    }
    // A binding is never a substitute for an explicit package anchor.
    let manifest = read_manifest(&binding.package_root)
        .map_err(|e| format!("Bound engine package is unavailable: {e}"))?;
    check_manifest_version(&manifest)?;
    if manifest.profile == DistributionProfile::Team && binding.profile != DistributionProfile::Team
    {
        return Err("Project binding cannot promote a Team package to Full".into());
    }
    if binding.profile == DistributionProfile::Team
        && !binding
            .blueprint_hash
            .as_ref()
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("Team project binding lacks its frozen engine blueprint".into());
    }
    Ok(Some(binding))
}

/// Recognize only a drive-absolute Windows path. Canonical Windows bindings may
/// carry the verbatim drive prefix; UNC shares and device namespaces do not get
/// translated into a different engine installation.
#[cfg(any(target_os = "linux", test))]
fn windows_drive_absolute(path: &Path) -> Option<&str> {
    let text = path.to_str()?;
    let drive = text.strip_prefix(r"\\?\").unwrap_or(text);
    let bytes = drive.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
    .then_some(drive)
}

#[cfg(any(target_os = "linux", test))]
fn resolve_foreign_binding_root(
    mut binding: ProjectEngineBinding,
    convert: impl FnOnce(&str) -> Result<PathBuf, String>,
) -> Result<ProjectEngineBinding, String> {
    if let Some(windows) = windows_drive_absolute(&binding.package_root) {
        let converted = convert(windows)?;
        if !converted.is_absolute() {
            return Err("Windows project engine binding conversion returned a non-absolute Linux path; the binding was not ignored or rewritten".into());
        }
        binding.package_root = converted;
    }
    Ok(binding)
}

#[cfg(target_os = "linux")]
fn parse_wslpath_output(output: &[u8]) -> Result<PathBuf, String> {
    let text = std::str::from_utf8(output)
        .map_err(|error| format!("WSL path conversion returned invalid UTF-8: {error}"))?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.is_empty() || text.contains(['\n', '\r', '\0']) || !Path::new(text).is_absolute() {
        return Err("WSL path conversion did not return one absolute Linux path".into());
    }
    Ok(PathBuf::from(text))
}

#[cfg(target_os = "linux")]
fn windows_binding_in_wsl(windows: &str) -> Result<PathBuf, String> {
    let fail = |detail: String| {
        format!(
            "Windows project engine binding '{windows}' cannot be resolved on this Linux host: {detail}. WSL must expose the same installed package through /usr/bin/wslpath; otherwise use an explicit native Linux package binding. The binding was not ignored or rewritten"
        )
    };
    let tool = Path::new("/usr/bin/wslpath");
    if !tool.is_file() {
        return Err(fail("/usr/bin/wslpath is unavailable".into()));
    }
    let output = std::process::Command::new(tool)
        .args(["-u", windows])
        .output()
        .map_err(|error| fail(format!("wslpath launch failed: {error}")))?;
    if !output.status.success() {
        return Err(fail(format!(
            "wslpath failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let path = parse_wslpath_output(&output.stdout).map_err(fail)?;
    path.canonicalize().map_err(|error| {
        fail(format!(
            "converted installed package '{}' is unavailable: {error}",
            path.display()
        ))
    })
}
#[derive(Clone, Debug, Default)]
pub struct SourceStatus {
    pub available: bool,
    pub root: Option<PathBuf>,
    pub modified: Vec<String>,
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub schema_version: u32,
    pub engine_version: String,
    pub profile: DistributionProfile,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub module_sources: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub blueprint_hash: Option<String>,
    #[serde(default)]
    pub backend_files: BTreeMap<String, String>,
}
#[derive(Clone, Debug)]
pub struct Distribution {
    pub profile: DistributionProfile,
    pub package_root: PathBuf,
    pub source_status: SourceStatus,
    pub diagnostics: Vec<String>,
    manifest: Option<PackageManifest>,
    frozen_hash: String,
}
pub fn detect(
    project_path: &Path,
    document: &GraphDocument,
    requested: Option<DistributionProfile>,
) -> Result<Distribution, String> {
    let current = std::env::current_dir().map_err(|e| e.to_string())?;
    let absolute = if project_path.is_absolute() {
        project_path.to_path_buf()
    } else {
        current.join(project_path)
    };
    let project_root = absolute.parent().unwrap_or(&current).to_path_buf();
    let binding = project_binding(&absolute)?;
    let executable_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let mut candidates = vec![];
    if let Some(root) = &executable_root {
        candidates.push(root.clone());
        if let Some(parent) = root.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    candidates.push(project_root.clone());
    candidates.push(current);
    if let Some(binding) = &binding {
        candidates.push(binding.package_root.clone());
    }

    candidates.dedup();
    // Only explicit package anchors can grant source access. Build-time paths
    // are never an authorization fallback for a copied executable.
    let mut found = vec![];
    for root in candidates {
        if root.join(".sdk").is_dir() && !root.join(MANIFEST_NAME).is_file() {
            return Err(
                "SDK package marker is missing; original source fallback is disabled".into(),
            );
        }
        if root.join(MANIFEST_NAME).is_file() {
            found.push((root.clone(), read_manifest(&root)?));
        }
    }
    let chosen = found
        .iter()
        .find(|(_, m)| m.profile == DistributionProfile::Team)
        .or_else(|| {
            binding
                .as_ref()
                .and_then(|b| found.iter().find(|(p, _)| *p == b.package_root))
        })
        .or_else(|| found.iter().find(|(p, _)| *p == project_root))
        .or_else(|| found.first())
        .cloned();
    let (package_root, manifest) = chosen
        .map(|(r, m)| (r, Some(m)))
        .unwrap_or((project_root, None));
    if let Some(m) = &manifest {
        check_manifest_version(m)?;
        if m.profile == DistributionProfile::Team {
            verify_team_backend(&package_root, m, document)?;
        }
    }
    let profile = if manifest
        .as_ref()
        .is_some_and(|m| m.profile == DistributionProfile::Team)
    {
        if requested == Some(DistributionProfile::Full) {
            return Err("Team distribution cannot enable Engine with --profile full".into());
        }
        DistributionProfile::Team
    } else {
        if binding
            .as_ref()
            .is_some_and(|b| b.profile == DistributionProfile::Team)
        {
            if requested == Some(DistributionProfile::Full) {
                return Err("Team project binding cannot enable Engine with --profile full".into());
            }
            DistributionProfile::Team
        } else {
            requested.unwrap_or(DistributionProfile::Full)
        }
    };
    let mut source_status = SourceStatus::default();
    let mut diagnostics = vec![];
    if let Some(m) = &manifest {
        if m.profile == DistributionProfile::Full {
            source_status = inspect_full_sources(&package_root, m, document);
        }
    } else {
        source_status
            .diagnostics
            .push("Complete source manifest is missing; Engine authoring is unavailable".into());
    }
    let modules = crate::host::registry_at(&package_root)?;
    let frozen_hash = manifest
        .as_ref()
        .filter(|m| m.profile == DistributionProfile::Team)
        .and_then(|m| m.blueprint_hash.clone())
        .or_else(|| {
            binding
                .as_ref()
                .filter(|b| b.profile == DistributionProfile::Team)
                .and_then(|b| b.blueprint_hash.clone())
        })
        .unwrap_or(blueprint_hash(document, &modules)?);
    if profile == DistributionProfile::Team {
        diagnostics.push("Team profile permanently disables Engine authoring".into());
    }
    let distribution = Distribution {
        profile,
        package_root,
        source_status,
        diagnostics,
        manifest,
        frozen_hash,
    };
    distribution.validate_document(document)?;
    Ok(distribution)
}
impl Distribution {
    pub fn can_author_engine(&self) -> bool {
        self.profile == DistributionProfile::Full && self.source_status.available
    }

    pub(crate) fn full_backend_pins(&self) -> Result<&BTreeMap<String, String>, String> {
        self.manifest
            .as_ref()
            .filter(|m| m.profile == DistributionProfile::Full && self.can_author_engine())
            .map(|m| &m.backend_files)
            .ok_or_else(|| "Team export requires a verified Full inventory".to_string())
    }

    /// Operation-boundary recheck. Source edits are permitted in Full, but a
    /// missing source, incomplete inventory or changed package profile is not.
    /// Do not call this hashing pass from a per-frame visibility predicate.
    pub(crate) fn validate_current_full_sources(
        &self,
        document: &GraphDocument,
    ) -> Result<(), String> {
        if self.profile != DistributionProfile::Full {
            return Err("Engine composition requires a current Full source package".into());
        }
        let manifest = read_manifest(&self.package_root)?;
        check_manifest_version(&manifest)?;
        if manifest.profile != DistributionProfile::Full {
            return Err(
                "Engine composition requires a current Full package; the package profile changed"
                    .into(),
            );
        }
        let status = inspect_full_sources(&self.package_root, &manifest, document);
        if !status.available {
            return Err(format!(
                "Full sources are incomplete: {}",
                status.diagnostics.join("; ")
            ));
        }
        Ok(())
    }
    pub fn validate_document(&self, document: &GraphDocument) -> Result<(), String> {
        module_engine_core::validate_native_only_document(document)?;
        if self.profile == DistributionProfile::Team && !document.engine.initialized {
            return Err("Team requires initialized Engine policy".into());
        }
        if self.profile == DistributionProfile::Team
            && blueprint_hash(document, &crate::host::registry_at(&self.package_root)?)?
                != self.frozen_hash
        {
            return Err("Team project changed its frozen engine blueprint, exposure configuration or native Engine contract".into());
        }
        if self.profile == DistributionProfile::Team
            && let Some(manifest) = &self.manifest
            && manifest.profile == DistributionProfile::Team
            && manifest
                .backend_files
                .keys()
                .any(|path| path.starts_with("players/"))
        {
            let composition = crate::host::composition_at(&self.package_root)?;
            let default = composition
                .animation
                .default_solver()
                .map(|solver| solver.id);
            let needs_extension = composition
                .animation_requirements(document)?
                .iter()
                .any(|id| Some(id.as_str()) != default);
            let has_extension = manifest
                .backend_files
                .keys()
                .any(|path| path.starts_with("players/") && path.contains("animation-solvers"));
            if needs_extension && !has_extension {
                return Err("Team project requires a different native animation configuration. Export the Team installation again from Full.".into());
            }
        }
        Ok(())
    }
    pub fn validate_project_document(
        &self,
        candidate: &GraphDocument,
        baseline: &GraphDocument,
    ) -> Result<(), String> {
        let modules = crate::host::registry_at(&self.package_root)?;
        module_engine_core::validate_project_edit(candidate, baseline, &modules)?;
        self.validate_document(candidate)?;
        if self.profile == DistributionProfile::Team {
            self.validate_team_animation_edits(baseline, candidate)?;
        }
        Ok(())
    }

    fn validate_team_animation_edits(
        &self,
        baseline: &GraphDocument,
        candidate: &GraphDocument,
    ) -> Result<(), String> {
        use module_engine_core::MESH_ANIMATION_KEY;
        let (Some(before), Some(after)) = (&baseline.game, &candidate.game) else {
            return Ok(());
        };
        if before == after {
            return Ok(());
        }
        let composition = crate::host::composition_at(&self.package_root)?;
        if !composition.activity(candidate)?.components.contains("mesh") {
            return Ok(());
        }
        let selection = |entity: &module_engine_core::GameEntity| {
            let mesh = entity.components.get("mesh")?;
            let binding = mesh.get(MESH_ANIMATION_KEY);
            Some(
                composition
                    .animation
                    .select(binding)
                    .map(|solver| solver.map(|solver| (solver.id, solver.version))),
            )
        };
        for scene in before
            .scenes
            .keys()
            .filter(|id| after.scenes.contains_key(*id))
        {
            let previous = before
                .resolve_scene(scene)?
                .into_iter()
                .filter_map(|entity| {
                    selection(&entity).map(|selection| (entity.object.id, selection))
                })
                .collect::<BTreeMap<_, _>>();
            for entity in after.resolve_scene(scene)? {
                if let Some(old) = previous.get(&entity.object.id)
                    && let Some(new) = selection(&entity)
                    && old.as_ref().map_err(Clone::clone)? != &new?
                {
                    return Err(format!(
                        "Team uses the prebuilt animation selection for object {} in scene '{scene}'",
                        entity.object.id
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn native_root(&self) -> Result<PathBuf, String> {
        if self.profile == DistributionProfile::Team {
            let manifest = self
                .manifest
                .as_ref()
                .ok_or("Team package metadata is missing; source fallback is disabled")?;
            check_manifest_version(manifest)?;
            return Ok(self.package_root.clone());
        }
        if self.source_status.available {
            Ok(self.package_root.clone())
        } else {
            Err("Complete matching Full sources are required; source fallback is disabled".into())
        }
    }
    pub fn personal_layout_path(&self, workspace: &str) -> PathBuf {
        let workspace = if workspace == "engine" {
            "engine"
        } else {
            "project"
        };
        self.package_root
            .join(".user")
            .join(match self.profile {
                DistributionProfile::Full => "full",
                DistributionProfile::Team => "team",
            })
            .join(format!("{workspace}.json"))
    }
}
pub fn blueprint_hash(
    document: &GraphDocument,
    _modules: &ModuleRegistry,
) -> Result<String, String> {
    module_engine_core::validate_native_only_document(document)?;
    let mut root = serde_json::to_value(&document.root).map_err(|e| e.to_string())?;
    fn scrub(graph: &mut serde_json::Value) {
        if let Some(nodes) = graph
            .get_mut("nodes")
            .and_then(serde_json::Value::as_array_mut)
        {
            for node in nodes {
                if let Some(object) = node.as_object_mut() {
                    object.remove("position");
                    object.remove("label");
                }
                if let Some(inner) = node.get_mut("subgraph") {
                    scrub(inner);
                }
            }
        }
    }
    scrub(&mut root);
    let projected = serde_json::json!({"schema_version":document.schema_version,"root":root,"engine":document.engine,"shader_sources":document.shader_sources,"module_versions":document.module_versions,"game_execution":document.game.as_ref().map(|g|&g.execution),"engine_profile":document.engine_profile,"engine_lock":document.engine_lock});
    Ok(hash_bytes(
        &serde_json::to_vec(&projected).map_err(|e| e.to_string())?,
    ))
}
pub fn verify_pins(root: &Path, files: &BTreeMap<String, String>) -> Result<(), String> {
    for (relative, expected) in files {
        if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("Invalid content pin: {relative}"));
        }
        let path = resolve_relative(root, relative)?;
        if !hash_file(&path)?.eq_ignore_ascii_case(expected) {
            return Err(format!("Package content differs: {relative}"));
        }
    }
    Ok(())
}
fn inspect_full_sources(
    root: &Path,
    manifest: &PackageManifest,
    document: &GraphDocument,
) -> SourceStatus {
    let mut status = SourceStatus {
        root: Some(root.into()),
        ..Default::default()
    };
    let mut blocking = vec![];
    for required in NATIVE_FILES
        .iter()
        .chain(module_engine_player::ANIMATION_EXTENSION_SOURCE_FILES)
    {
        if !manifest.files.contains_key(*required) {
            blocking.push(format!("Source inventory omits {required}"));
        }
    }
    for (relative, expected) in &manifest.files {
        if !native_source_path(relative) {
            continue;
        }
        match resolve_relative(root, relative).and_then(|path| hash_file(&path)) {
            Ok(actual)
                if expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                if !actual.eq_ignore_ascii_case(expected) {
                    status.modified.push(relative.clone());
                }
            }
            Ok(_) => blocking.push(format!("Invalid source baseline hash {relative}")),
            Err(error) => blocking.push(error),
        }
    }
    fn visit(graph: &Graph, ids: &mut BTreeSet<String>) {
        for n in &graph.nodes {
            ids.insert(n.module.clone());
            if let Some(g) = &n.subgraph {
                visit(g, ids);
            }
        }
    }
    let mut ids = module_engine_core::effective_modules(document);
    visit(&document.root, &mut ids);
    for id in ids {
        if !manifest.module_sources.get(&id).is_some_and(|paths| {
            !paths.is_empty()
                && paths.iter().all(|p| {
                    manifest.files.contains_key(p)
                        && native_source_path(p)
                        && normalize_relative(p).is_ok()
                })
        }) {
            blocking.push(format!("Active module source inventory missing: {id}"));
        }
    }
    if !fs::read_to_string(root.join("Cargo.toml")).is_ok_and(|text| {
        crate::project::matching_workspace_version(&text, env!("CARGO_PKG_VERSION"))
    }) {
        blocking.push("Source workspace version does not match executable".into());
    }
    status.available = blocking.is_empty();
    status.diagnostics.extend(blocking);
    for relative in manifest.backend_files.keys() {
        if !root.join(relative).is_file() {
            status
                .diagnostics
                .push(format!("Optional package/tool file missing: {relative}"));
        }
    }
    status
}

/// Refresh an explicit baseline after source editing/export. This never enables
/// a partial SDK: the native required inventory is checked before writing.
pub fn write_full_manifest(
    root: &Path,
    document: &GraphDocument,
) -> Result<PackageManifest, String> {
    module_engine_core::validate_native_only_document(document)?;
    let mut files = BTreeMap::new();
    for name in ["Cargo.toml", "Cargo.lock", "engine-sdk.json"] {
        files.insert(name.into(), hash_file(&root.join(name))?);
    }
    for name in ["crates", "assets/gpu", "assets/engine-contracts"] {
        inventory_tree(root, &root.join(name), &mut files)?;
    }
    files.retain(|p, _| native_source_path(p));
    for source in document.shader_sources.values() {
        for path in collect_hlsl_source_dependencies(root, "__inline__.hlsl", source)? {
            files.insert(path.clone(), hash_file(&root.join(path))?);
        }
    }
    let mut backend_files = BTreeMap::new();
    for name in [
        "README.md",
        "README.ru.md",
        "AGENTS.md",
        ".agents/skills/moduleengine-debug/SKILL.md",
        ".codex/config.toml",
        "LICENSE-MIT",
        "LICENSE-APACHE",
        "THIRD-PARTY-LICENSES.txt",
        "toolchain-manifest.json",
        "run.ps1",
        "run.sh",
        "verify.ps1",
        "verify.sh",
    ] {
        if root.join(name).is_file() {
            backend_files.insert(name.into(), hash_file(&root.join(name))?);
        }
    }
    for name in [
        "docs",
        "examples",
        "players",
        "scripts",
        "site",
        "tools/dxc",
        "assets/models",
    ] {
        inventory_tree(root, &root.join(name), &mut backend_files)?;
    }
    let sources = files
        .keys()
        .filter(|p| p.starts_with("crates/") && (p.ends_with(".rs") || p.ends_with("Cargo.toml")))
        .cloned()
        .collect::<Vec<_>>();
    let mut ids = module_engine_core::effective_modules(document);
    let modules = crate::host::registry_at(root)?;
    for descriptor in modules.descriptors() {
        ids.insert(descriptor.id.clone());
    }
    let module_sources = ids.into_iter().map(|id| (id, sources.clone())).collect();
    let manifest = PackageManifest {
        schema_version: 1,
        engine_version: env!("CARGO_PKG_VERSION").into(),
        profile: DistributionProfile::Full,
        files,
        module_sources,
        blueprint_hash: None,
        backend_files,
    };
    let status = inspect_full_sources(root, &manifest, document);
    if !status.available {
        return Err(format!(
            "Cannot seal incomplete source package: {}",
            status.diagnostics.join("; ")
        ));
    }
    save_manifest(root, &manifest)?;
    Ok(manifest)
}
pub fn write_team_manifest(
    root: &Path,
    document: &GraphDocument,
) -> Result<PackageManifest, String> {
    module_engine_core::validate_native_only_document(document)?;
    if !document.engine.initialized {
        return Err("Team package requires initialized Engine policy".into());
    }
    let mut backend_files = BTreeMap::new();
    let modules = crate::host::composition_at(root)?.modules;
    let mut directories = BTreeSet::from(["assets/gpu", "players"]);
    directories.extend(
        crate::runtime_delivery::team_tools(document, &modules)
            .into_iter()
            .map(|tool| tool.directory),
    );
    for name in directories {
        inventory_tree(root, &root.join(name), &mut backend_files)?;
    }
    for source in document.shader_sources.values() {
        for path in collect_hlsl_source_dependencies(root, "__inline__.hlsl", source)? {
            backend_files.insert(path.clone(), hash_file(&root.join(path))?);
        }
    }
    for name in [EDITOR_EXECUTABLE, "toolchain-manifest.json"]
        .into_iter()
        .chain(TEAM_SUPPORT)
    {
        if !root.join(name).is_file() {
            return Err(format!("Team package missing {name}"));
        }
        backend_files.insert(name.into(), hash_file(&root.join(name))?);
    }
    let manifest = PackageManifest {
        schema_version: 1,
        engine_version: env!("CARGO_PKG_VERSION").into(),
        profile: DistributionProfile::Team,
        files: BTreeMap::new(),
        module_sources: BTreeMap::new(),
        blueprint_hash: Some(blueprint_hash(document, &modules)?),
        backend_files,
    };
    verify_team_backend(root, &manifest, document)?;
    save_manifest(root, &manifest)?;
    Ok(manifest)
}
pub fn read_manifest(root: &Path) -> Result<PackageManifest, String> {
    serde_json::from_slice(&fs::read(root.join(MANIFEST_NAME)).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}
fn save_manifest(root: &Path, manifest: &PackageManifest) -> Result<(), String> {
    use std::io::Write;
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    );
    let path = root.join(MANIFEST_NAME);
    let temporary = root.join(format!("{MANIFEST_NAME}.tmp-{nonce}"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    if path.exists() {
        fs::copy(&path, root.join(format!("{MANIFEST_NAME}.backup-{nonce}")))
            .map_err(|e| e.to_string())?;
    }
    fs::rename(&temporary, &path)
        .map_err(|e| format!("{e}; metadata retained at {}", temporary.display()))
}
fn inventory_tree(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_symlink() {
            return Err(format!(
                "Package inventory rejects symlinks: {}",
                path.display()
            ));
        }
        let name = entry.file_name();
        if name == ".work"
            || name == "target"
            || name == ".git"
            || name == ".user"
            || name == ".tools"
        {
            continue;
        }
        if kind.is_dir() {
            inventory_tree(root, &path, files)?;
        } else if kind.is_file() {
            let relative = normalize_relative(
                &path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy(),
            )?;
            files.insert(relative, hash_file(&path)?);
        }
    }
    Ok(())
}

include!(concat!(env!("OUT_DIR"), "/native-delivery.rs"));

fn native_source_path(path: &str) -> bool {
    matches!(
        path,
        "Cargo.toml"
            | "Cargo.lock"
            | "engine-sdk.json"
            | "assets/engine-contracts/v0.4.0.json"
            | "crates/editor/assets/editor.ico"
            | "crates/editor/src/material_khronos_sha256.txt"
    ) || (path.starts_with("crates/") && (path.ends_with(".rs") || path.ends_with("Cargo.toml")))
        || (path.starts_with("crates/vendor/egui-ash-renderer/")
            && (path.ends_with(".spv")
                || path.ends_with(".frag")
                || path.ends_with(".vert")
                || path.ends_with("/LICENSE")))
        || matches!(
            path,
            "crates/vendor/rfd/LICENSE"
                | "crates/vendor/rfd/PATCH.md"
                | "crates/vendor/rfd/src/backend/wasm/style.css"
                | "crates/vendor/rfd/src/backend/xdg_desktop_portal/window_identifier/LICENSE"
        )
        || path.ends_with(".hlsl")
        || path.ends_with(".hlsli")
        || (path.starts_with("assets/gpu/passes/") && NATIVE_FILES.binary_search(&path).is_ok())
}
fn check_manifest_version(m: &PackageManifest) -> Result<(), String> {
    if m.schema_version != 1 || m.engine_version != env!("CARGO_PKG_VERSION") {
        return Err(format!(
            "Package version '{}' does not match executable {}",
            m.engine_version,
            env!("CARGO_PKG_VERSION")
        ));
    }
    Ok(())
}
fn team_backend_requirements(
    document: &GraphDocument,
    root: &Path,
) -> Result<Vec<&'static str>, String> {
    let modules = crate::host::composition_at(root)?.modules;
    let mut files = vec![EDITOR_EXECUTABLE, "toolchain-manifest.json"];
    let required = crate::runtime_delivery::team_tools(document, &modules)
        .into_iter()
        .flat_map(|tool| tool.required_files.iter().copied())
        .collect::<BTreeSet<_>>();
    files.extend(required);
    Ok(files)
}

fn verify_team_backend(
    root: &Path,
    m: &PackageManifest,
    document: &GraphDocument,
) -> Result<(), String> {
    // Previously shipped packages have no support pins. Never accept a
    // partial inventory when the package declares the new support set.
    if TEAM_SUPPORT
        .iter()
        .any(|file| m.backend_files.contains_key(*file))
    {
        for file in TEAM_SUPPORT {
            if !m.backend_files.contains_key(file) {
                return Err(format!("Team support inventory missing {file}"));
            }
        }
    }
    for file in team_backend_requirements(document, root)? {
        if !m.backend_files.contains_key(file) {
            return Err(format!("Team backend inventory missing {file}"));
        }
    }
    for file in NATIVE_FILES.iter().filter(|p| p.starts_with("assets/gpu/")) {
        if !m.backend_files.contains_key(*file) {
            return Err(format!("Team backend inventory missing {file}"));
        }
    }
    if m.blueprint_hash.is_none() {
        return Err("Team engine blueprint reference is missing".into());
    }
    verify_pins(root, &m.backend_files)
}

#[cfg(test)]
pub(crate) fn copy_native_fixture(root: &Path) {
    let original = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    // The isolated Editor validates the native composition against copied sources.
    for relative in NATIVE_FILES
        .iter()
        .chain(module_engine_player::ANIMATION_EXTENSION_SOURCE_FILES)
        .copied()
    {
        let p = root.join(relative);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::copy(original.join(relative), p).unwrap();
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    use module_engine_core::WorldKind;
    use std::sync::atomic::{AtomicU64, Ordering};
    fn fixture() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let p = std::env::temp_dir().join(format!(
            "ModuleEngine delivery {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn cleanup(p: &Path) {
        let p = p.canonicalize().unwrap();
        let t = std::env::temp_dir().canonicalize().unwrap();
        assert!(p.starts_with(&t) && p != t);
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn windows_binding_recognition_accepts_only_absolute_drive_paths() {
        for (path, expected) in [
            (r"E:\ModuleEngine", r"E:\ModuleEngine"),
            ("e:/Module Engine", "e:/Module Engine"),
            (r"\\?\E:\ModuleEngine", r"E:\ModuleEngine"),
        ] {
            assert_eq!(windows_drive_absolute(Path::new(path)), Some(expected));
        }
        for path in [
            "E:relative",
            "/mnt/e/ModuleEngine",
            r"\\server\share",
            r"\\?\UNC\server\share",
            r"\\.\PhysicalDrive0",
            r"\\?\E:relative",
            "ab:/ModuleEngine",
            "1:/ModuleEngine",
            "é:/ModuleEngine",
        ] {
            assert_eq!(windows_drive_absolute(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn foreign_binding_resolution_changes_only_the_in_memory_locator() {
        let binding = ProjectEngineBinding {
            schema_version: 1,
            engine_version: env!("CARGO_PKG_VERSION").into(),
            package_root: PathBuf::from(r"\\?\E:\ModuleEngine"),
            profile: DistributionProfile::Team,
            blueprint_hash: Some("a".repeat(64)),
        };
        let original = serde_json::to_vec(&binding).unwrap();
        let expected = std::env::temp_dir().join("same installed engine");
        let resolved = resolve_foreign_binding_root(binding.clone(), |windows| {
            assert_eq!(windows, r"E:\ModuleEngine");
            Ok(expected.clone())
        })
        .unwrap();
        assert_eq!(resolved.package_root, expected);
        let mut before = serde_json::to_value(&binding).unwrap();
        let mut after = serde_json::to_value(&resolved).unwrap();
        before.as_object_mut().unwrap().remove("package_root");
        after.as_object_mut().unwrap().remove("package_root");
        assert_eq!(
            before, after,
            "profile, SDK/version and frozen policy must not change"
        );
        assert_eq!(serde_json::to_vec(&binding).unwrap(), original);
        assert!(
            resolve_foreign_binding_root(binding.clone(), |_| Ok(PathBuf::from("relative")))
                .unwrap_err()
                .contains("non-absolute")
        );
        assert_eq!(
            resolve_foreign_binding_root(binding.clone(), |_| Err("converter unavailable".into()))
                .unwrap_err(),
            "converter unavailable"
        );
        assert_eq!(serde_json::to_vec(&binding).unwrap(), original);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wslpath_output_requires_one_absolute_utf8_path() {
        assert_eq!(
            parse_wslpath_output(b"/mnt/e/Module Engine\n").unwrap(),
            PathBuf::from("/mnt/e/Module Engine")
        );
        assert_eq!(
            parse_wslpath_output(b"/mnt/e/trailing space \r\n").unwrap(),
            PathBuf::from("/mnt/e/trailing space ")
        );
        for invalid in [
            b"".as_slice(),
            b"relative\n".as_slice(),
            b"E:\\ModuleEngine\n".as_slice(),
            b"/one\n/two\n".as_slice(),
            b"/one\n\n".as_slice(),
            b"/one\0\n".as_slice(),
            b"/one\xff\n".as_slice(),
        ] {
            assert!(parse_wslpath_output(invalid).is_err(), "{invalid:?}");
        }
    }
    #[test]
    fn team_backend_uses_native_tools_only_for_a_connected_vulkan_renderer() {
        let mut doc = crate::host::settings_demo_document(WorldKind::Ecs);
        let required = team_backend_requirements(&doc, Path::new(".")).unwrap();
        assert!(required.contains(&EDITOR_EXECUTABLE));
        #[cfg(windows)]
        assert!(required.contains(&"tools/dxc/dxc.exe"));
        #[cfg(target_os = "linux")]
        {
            assert!(required.contains(&"tools/dxc/bin/dxc"));
            assert!(required.contains(&"tools/dxc/lib/libdxcompiler.so"));
            assert!(
                !required
                    .iter()
                    .any(|file| file.ends_with(".exe") || file.ends_with(".dll"))
            );
        }
        // A neutral/headless Team does not acquire an unused compiler service.
        doc.root.edges.clear();
        let required = team_backend_requirements(&doc, Path::new(".")).unwrap();
        assert_eq!(required, vec![EDITOR_EXECUTABLE, "toolchain-manifest.json"]);
    }
    #[test]
    fn full_sources_are_complete_versioned_and_editable_independent_of_tools() {
        let root = fixture();
        copy_native_fixture(&root);
        let doc = crate::host::settings_demo_document(WorldKind::Objects);
        let m = write_full_manifest(&root, &doc).unwrap();
        assert!(inspect_full_sources(&root, &m, &doc).available);
        if cfg!(feature = "rapier-physics") {
            assert!(
                m.module_sources["physics.rapier"]
                    .iter()
                    .any(|path| path == "crates/physics-rapier/src/simulation.rs")
            );
        } else {
            assert!(!m.module_sources.contains_key("physics.rapier"));
        }
        let full = detect(
            &root.join("project.json"),
            &doc,
            Some(DistributionProfile::Full),
        )
        .unwrap();
        assert!(full.can_author_engine(), "{:?}", full.source_status);
        assert_eq!(full.native_root().unwrap(), root);
        let mapped_sources = m.files.keys().filter(|path| {
            path.starts_with("crates/") && (path.ends_with(".rs") || path.ends_with("Cargo.toml"))
        });
        assert!(!m.module_sources.is_empty());
        assert!(
            m.module_sources
                .values()
                .all(|paths| paths.iter().eq(mapped_sources.clone()))
        );
        for required in [
            "assets/gpu/passes/fxaa.json",
            "crates/engine-content/src/animation.rs",
            "crates/jobs/src/jobs.rs",
            "crates/editor/src/native_build.rs",
            "crates/editor/tests/verification_cli.rs",
            "crates/project-g1/examples/first_seed_fixture.rs",
        ] {
            assert_eq!(m.files[required], hash_file(&root.join(required)).unwrap());
            let mut omitted = m.clone();
            omitted.files.remove(required);
            let status = inspect_full_sources(&root, &omitted, &doc);
            assert!(!status.available, "omitted required source: {required}");
            let diagnostic = format!("Source inventory omits {required}");
            assert!(
                status
                    .diagnostics
                    .iter()
                    .any(|line| line.contains(&diagnostic))
            );
        }
        let icon = "crates/editor/assets/editor.ico";
        assert!(m.files.contains_key(icon));
        assert!(!native_source_path("crates/editor/assets/unrelated.ico"));
        assert!(!native_source_path(
            "assets/gpu/passes/custom/1.0.0/pass.json"
        ));
        let icon_bytes = fs::read(root.join(icon)).unwrap();
        fs::remove_file(root.join(icon)).unwrap();
        assert!(!inspect_full_sources(&root, &m, &doc).available);
        fs::write(root.join(icon), icon_bytes).unwrap();
        let mut omitted = m.clone();
        omitted.files.remove(icon);
        assert!(!inspect_full_sources(&root, &omitted, &doc).available);
        // Actual Rust source remains editable after sealing.
        let p = root.join("crates/editor/src/host.rs");
        let original = fs::read(&p).unwrap();
        let mut changed = original.clone();
        changed.extend_from_slice(b"\n// legitimate edit\n");
        fs::write(&p, &changed).unwrap();
        let status = inspect_full_sources(&root, &m, &doc);
        assert!(status.available);
        assert!(
            status
                .modified
                .iter()
                .any(|x| x == "crates/editor/src/host.rs")
        );
        assert!(!root.join("tools/dxc/dxc.exe").exists());
        assert!(
            status.available,
            "Missing compiler must not disable source authoring"
        );
        fs::remove_file(&p).unwrap();
        assert!(!inspect_full_sources(&root, &m, &doc).available);
        fs::write(&p, &original).unwrap();
        let stock = "assets/gpu/passes/fxaa.json";
        let path = root.join(stock);
        let original = fs::read(&path).unwrap();
        let mut changed = original.clone();
        changed.push(b'\n');
        fs::write(&path, changed).unwrap();
        let status = inspect_full_sources(&root, &m, &doc);
        assert!(status.available);
        assert!(status.modified.iter().any(|path| path == stock));
        fs::write(path, original).unwrap();
        for required in [
            "crates/editor/src/source_modules.rs",
            "crates/editor/src/engine_overview.rs",
            "crates/editor/src/render_settings_ui.rs",
            "crates/editor/src/render_settings_verification.rs",
            "crates/gameplay-arpg/src/feedback.rs",
            "crates/engine-core/src/render_scene_update.rs",
            "crates/engine-core/src/skin_pose.rs",
            "crates/engine-core/src/player_settings.rs",
            "crates/game-host/src/player_settings.rs",
            "crates/player/src/player_ui.rs",
            "crates/player/src/settings_check.rs",
            "crates/editor/src/editor_ui.rs",
            "crates/editor/src/inspector_drafts.rs",
            "crates/editor/src/node_drafts.rs",
            "crates/editor/src/scene_sources.rs",
            "crates/editor/src/hierarchy_ui.rs",
            "crates/editor/src/workspaces.rs",
            "crates/editor/src/native_windows.rs",
            "crates/editor/src/post_effect_packages.rs",
            "crates/editor/src/post_effect_milestone.rs",
            "crates/editor/src/post_effect_verification.rs",
            "crates/vendor/rfd/src/file_dialog.rs",
            "crates/vendor/rfd/src/backend/linux/zenity.rs",
            "crates/vendor/rfd/src/backend/xdg_desktop_portal/window_identifier/LICENSE",
            "crates/project-tools/src/scene_files.rs",
            "crates/engine-core/src/component_schema.rs",
            "crates/engine-core/builtin_contracts.rs",
            "crates/engine-core/src/module_manifest.rs",
            "crates/engine-core/src/physics.rs",
            "crates/physics-rapier/Cargo.toml",
            "crates/engine-core/src/composition.rs",
            "crates/engine-core/src/capabilities.rs",
            "crates/player/src/capabilities.rs",
            "crates/engine-core/src/presentation.rs",
            "crates/game-host/src/presentation_tests.rs",
            "crates/game-host/src/game_wait.rs",
            "crates/player/src/gpu_presentation.rs",
            "crates/player/examples/gpu_presentation_check.rs",
            "crates/render-vulkan/src/presentation.rs",
            "crates/render-vulkan/src/retirement.rs",
        ] {
            let mut incomplete = m.clone();
            incomplete.files.remove(required);
            assert!(
                !inspect_full_sources(&root, &incomplete, &doc).available,
                "required source contract omitted: {required}"
            );
        }
        let mut missing_module = m.clone();
        missing_module.module_sources.remove("game.motion");
        assert!(!inspect_full_sources(&root, &missing_module, &doc).available);
        let cargo = root.join("Cargo.toml");
        let original = fs::read_to_string(&cargo).unwrap();
        fs::write(
            cargo,
            original.replace(
                &format!("version = \"{}\"", env!("CARGO_PKG_VERSION")),
                "version = \"9.9.9\"",
            ),
        )
        .unwrap();
        assert!(!inspect_full_sources(&root, &m, &doc).available);
        cleanup(&root);
    }
    #[test]
    fn team_blueprint_allows_gameplay_and_cosmetics_but_locks_architecture() {
        let doc = crate::host::settings_demo_document(WorldKind::Objects);
        let modules = crate::host::registry().unwrap();
        let dist = Distribution {
            profile: DistributionProfile::Team,
            package_root: fixture(),
            source_status: SourceStatus::default(),
            diagnostics: vec![],
            manifest: None,
            frozen_hash: blueprint_hash(&doc, &modules).unwrap(),
        };
        // No marker must produce a diagnostic rather than panic/native fallback.
        assert!(dist.native_root().unwrap_err().contains("metadata"));
        let mut edit = doc.clone();
        edit.root.nodes[0].position = [999., 999.];
        dist.validate_project_document(&edit, &doc).unwrap();
        edit.root.nodes[0].params = serde_json::json!({"unexpected":true});
        assert!(dist.validate_document(&edit).is_err());
        let mut edit = doc.clone();
        edit.root.nodes[0].module = "world.ecs".into();
        assert!(dist.validate_document(&edit).is_err());
        let mut edit = doc.clone();
        edit.engine.initialized = false;
        assert!(dist.validate_document(&edit).is_err());
        let mut edit = doc.clone();
        module_engine_core::detach_component(
            &mut edit,
            &crate::host::registry().unwrap(),
            1,
            "game.motion",
        )
        .unwrap();
        dist.validate_document(&edit).unwrap();
        assert_eq!(
            module_engine_core::prepare_team_document(&edit)
                .properties
                .inactive,
            Default::default()
        );
        cleanup(&dist.package_root);
    }
    #[test]
    fn external_project_binding_uses_checked_package_and_never_grants_missing_sources() {
        let package = fixture();
        let project = fixture();
        copy_native_fixture(&package);
        let doc = crate::host::settings_demo_document(WorldKind::Objects);
        write_full_manifest(&package, &doc).unwrap();
        let distribution = detect(&package.join("project.json"), &doc, None).unwrap();
        let path = project.join("project.json");
        let binding = ProjectEngineBinding::from_distribution(&distribution).unwrap();
        fs::write(
            project_binding_path(&path).unwrap(),
            serde_json::to_vec_pretty(&binding).unwrap(),
        )
        .unwrap();
        let bound = detect(&path, &doc, None).unwrap();
        assert_eq!(
            bound.package_root.canonicalize().unwrap(),
            package.canonicalize().unwrap()
        );
        assert!(bound.can_author_engine());
        fs::remove_file(package.join("crates/editor/src/host.rs")).unwrap();
        let damaged = detect(&path, &doc, None).unwrap();
        assert!(!damaged.can_author_engine());
        assert!(
            damaged.native_root().is_err(),
            "Binding cannot borrow the current directory's Full source"
        );
        fs::remove_file(package.join(MANIFEST_NAME)).unwrap();
        assert!(
            detect(&path, &doc, None)
                .unwrap_err()
                .contains("unavailable")
        );
        // Sidecar applies to its own JSON, without changing an original sibling.
        assert!(detect(&project.join("original.json"), &doc, None).is_ok());
        cleanup(&project);
        cleanup(&package);
    }
    #[test]
    fn bound_team_package_keeps_manifest_blueprint_even_if_sidecar_is_edited() {
        let package = fixture();
        let project = fixture();
        let doc = crate::host::settings_demo_document(WorldKind::Objects);
        let modules = crate::host::registry().unwrap();
        let mut backend_files = BTreeMap::new();
        let mandatory = team_backend_requirements(&doc, &package).unwrap();
        for relative in mandatory.into_iter().chain(
            NATIVE_FILES
                .iter()
                .copied()
                .filter(|p| p.starts_with("assets/gpu/")),
        ) {
            let path = package.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"verified backend fixture").unwrap();
            backend_files.insert(relative.into(), hash_file(&path).unwrap());
        }
        save_manifest(
            &package,
            &PackageManifest {
                schema_version: 1,
                engine_version: env!("CARGO_PKG_VERSION").into(),
                profile: DistributionProfile::Team,
                files: BTreeMap::new(),
                module_sources: BTreeMap::new(),
                blueprint_hash: Some(blueprint_hash(&doc, &modules).unwrap()),
                backend_files,
            },
        )
        .unwrap();
        let dist = detect(&package.join("project.json"), &doc, None).unwrap();
        let path = project.join("project.json");
        let sidecar = project_binding_path(&path).unwrap();
        let mut binding = ProjectEngineBinding::from_distribution(&dist).unwrap();
        fs::write(&sidecar, serde_json::to_vec(&binding).unwrap()).unwrap();
        assert_eq!(
            detect(&path, &doc, None).unwrap().profile,
            DistributionProfile::Team
        );
        assert!(detect(&path, &doc, Some(DistributionProfile::Full)).is_err());
        let mut illegal = doc.clone();
        illegal.root.nodes[0].module = "world.ecs".into();
        binding.blueprint_hash = Some(blueprint_hash(&illegal, &modules).unwrap());
        fs::write(&sidecar, serde_json::to_vec(&binding).unwrap()).unwrap();
        assert!(
            detect(&path, &illegal, None)
                .unwrap_err()
                .contains("frozen")
        );
        binding.profile = DistributionProfile::Full;
        fs::write(&sidecar, serde_json::to_vec(&binding).unwrap()).unwrap();
        assert!(detect(&path, &doc, None).unwrap_err().contains("promote"));
        let mut inventory = read_manifest(&package).unwrap();
        for name in TEAM_SUPPORT {
            let dst = package.join(name);
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::write(&dst, name).unwrap();
            inventory
                .backend_files
                .insert(name.into(), hash_file(&dst).unwrap());
        }
        verify_team_backend(&package, &inventory, &doc).unwrap();
        fs::write(package.join(TEAM_SUPPORT[0]), b"modified").unwrap();
        assert!(
            verify_team_backend(&package, &inventory, &doc)
                .unwrap_err()
                .contains("differs")
        );
        inventory.backend_files.remove(TEAM_SUPPORT[0]);
        assert!(
            verify_team_backend(&package, &inventory, &doc)
                .unwrap_err()
                .contains("inventory missing")
        );

        cleanup(&project);
        cleanup(&package);
    }
}
