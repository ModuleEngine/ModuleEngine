//! Full Editor installation and in-place replacement of an HDR color pass.
#[cfg(feature = "verification")]
use super::active_vulkan_node;
use super::{Editor, egui, gpu_node_manifest, registered_pass_renderer, unused_source_id};
use module_engine_core::{
    ContractRef, DeliverySourceKind, Graph, GraphDocument, ModuleCost, ModuleImplementation,
    ModuleManifest, ModuleRegistry, Node,
};
use module_engine_project::{
    EngineProfile, POST_EFFECT_PACKAGE_BINDING, PostEffectPackageId as PackageId,
    collect_hlsl_source_dependencies, hash_bytes, resolve_relative,
};
use module_engine_vulkan::{PassManifest, ResourceSpec, VulkanRenderer, custom_compute_manifest};
use serde::Deserialize;
use serde_json::json;
use std::{fs, io::Read, path::Path};

const PACKAGES: &str = "assets/gpu/passes";
pub(super) const ABI: &str = "render.post_effect@1";

pub(super) type PackageCatalog = Vec<(PackageId, Result<(), String>)>;

#[cfg(feature = "verification")]
#[path = "post_effect_milestone.rs"]
pub(crate) mod verification;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Metadata {
    id: String,
    version: String,
    owner: String,
    abi: String,
    manifest: PassManifest,
}

fn read_text(root: &Path, path: &str, limit: u64) -> Result<String, String> {
    let path = resolve_relative(root, path)?;
    let mut text = String::new();
    fs::File::open(&path)
        .and_then(|file| file.take(limit + 1).read_to_string(&mut text))
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if text.len() as u64 > limit {
        return Err(format!("{} exceeds {limit} bytes", path.display()));
    }
    Ok(text)
}

fn folder_names(path: &Path) -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let mut folders = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Ok(name) = entry.file_name().into_string()
        {
            folders.push(name);
        }
    }
    Ok(folders)
}

fn discover(root: &Path) -> Result<Vec<PackageId>, String> {
    let packages = root.join(PACKAGES);
    let mut choices = Vec::new();
    for id in folder_names(&packages)? {
        for version in folder_names(&packages.join(&id))? {
            let key = PackageId {
                id: id.clone(),
                version,
            };
            if key.is_valid()
                && packages
                    .join(&id)
                    .join(&key.version)
                    .join("pass.json")
                    .is_file()
            {
                choices.push(key);
            }
        }
    }
    choices.sort();
    Ok(choices)
}

fn load(root: &Path, key: &PackageId) -> Result<(PassManifest, String), String> {
    if !key.is_valid() {
        return Err("Invalid post-effect package ID or version".into());
    }
    let folder = format!("{PACKAGES}/{}/{}", key.id, key.version);
    let text = read_text(root, &format!("{folder}/pass.json"), 64 * 1024)?;
    let metadata: Metadata =
        serde_json::from_str(&text).map_err(|error| format!("{folder}/pass.json: {error}"))?;
    if metadata.id != key.id || metadata.version != key.version {
        return Err(format!(
            "{folder}/pass.json: id and version must match the folder"
        ));
    }
    let declared: ContractRef = metadata
        .abi
        .parse()
        .map_err(|error| format!("{folder}/pass.json: Input 'color': {error}"))?;
    let mut module = ModuleManifest::new(
        &metadata.id,
        &metadata.version,
        &metadata.owner,
        declared.clone(),
        ModuleImplementation::Data,
    );
    module.cost = ModuleCost::Hot;
    module.provides.push(declared.clone());
    module.requires.push(declared);
    module.settings.clone_from(&metadata.manifest.parameters);
    module.assets.push("hlsl".into());
    module.export.authored_source = Some(DeliverySourceKind::Hlsl);
    let active_color: ContractRef = ABI.parse().expect("post-effect ABI constant");
    module
        .validate()
        .and_then(|()| module.check_requirements("color", &[active_color]))
        .map_err(|error| format!("{folder}/pass.json: {error}"))?;
    let source = read_text(root, &format!("{folder}/effect.hlsl"), 512 * 1024)?;
    if !collect_hlsl_source_dependencies(root, &format!("{folder}/effect.hlsl"), &source)?
        .is_empty()
    {
        return Err(format!("{folder}/effect.hlsl must be self-contained"));
    }
    Ok((metadata.manifest, source))
}

fn describe(port: &ResourceSpec) -> String {
    format!(
        "{} / {} / {} / {} / {} sample(s)",
        port.semantic, port.format, port.access, port.extent, port.samples
    )
}

fn check_ports(
    direction: &str,
    expected: &[ResourceSpec],
    actual: &[ResourceSpec],
) -> Result<(), String> {
    for port in expected {
        let provided = actual.iter().find(|other| other.name == port.name);
        if provided != Some(port) {
            let got = provided.map_or_else(|| "missing".into(), describe);
            return Err(format!(
                "{direction} '{}' expects {}; package declares {got}",
                port.name,
                describe(port)
            ));
        }
    }
    if expected.len() != actual.len() {
        return Err(format!("Expected {} {direction} port(s)", expected.len()));
    }
    Ok(())
}

pub(super) fn validate_bound_ports(
    document: &GraphDocument,
    registry: &ModuleRegistry,
) -> Result<(), String> {
    let Some(graph) = registered_pass_renderer(document, registry)
        .and_then(|renderer| renderer.subgraph.as_deref())
    else {
        return Ok(());
    };
    for node in &graph.nodes {
        if node.module == "gpu.custom" && node.params.get(POST_EFFECT_PACKAGE_BINDING).is_some() {
            let manifest = gpu_node_manifest(node, registry).ok_or_else(|| {
                format!(
                    "Pass '{}': Input 'color' requires a valid post-effect manifest",
                    node.id
                )
            })?;
            check_contract(&manifest).map_err(|error| format!("Pass '{}': {error}", node.id))?;
        }
    }
    Ok(())
}

fn check_contract(manifest: &PassManifest) -> Result<(), String> {
    let expected = custom_compute_manifest();
    check_ports("Input", &expected.inputs, &manifest.inputs)?;
    check_ports("Output", &expected.outputs, &manifest.outputs)?;
    if manifest.stage != "compute" || manifest.parameters != expected.parameters {
        return Err(format!(
            "{ABI} requires a compute pass with the scalar parameter 'gain'"
        ));
    }
    Ok(())
}

pub(super) fn is_replaceable(node: &Node, registry: &ModuleRegistry) -> bool {
    node.module == "gpu.custom"
        && gpu_node_manifest(node, registry)
            .is_some_and(|manifest| check_contract(&manifest).is_ok())
}

pub(super) fn catalog(root: &Path) -> Result<PackageCatalog, String> {
    Ok(discover(root)?
        .into_iter()
        .map(|key| {
            let compatibility =
                load(root, &key).and_then(|(manifest, _)| check_contract(&manifest));
            (key, compatibility)
        })
        .collect())
}

pub(super) fn binding(node: &Node) -> Option<PackageId> {
    serde_json::from_value(node.params.get(POST_EFFECT_PACKAGE_BINDING)?.clone()).ok()
}

pub(super) fn bound_source(graph: &Graph, source: &str) -> bool {
    graph.nodes.iter().any(|node| {
        (binding(node).is_some() && node.params["source_id"].as_str() == Some(source))
            || node
                .subgraph
                .as_deref()
                .is_some_and(|graph| bound_source(graph, source))
    })
}

impl Editor {
    fn post_effect_scope(&self) -> bool {
        registered_pass_renderer(&self.document, &self.registry)
            .and_then(|renderer| renderer.subgraph.as_deref())
            .is_some_and(|graph| std::ptr::eq(graph, self.graph()))
    }

    pub(super) fn post_effect_package_controls(&mut self, ui: &mut egui::Ui, node: &Node) {
        if !self.post_effect_scope() || !is_replaceable(node, &self.registry) {
            return;
        }
        let selected = binding(node);
        let stopped = !self.playing && !self.game_workbench.is_play_session();
        ui.label("Post effect package");
        let choice = ui
            .add_enabled_ui(stopped, |ui| {
                egui::ComboBox::from_id_salt(("post-effect-package", &node.id))
                    .selected_text(
                        selected
                            .as_ref()
                            .map_or_else(|| "Inline HLSL".into(), ToString::to_string),
                    )
                    .show_ui(ui, |ui| match discover(&self.project_asset_root()) {
                        Ok(choices) if choices.is_empty() => {
                            ui.label("Copy a pass folder to assets/gpu/passes/<id>/<version>.");
                            None
                        }
                        Ok(choices) => choices.into_iter().find(|key| {
                            let current = selected.as_ref() == Some(key);
                            ui.selectable_label(current, key.to_string()).clicked() && !current
                        }),
                        Err(error) => {
                            ui.colored_label(super::Color32::LIGHT_RED, error);
                            None
                        }
                    })
                    .inner
                    .flatten()
            })
            .inner;
        if !stopped {
            ui.label("Stop Play to replace the post effect.");
        }
        if let Some(choice) = choice {
            ui.close();
            if let Err(error) = self.replace_post_effect_package(&node.id, &choice) {
                self.status = format!("Post effect {choice}: {error}");
            }
        }
    }

    pub(crate) fn replace_post_effect_package(
        &mut self,
        id: &str,
        key: &PackageId,
    ) -> Result<(), String> {
        if !self.can_author_engine() {
            return Err(
                "Replacing a post effect requires Full with verified Engine sources".into(),
            );
        }
        if self.playing || self.game_workbench.is_play_session() {
            return Err("Stop Play before replacing the post effect".into());
        }
        if self.json_dirty
            || self.game_workbench.has_graph_draft()
            || self.scene_gesture_before.is_some()
        {
            return Err("Resolve active authoring drafts before replacing the post effect".into());
        }
        self.require_resolved_module_tools("replacing the post effect")?;
        if !self.post_effect_scope() {
            return Err("Open the active render graph to replace a post effect".into());
        }
        let current = self
            .graph()
            .nodes
            .iter()
            .find(|node| node.id == id && node.module == "gpu.custom")
            .ok_or("Select a custom post-effect pass")?;
        check_contract(
            &gpu_node_manifest(current, &self.registry)
                .ok_or("The current GPU pass has no valid manifest")?,
        )?;
        if binding(current).as_ref() == Some(key) {
            return Ok(());
        }
        let (manifest, source) = load(&self.project_asset_root(), key)?;
        check_contract(&manifest)?;

        let mut candidate = self.document.clone();
        let source_key = format!("post_effect_{}", hash_bytes(source.as_bytes()));
        let source_id = if candidate.shader_sources.get(&source_key) == Some(&source) {
            source_key
        } else {
            unused_source_id(&candidate.shader_sources, &source_key)
        };
        candidate.shader_sources.insert(source_id.clone(), source);
        let graph = candidate.root.nodes[self.graph_path[0]]
            .subgraph
            .as_deref_mut()
            .ok_or("The Vulkan graph is unavailable")?;
        let node = graph
            .nodes
            .iter_mut()
            .find(|node| node.id == id)
            .ok_or("The selected pass is unavailable")?;
        node.params["source_id"] = json!(source_id);
        node.params["manifest"] =
            serde_json::to_value(manifest).map_err(|error| error.to_string())?;
        node.params[POST_EFFECT_PACKAGE_BINDING] = json!(key);
        candidate.engine_profile = Some(
            EngineProfile::from_document(&self.document)?
                .with_post_effect_package_reader()
                .document_value()?,
        );
        self.validate_candidate(&candidate, true)?;
        let graph = registered_pass_renderer(&candidate, &self.registry)
            .and_then(|renderer| renderer.subgraph.as_deref())
            .ok_or("The active render graph is unavailable")?;
        let backend = self
            .distribution
            .as_ref()
            .ok_or("No checked Engine sources")?
            .compile_root()?;
        VulkanRenderer::new_at(backend)
            .and_then(|mut renderer| renderer.prepare(graph, &candidate.shader_sources))
            .map_err(|error| error.to_string())?;

        self.flush_history();
        self.document = candidate;
        self.policy_baseline = self.document.clone();
        self.changed(true);
        self.flush_history();
        self.status = format!("Post effect set to {key}. Save to keep this selection.");
        Ok(())
    }
}
