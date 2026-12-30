use crate::builtin_contracts::SCENE_EXTRACT_ID;
use crate::{ModuleRegistry, ModuleRole, PortDescriptor, WorldKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Current serialized graph schema; newer versions are rejected explicitly.
pub const SCHEMA_VERSION: u32 = 4;

/// Human-editable native project graph and shader sources.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(try_from = "GraphDocumentWire")]
pub struct GraphDocument {
    pub schema_version: u32,
    pub name: String,
    pub root: Graph,
    #[serde(default)]
    pub shader_sources: BTreeMap<String, String>,
    #[serde(default)]
    pub asset_manifest: Value,
    #[serde(default)]
    pub module_versions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_lock: Option<crate::EngineLock>,
    /// Retained selected profile payload; locators and package paths stay outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_profile: Option<Value>,
    /// Unknown legacy authored records retained by explicit migration adapters.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub legacy_archive: BTreeMap<String, Value>,
    #[serde(default)]
    pub engine: crate::EngineConfiguration,
    #[serde(default)]
    pub project: crate::ProjectConfiguration,
    #[serde(default)]
    pub properties: crate::PropertyStore,
    /// Blueprints and historical decoder fixtures may omit this. Editor projects require a game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<crate::GameProject>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphDocumentWire {
    pub schema_version: u32,
    pub name: String,
    pub root: Graph,
    #[serde(default)]
    pub shader_sources: BTreeMap<String, String>,
    #[serde(default)]
    pub asset_manifest: Value,
    #[serde(default)]
    pub module_versions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_lock: Option<crate::EngineLock>,
    /// Retained selected profile payload; locators and package paths stay outside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_profile: Option<Value>,
    /// Unknown legacy authored records retained by explicit migration adapters.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub legacy_archive: BTreeMap<String, Value>,
    #[serde(default)]
    pub engine: crate::EngineConfiguration,
    #[serde(default)]
    pub project: crate::ProjectConfiguration,
    #[serde(default)]
    pub properties: crate::PropertyStore,
    /// Blueprints and historical decoder fixtures may omit this. Editor projects require a game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<crate::GameProject>,
    /// Empty legacy maps are harmless; nonempty input is never silently erased.
    #[serde(default)]
    custom_sources: BTreeMap<String, String>,
}

impl TryFrom<GraphDocumentWire> for GraphDocument {
    type Error = String;
    fn try_from(wire: GraphDocumentWire) -> Result<Self, String> {
        if !wire.custom_sources.is_empty() {
            return Err("Unsupported legacy Custom Rust sources; use a native Cargo game project. Original data was not changed".into());
        }
        let document = Self {
            schema_version: wire.schema_version,
            name: wire.name,
            root: wire.root,
            shader_sources: wire.shader_sources,
            asset_manifest: wire.asset_manifest,
            module_versions: wire.module_versions,
            engine_lock: wire.engine_lock,
            engine_profile: wire.engine_profile,
            legacy_archive: wire.legacy_archive,
            engine: wire.engine,
            project: wire.project,
            properties: wire.properties,
            game: wire.game,
        };
        validate_native_only_document(&document)?;
        Ok(document)
    }
}

/// A graph scope. Node identifiers are unique within this scope.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// An installed module instance with optional, independently validated internals.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    #[serde(deserialize_with = "deserialize_native_module")]
    pub module: String,
    pub label: String,
    pub position: [f32; 2],
    #[serde(default)]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<Box<Graph>>,
}

/// A directed connection from one output to exactly one input.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from_node: String,
    pub from_port: String,
    pub to_node: String,
    pub to_port: String,
}

impl Graph {
    /// Compare executable connections and parameters, excluding only editor
    /// positions and labels.
    /// Node/edge order is retained, as are unknown parameters and nested scopes.
    pub fn execution_eq(&self, other: &Self) -> bool {
        self.execution_eq_with_registry(other, ModuleRegistry::builtin_ref())
    }

    pub fn execution_eq_with_registry(&self, other: &Self, registry: &ModuleRegistry) -> bool {
        self.edges == other.edges
            && self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|(left, right)| left.execution_eq_with_registry(right, registry))
    }
}

impl Node {
    pub fn execution_eq_with_registry(&self, other: &Self, registry: &ModuleRegistry) -> bool {
        self.id == other.id
            && self.module == other.module
            && self.params == other.params
            && match (&self.subgraph, &other.subgraph) {
                (Some(left), Some(right)) => left.execution_eq_with_registry(right, registry),
                (None, None) => true,
                _ => false,
            }
    }
}

impl GraphDocument {
    /// A conservative document comparison that ignores graph presentation only.
    /// Sources, assets, scenes, settings and every other document field must match.
    pub fn execution_eq(&self, other: &Self) -> bool {
        self.execution_eq_with_registry(other, ModuleRegistry::builtin_ref())
    }

    pub fn execution_eq_with_registry(&self, other: &Self, registry: &ModuleRegistry) -> bool {
        // Keep this exhaustive so adding a document field also requires deciding
        // whether that field may bypass execution/author-scene reconstruction.
        let Self {
            schema_version,
            name,
            root,
            shader_sources,
            asset_manifest,
            module_versions,
            engine_lock,
            engine_profile,
            legacy_archive,
            engine,
            project,
            properties,
            game,
        } = self;
        *schema_version == other.schema_version
            && name == &other.name
            && root.execution_eq_with_registry(&other.root, registry)
            && shader_sources == &other.shader_sources
            && asset_manifest == &other.asset_manifest
            && module_versions == &other.module_versions
            && engine_lock == &other.engine_lock
            && engine_profile == &other.engine_profile
            && legacy_archive == &other.legacy_archive
            && engine == &other.engine
            && project == &other.project
            && properties == &other.properties
            && game == &other.game
    }
}

/// A validation diagnostic suitable for display by the editor or CLI.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub node: Option<String>,
}

/// Errors prevent reconstruction; warnings identify unexecuted graph fragments.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// Validate schema, identifiers, pins, types, required connections, cycles and
/// nested interfaces. Validation does not claim every typed graph is executable.
pub fn validate_graph(document: &GraphDocument, registry: &ModuleRegistry) -> Vec<Diagnostic> {
    let mut result = Vec::new();
    if let Err(error) = validate_native_only_document(document) {
        emit(&mut result, Severity::Error, None, error);
        return result;
    }
    if let Some(game) = &document.game
        && let Err(error) = game.validate_scene_data()
    {
        emit(&mut result, Severity::Error, None, error);
    }
    if let Err(error) = crate::validate_settings(document, registry) {
        emit(&mut result, Severity::Error, None, error);
    }
    if document.schema_version != SCHEMA_VERSION {
        emit(
            &mut result,
            Severity::Error,
            None,
            format!(
                "Migration required or unsupported schema version {}; expected exact format {}",
                document.schema_version, SCHEMA_VERSION
            ),
        );
    }
    for module in crate::effective_modules_with_registry(document, registry) {
        let pinned = document.module_versions.get(&module);
        let installed = registry.module_version(&module);
        if pinned.is_none() || pinned.map(String::as_str) != installed {
            emit(
                &mut result,
                Severity::Error,
                None,
                format!(
                    "Active module '{module}' requires an exact version pin (saved: {}, installed: {})",
                    pinned.map(String::as_str).unwrap_or("missing"),
                    installed.unwrap_or("missing")
                ),
            );
        }
    }
    validate_scope(&document.root, registry, "", None, &mut result);

    // Report disconnected nodes rather than executing unrelated fragments.
    let outputs: Vec<_> = document
        .root
        .nodes
        .iter()
        .filter(|n| registry.has_role(&n.module, ModuleRole::ViewportOutput))
        .collect();
    let mut active = BTreeSet::new();
    let mut pending: Vec<String> = outputs.iter().map(|n| n.id.clone()).collect();
    while let Some(id) = pending.pop() {
        if active.insert(id.clone()) {
            pending.extend(
                document
                    .root
                    .edges
                    .iter()
                    .filter(|e| e.to_node == id)
                    .map(|e| e.from_node.clone()),
            );
        }
    }
    for node in &document.root.nodes {
        if !active.contains(&node.id) {
            emit(
                &mut result,
                Severity::Warning,
                Some(node.id.clone()),
                "Node is not connected to a viewport and is not executed".into(),
            );
        }
    }
    result
}

/// Refuse the retired source-backed runtime before host construction or publication.
/// Only exact legacy executable module IDs are inspected. Shader text, unknown
/// parameter payloads and unrelated namespaces retain their existing meaning.
pub fn validate_native_only_document(document: &GraphDocument) -> Result<(), String> {
    for module in document.module_versions.keys() {
        validate_native_module(module)?;
    }
    validate_native_only_graph(&document.root)?;
    if let Some(game) = &document.game {
        validate_native_only_execution(&game.execution)?;
    }
    if let Some(profile) = &document.engine_profile {
        validate_native_profile_value(profile)?;
    }
    Ok(())
}

/// Reject only retired executable fields in a raw project DTO, before external
/// scene files or other referenced data are opened. This is not schema validation.
pub fn validate_native_only_document_value(document: &Value) -> Result<(), String> {
    reject_legacy_sources(document, "document")?;
    if let Some(pins) = document.get("module_versions").and_then(Value::as_object) {
        for module in pins.keys() {
            validate_native_module(module)?;
        }
    }
    if let Some(root) = document.get("root") {
        validate_native_graph_value(root)?;
    }
    if let Some(execution) = document.get("game").and_then(|game| game.get("execution")) {
        validate_native_execution_value(execution)?;
    }
    if let Some(profile) = document.get("engine_profile") {
        validate_native_profile_value(profile)?;
    }
    Ok(())
}

fn reject_legacy_sources(value: &Value, location: &str) -> Result<(), String> {
    if let Some(sources) = value.get("custom_sources")
        && !sources.as_object().is_some_and(serde_json::Map::is_empty)
    {
        return Err(format!(
            "Unsupported legacy Custom Rust sources in {location}; use a native Cargo game project. Original data was not changed"
        ));
    }
    Ok(())
}

fn validate_native_graph_value(value: &Value) -> Result<(), String> {
    if let Some(nodes) = value.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            if let Some(module) = node.get("module").and_then(Value::as_str) {
                validate_native_module(module)?;
            }
            if let Some(inner) = node.get("subgraph") {
                validate_native_graph_value(inner)?;
            }
        }
    }
    Ok(())
}

fn validate_native_execution_value(value: &Value) -> Result<(), String> {
    if let Some(stages) = value.get("stages").and_then(Value::as_array) {
        for stage in stages {
            validate_native_graph_value(stage)?;
        }
    }
    Ok(())
}

fn validate_native_profile_value(profile: &Value) -> Result<(), String> {
    // Inspect known blueprint locations, never arbitrary params or archives.
    if let Some(blueprint) = profile.get("blueprint") {
        reject_legacy_sources(blueprint, "Engine profile")?;
        if let Some(modules) = blueprint.get("available_modules").and_then(Value::as_array) {
            for module in modules.iter().filter_map(Value::as_str) {
                validate_native_module(module)?;
            }
        }
        if let Some(root) = blueprint.get("root") {
            validate_native_graph_value(root)?;
        }
        if let Some(execution) = blueprint.get("default_execution") {
            validate_native_execution_value(execution)?;
        }
    }
    Ok(())
}

/// Validate a native graph before constructing or publishing an Engine blueprint.
pub fn validate_native_only_graph(graph: &Graph) -> Result<(), String> {
    for node in &graph.nodes {
        validate_native_module(&node.module)?;
        if let Some(inner) = &node.subgraph {
            validate_native_only_graph(inner)?;
        }
    }
    Ok(())
}

/// Validate an authored native schedule without instantiating any systems.
pub fn validate_native_only_execution(execution: &crate::ExecutionGraph) -> Result<(), String> {
    for node in execution.stages.iter().flat_map(|stage| &stage.nodes) {
        validate_native_module(&node.module)?;
    }
    Ok(())
}

/// Reject reserved legacy executable identities before publishing a native contract.
pub fn validate_native_module(module: &str) -> Result<(), String> {
    if matches!(module, "custom.rust" | "custom.rust.update") {
        Err(format!(
            "Unsupported legacy Custom Rust module '{module}'; use a native Cargo game project. Original data was not changed"
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn deserialize_native_module<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let module = String::deserialize(deserializer)?;
    validate_native_module(&module).map_err(serde::de::Error::custom)?;
    Ok(module)
}

fn emit(out: &mut Vec<Diagnostic>, severity: Severity, node: Option<String>, message: String) {
    out.push(Diagnostic {
        severity,
        message,
        node,
    });
}

fn scoped(scope: &str, id: &str) -> String {
    if scope.is_empty() {
        id.into()
    } else {
        format!("{scope}/{id}")
    }
}

/// Resolve dynamic pins of a nested interface; regular pins come from registry.
pub fn node_ports(
    node: &Node,
    registry: &ModuleRegistry,
) -> Option<(Vec<PortDescriptor>, Vec<PortDescriptor>)> {
    let descriptor = registry.descriptor(&node.module)?;
    let interface_input = descriptor.has_role(ModuleRole::InterfaceInput);
    let interface_output = descriptor.has_role(ModuleRole::InterfaceOutput);
    if interface_input || interface_output {
        let data_type = node.params.get("data_type")?.as_str()?.to_owned();
        let port = PortDescriptor {
            name: "value".into(),
            data_type,
            required: interface_output,
        };
        return Some(if interface_input {
            (vec![], vec![port])
        } else {
            (vec![port], vec![])
        });
    }
    if descriptor.has_role(ModuleRole::ShaderManifestPorts) {
        fn pins(value: Option<&Value>, inputs: bool) -> Option<Vec<PortDescriptor>> {
            let Some(value) = value else {
                return Some(vec![]);
            };
            value
                .as_array()?
                .iter()
                .map(|spec| {
                    let name = spec.get("name")?.as_str()?.to_owned();
                    let semantic = spec
                        .get("semantic")
                        .and_then(Value::as_str)
                        .unwrap_or("color")
                        .to_ascii_lowercase();
                    let explicit = spec
                        .get("data_type")
                        .or_else(|| spec.get("type"))
                        .and_then(Value::as_str);
                    let data_type = explicit
                        .unwrap_or(
                            if name == "scene" || semantic == "scene" || semantic == "scene3d" {
                                "Scene3D"
                            } else if semantic.contains("normal") {
                                "GpuNormals"
                            } else if semantic.contains("depth") {
                                "GpuDepth"
                            } else if name == "frame" || semantic == "srgb_display" {
                                "Frame3D"
                            } else {
                                "GpuColor"
                            },
                        )
                        .to_owned();
                    Some(PortDescriptor {
                        name,
                        data_type,
                        required: inputs
                            && spec
                                .get("required")
                                .and_then(Value::as_bool)
                                .unwrap_or(true),
                    })
                })
                .collect()
        }
        let manifest = node.params.get("manifest").unwrap_or(&node.params);
        return Some((
            pins(manifest.get("inputs"), true)?,
            pins(manifest.get("outputs"), false)?,
        ));
    }
    Some((descriptor.inputs.clone(), descriptor.outputs.clone()))
}

fn validate_scope(
    graph: &Graph,
    registry: &ModuleRegistry,
    scope: &str,
    parent: Option<&Node>,
    out: &mut Vec<Diagnostic>,
) {
    let mut nodes = BTreeMap::new();
    for node in &graph.nodes {
        let id = scoped(scope, &node.id);
        if node.id.trim().is_empty() || nodes.insert(node.id.as_str(), node).is_some() {
            emit(
                out,
                Severity::Error,
                Some(id.clone()),
                "Node identifier is empty or duplicated".into(),
            );
        }
        if registry.descriptor(&node.module).is_none() {
            emit(
                out,
                Severity::Error,
                Some(id.clone()),
                format!("Module '{}' is not registered", node.module),
            );
        }
        if !node.position.iter().all(|v| v.is_finite()) {
            emit(
                out,
                Severity::Error,
                Some(id.clone()),
                "Node position must be finite".into(),
            );
        }
        if registry.has_role(&node.module, ModuleRole::ScalarValue)
            && node.params.get("value").and_then(Value::as_f64).is_none()
        {
            emit(
                out,
                Severity::Error,
                Some(id.clone()),
                "Scalar value needs a numeric value parameter".into(),
            );
        }
        if registry.has_role(&node.module, ModuleRole::InterfaceInput)
            || registry.has_role(&node.module, ModuleRole::InterfaceOutput)
        {
            if parent.is_none() {
                emit(
                    out,
                    Severity::Error,
                    Some(id.clone()),
                    "Interface nodes belong inside a compound module".into(),
                );
            }
            if node.params.get("port").and_then(Value::as_str).is_none()
                || node_ports(node, registry).is_none()
            {
                emit(
                    out,
                    Severity::Error,
                    Some(id.clone()),
                    "Interface needs port and data_type parameters".into(),
                );
            }
        }
        if registry.has_role(&node.module, ModuleRole::CompoundRenderer) && node.subgraph.is_none()
        {
            emit(
                out,
                Severity::Error,
                Some(id.clone()),
                "Software3D requires an internal graph".into(),
            );
        }
        if let Some(inner) = &node.subgraph {
            validate_scope(inner, registry, &id, Some(node), out);
        }
    }
    let mut connected = BTreeSet::new();
    for edge in &graph.edges {
        let Some(from) = nodes.get(edge.from_node.as_str()) else {
            emit(
                out,
                Severity::Error,
                None,
                format!("Edge source '{}' does not exist", edge.from_node),
            );
            continue;
        };
        let Some(to) = nodes.get(edge.to_node.as_str()) else {
            emit(
                out,
                Severity::Error,
                None,
                format!("Edge destination '{}' does not exist", edge.to_node),
            );
            continue;
        };
        if !connected.insert((edge.to_node.clone(), edge.to_port.clone())) {
            emit(
                out,
                Severity::Error,
                Some(scoped(scope, &to.id)),
                format!("Input '{}' has multiple connections", edge.to_port),
            );
        }
        let output = node_ports(from, registry)
            .and_then(|(_, p)| p.into_iter().find(|p| p.name == edge.from_port));
        let input = node_ports(to, registry)
            .and_then(|(p, _)| p.into_iter().find(|p| p.name == edge.to_port));
        match (output, input) {
            (Some(a), Some(b)) if a.data_type != b.data_type => emit(
                out,
                Severity::Error,
                Some(scoped(scope, &to.id)),
                format!("Type mismatch: {} -> {}", a.data_type, b.data_type),
            ),
            (None, _) => emit(
                out,
                Severity::Error,
                Some(scoped(scope, &from.id)),
                format!("Unknown output '{}'", edge.from_port),
            ),
            (_, None) => emit(
                out,
                Severity::Error,
                Some(scoped(scope, &to.id)),
                format!("Unknown input '{}'", edge.to_port),
            ),
            _ => {}
        }
    }
    for node in &graph.nodes {
        if let Some((inputs, _)) = node_ports(node, registry) {
            for pin in inputs.iter().filter(|p| p.required) {
                if !connected.contains(&(node.id.clone(), pin.name.clone())) {
                    emit(
                        out,
                        Severity::Error,
                        Some(scoped(scope, &node.id)),
                        format!("Required input '{}' is disconnected", pin.name),
                    );
                }
            }
        }
    }
    // Kahn's algorithm counts every edge, including parallel output consumers.
    let mut indegree: BTreeMap<&str, usize> = nodes.keys().map(|id| (*id, 0)).collect();
    for edge in &graph.edges {
        if nodes.contains_key(edge.from_node.as_str())
            && let Some(n) = indegree.get_mut(edge.to_node.as_str())
        {
            *n += 1;
        }
    }
    let mut queue: Vec<&str> = indegree
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut visited = 0;
    while let Some(id) = queue.pop() {
        visited += 1;
        for edge in graph.edges.iter().filter(|e| e.from_node == id) {
            if let Some(n) = indegree.get_mut(edge.to_node.as_str()) {
                *n -= 1;
                if *n == 0 {
                    queue.push(edge.to_node.as_str());
                }
            }
        }
    }
    if visited != nodes.len() {
        emit(
            out,
            Severity::Error,
            parent
                .map(|_| scope.to_owned())
                .or_else(|| graph.nodes.first().map(|n| n.id.clone())),
            "Graph contains a dependency cycle".into(),
        );
    }
    if let Some(parent) = parent
        && let Some(descriptor) = registry.descriptor(&parent.module)
    {
        for (role, name, pins) in [
            (
                ModuleRole::InterfaceInput,
                "interface.input",
                &descriptor.inputs,
            ),
            (
                ModuleRole::InterfaceOutput,
                "interface.output",
                &descriptor.outputs,
            ),
        ] {
            for pin in pins {
                let matches: Vec<_> = graph
                    .nodes
                    .iter()
                    .filter(|n| {
                        registry.has_role(&n.module, role)
                            && n.params.get("port").and_then(Value::as_str)
                                == Some(pin.name.as_str())
                    })
                    .collect();
                // Optional host controls need not be forwarded into the nested
                // resource graph. Required data inputs and all outputs do.
                if role == ModuleRole::InterfaceInput && !pin.required && matches.is_empty() {
                    continue;
                }
                if matches.len() != 1
                    || matches[0].params.get("data_type").and_then(Value::as_str)
                        != Some(pin.data_type.as_str())
                {
                    emit(
                        out,
                        Severity::Error,
                        Some(scope.into()),
                        format!(
                            "Nested {name} must map '{}' exactly once with type {}",
                            pin.name, pin.data_type
                        ),
                    );
                }
            }
            for node in graph
                .nodes
                .iter()
                .filter(|n| registry.has_role(&n.module, role))
            {
                if !pins.iter().any(|p| {
                    node.params.get("port").and_then(Value::as_str) == Some(p.name.as_str())
                }) {
                    emit(
                        out,
                        Severity::Error,
                        Some(scoped(scope, &node.id)),
                        "Nested interface maps an unknown parent pin".into(),
                    );
                }
            }
        }
    }
}

/// Internal graph executed by the prototype Software3D implementation.
pub fn software3d_graph() -> Graph {
    Graph {
        nodes: vec![
            make_node(
                "scene-in",
                "interface.input",
                "Scene input",
                [35.0, 70.0],
                json!({"port":"scene","data_type":"Scene3D"}),
            ),
            make_node(
                "rasterizer",
                "render.rasterize",
                "Depth rasterizer",
                [270.0, 70.0],
                json!({}),
            ),
            make_node(
                "frame-out",
                "interface.output",
                "Frame output",
                [505.0, 70.0],
                json!({"port":"frame","data_type":"Frame3D"}),
            ),
        ],
        edges: vec![
            make_edge("scene-in", "value", "rasterizer", "scene"),
            make_edge("rasterizer", "frame", "frame-out", "value"),
        ],
    }
}

/// Deterministic native fixture with a nested renderer and scalar speed.
pub fn demo_document(kind: WorldKind) -> GraphDocument {
    let mut renderer = make_node(
        "renderer",
        "render.software3d",
        "Software 3D",
        [580.0, 120.0],
        json!({}),
    );
    renderer.subgraph = Some(Box::new(software3d_graph()));
    let module = match kind {
        WorldKind::Objects => "world.objects",
        WorldKind::Ecs => "world.ecs",
        WorldKind::Custom => "world.objects",
    };
    let mut document = GraphDocument {
        schema_version: SCHEMA_VERSION,
        name: format!(
            "{} world / same 3D renderer",
            if kind == WorldKind::Ecs {
                "ECS"
            } else {
                "Objects"
            }
        ),
        root: Graph {
            nodes: vec![
                make_node("world", module, "World", [70.0, 120.0], json!({})),
                make_node(
                    "extract",
                    SCENE_EXTRACT_ID,
                    "Extract scene",
                    [325.0, 120.0],
                    json!({}),
                ),
                renderer,
                make_node(
                    "viewport",
                    "viewport.output",
                    "Viewport",
                    [840.0, 120.0],
                    json!({}),
                ),
                make_node("clock", "clock.time", "Time", [40.0, 375.0], json!({})),
                make_node(
                    "base",
                    "scalar.value",
                    "Base speed",
                    [40.0, 540.0],
                    json!({"value":1.0}),
                ),
                make_node(
                    "speed",
                    "scalar.value",
                    "Speed",
                    [315.0, 400.0],
                    json!({"value":1.0}),
                ),
            ],
            edges: vec![
                make_edge("world", "world", "extract", "world"),
                make_edge("extract", "scene", "renderer", "scene"),
                make_edge("renderer", "frame", "viewport", "frame"),
                make_edge("speed", "value", "world", "speed"),
            ],
        },
        shader_sources: BTreeMap::new(),
        asset_manifest: Value::Null,
        module_versions: BTreeMap::new(),
        engine_lock: None,
        engine_profile: None,
        legacy_archive: BTreeMap::new(),
        engine: crate::EngineConfiguration::default(),
        project: crate::ProjectConfiguration::default(),
        properties: crate::PropertyStore::default(),
        game: None,
    };
    // This is an explicit New constructor. Existing documents are never
    // stamped or repinned by validation, deserialization or ordinary saves.
    let composition =
        crate::CompositionContext::new(ModuleRegistry::builtin(), crate::SystemRegistry::builtin())
            .expect("builtin contracts compose");
    // The explicit builtin New profile supports switching either installed
    // world adapter. Keep the unused choice archived without activating it.
    for id in ["world.objects", "world.ecs"] {
        document
            .module_versions
            .insert(id.into(), composition.module_version(id).unwrap().into());
    }
    let profile = crate::ProfileIdentity::from_payload(
        "module-engine.builtin.software3d",
        env!("CARGO_PKG_VERSION"),
        &json!({"format":1,"renderer":"render.software3d","default_execution":crate::ExecutionGraph::default()}),
    ).expect("builtin profile contains portable JSON");
    composition
        .capture_lock(&document, profile, Some(crate::SdkIdentity::current()))
        .expect("builtin New document has installed contracts")
        .apply_to(&mut document);
    document
}

/// Convenience constructor for an ordinary module node.
pub fn make_node(id: &str, module: &str, label: &str, position: [f32; 2], params: Value) -> Node {
    Node {
        id: id.into(),
        module: module.into(),
        label: label.into(),
        position,
        params,
        subgraph: None,
    }
}

/// Convenience constructor for a connection.
pub fn make_edge(from_node: &str, from_port: &str, to_node: &str, to_port: &str) -> Edge {
    Edge {
        from_node: from_node.into(),
        from_port: from_port.into(),
        to_node: to_node.into(),
        to_port: to_port.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Runtime;

    #[test]
    fn native_decoder_refuses_legacy_sources_and_nested_nodes_without_mutation() {
        let document = demo_document(WorldKind::Ecs);
        let original = serde_json::to_value(&document).unwrap();
        let mut value = original.clone();
        value["custom_sources"] = json!({"orphan":"fn old() {}"});
        let saved = value.clone();
        assert!(
            serde_json::from_value::<GraphDocument>(value.clone())
                .unwrap_err()
                .to_string()
                .contains("legacy Custom Rust")
        );
        assert_eq!(value, saved);
        value = original.clone();
        value["custom_sources"] = json!({});
        let decoded: GraphDocument = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, document);
        assert!(
            serde_json::to_value(decoded)
                .unwrap()
                .get("custom_sources")
                .is_none()
        );
        for module in ["custom.rust", "custom.rust.update"] {
            let mut pinned = document.clone();
            pinned.module_versions.insert(module.into(), "0.4.0".into());
            let raw = serde_json::to_value(&pinned).unwrap();
            assert!(validate_native_only_document(&pinned).is_err());
            assert!(validate_native_only_document_value(&raw).is_err());
            let mut available = document.clone();
            available.engine_profile = Some(json!({"blueprint":{"available_modules":[module]}}));
            assert!(validate_native_only_document(&available).is_err());
            let mut nested = document.clone();
            nested.root.nodes[2].subgraph.as_mut().unwrap().nodes[0].module = module.into();
            assert!(validate_native_only_document(&nested).is_err());
            assert!(
                serde_json::from_value::<GraphDocument>(serde_json::to_value(&nested).unwrap())
                    .is_err()
            );
            let mut system = document.clone();
            let mut game = crate::GameProject::empty();
            game.execution.stages.push(crate::SystemStage {
                name: "native".into(),
                nodes: vec![crate::SystemNode {
                    id: "legacy".into(),
                    module: module.into(),
                    params: json!({}),
                    bindings: BTreeMap::new(),
                    after: vec![],
                }],
            });
            system.game = Some(game);
            assert!(validate_native_only_document(&system).is_err());
            assert!(
                serde_json::from_value::<GraphDocument>(serde_json::to_value(system).unwrap())
                    .is_err()
            );
        }
        let mut profile = document.clone();
        profile.engine_profile = Some(json!({"blueprint":{"custom_sources":{"old":"text"}}}));
        assert!(validate_native_only_document(&profile).is_err());
        profile.engine_profile = Some(
            json!({"blueprint":{"root":{"nodes":[{"module":"custom.rust","subgraph":null}]}}}),
        );
        assert!(validate_native_only_document(&profile).is_err());
        profile.engine_profile = Some(
            json!({"blueprint":{"default_execution":{"stages":[{"nodes":[{"module":"custom.rust.update"}]}]}}}),
        );
        assert!(validate_native_only_document(&profile).is_err());
        let mut adjacent = document.clone();
        adjacent.root.nodes[0].params =
            json!({"module":"custom.rust", "custom_sources":{"data":null}});
        adjacent.shader_sources.insert(
            "custom".into(),
            "// custom.rust is plain HLSL comment".into(),
        );
        adjacent
            .legacy_archive
            .insert("unrelated".into(), json!({"module":"custom.rust"}));
        adjacent.engine_profile =
            Some(json!({"unrelated":{"custom_sources":{"keep":null},"module":"custom.rust"}}));
        assert_eq!(
            serde_json::from_value::<GraphDocument>(serde_json::to_value(&adjacent).unwrap())
                .unwrap(),
            adjacent
        );
    }

    #[test]
    fn root_validation_requires_active_pins_and_preserves_unrelated_archives() {
        let mut document = demo_document(WorldKind::Ecs);
        let mut registry = ModuleRegistry::builtin();
        document
            .module_versions
            .insert("not-installed.archive".into(), "old".into());
        document
            .module_versions
            .insert("world.objects".into(), "archived".into());
        registry
            .set_module_version("world.objects", "unrelated-upgrade")
            .unwrap();
        assert!(
            validate_graph(&document, &registry)
                .iter()
                .all(|diagnostic| diagnostic.severity != Severity::Error)
        );
        document.engine.enabled_modules.insert("game.motion".into());
        assert!(
            validate_graph(&document, &registry)
                .iter()
                .any(|diagnostic| diagnostic.message.contains("game.motion")
                    && diagnostic.message.contains("exact version pin"))
        );
        assert!(
            !document.module_versions.contains_key("game.motion"),
            "validation cannot silently repin newly activated modules"
        );
        document.engine.enabled_modules.clear();
        document.module_versions.remove("world.ecs");
        assert!(Runtime::from_document(&document, &registry).is_err());
    }

    #[test]
    fn legacy_format_requires_explicit_migration_and_new_fields_roundtrip_exactly() {
        let registry = ModuleRegistry::builtin();
        let mut document = demo_document(WorldKind::Ecs);
        document.engine_profile = Some(json!({"format":1,"unknown_profile_data":[1,2]}));
        document.legacy_archive.insert(
            "unavailable.component".into(),
            json!({"untouched":{"values":[false,null,3]}}),
        );
        let encoded = serde_json::to_vec(&document).unwrap();
        let decoded: GraphDocument = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(document, decoded);
        assert!(document.execution_eq(&decoded));
        document.schema_version = 3;
        assert!(
            validate_graph(&document, &registry)
                .iter()
                .any(|diagnostic| diagnostic.message.contains("Migration required"))
        );
        assert!(Runtime::from_document(&document, &registry).is_err());
    }

    #[test]
    fn execution_equality_ignores_only_positions_and_labels() {
        let original = demo_document(WorldKind::Objects);
        let mut moved = original.clone();
        fn change_layout(graph: &mut Graph) {
            for node in &mut graph.nodes {
                node.position[0] += 50.;
                node.label.push_str(" edited label");
                if let Some(inner) = &mut node.subgraph {
                    change_layout(inner);
                }
            }
        }
        change_layout(&mut moved.root);
        assert_ne!(original, moved);
        assert!(original.execution_eq(&moved));
        assert!(moved.execution_eq(&original));
        moved.root.nodes[0].params["code_layout"] = json!({});
        assert!(!original.execution_eq(&moved));
    }

    #[test]
    fn execution_equality_retains_parameters_bindings_order_and_nested_structure() {
        let original = demo_document(WorldKind::Objects).root;
        let changes: [fn(&mut Graph); 10] = [
            |g| g.nodes[0].id.push_str(" changed"),
            |g| g.nodes[0].module.push_str(" changed"),
            |g| g.nodes[0].params["speed"] = json!(2.),
            |g| g.nodes.iter_mut().find(|n| n.id == "speed").unwrap().params["value"] = json!(3.),
            |g| g.edges[0].to_port.push_str(" changed"),
            |g| {
                g.edges.pop();
            },
            |g| g.nodes.swap(0, 1),
            |g| g.edges.swap(0, 1),
            |g| {
                g.nodes[2].subgraph.as_mut().unwrap().nodes[0].params["gain"] = json!(2.);
            },
            |g| {
                g.nodes[2].subgraph = None;
            },
        ];
        for change in changes {
            let mut changed = original.clone();
            change(&mut changed);
            assert!(!original.execution_eq(&changed), "{changed:?}");
            assert!(!changed.execution_eq(&original));
        }
        let mut malformed = original.clone();
        malformed
            .nodes
            .iter_mut()
            .find(|n| n.id == "speed")
            .unwrap()
            .params = Value::Null;
        assert!(!original.execution_eq(&malformed));
    }

    #[test]
    fn document_execution_equality_checks_all_non_graph_fields() {
        let original = demo_document(WorldKind::Objects);
        let changes: [fn(&mut GraphDocument); 13] = [
            |d| d.schema_version += 1,
            |d| d.name.push_str(" changed"),
            |d| {
                d.shader_sources.insert("new".into(), "shader".into());
            },
            |d| d.asset_manifest = json!({"assets":[]}),
            |d| {
                d.module_versions
                    .insert("world.objects".into(), "other".into());
            },
            |d| d.engine_lock = None,
            |d| d.engine_profile = Some(json!({"selected":"different"})),
            |d| {
                d.legacy_archive
                    .insert("unknown".into(), json!({"preserved":true}));
            },
            |d| d.engine.initialized = !d.engine.initialized,
            |d| {
                d.project.parameters.insert("gain".into(), json!(2.));
            },
            |d| {
                d.properties
                    .active
                    .global
                    .insert("setting".into(), json!(true));
            },
            |d| d.game = Some(crate::GameProject::empty()),
            |d| d.root.nodes[0].params["value"] = json!(2.),
        ];
        for change in changes {
            let mut changed = original.clone();
            change(&mut changed);
            assert!(!original.execution_eq(&changed));
            assert!(!changed.execution_eq(&original));
        }
        let mut authored = original;
        let mut project = crate::GameProject::empty();
        project
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects
            .push(crate::AuthoredObject::new(crate::WorldObject {
                id: 1,
                parent: None,
                transform: crate::Transform::default(),
                color: [255; 4],
            }));
        project.execution.stages.push(crate::SystemStage {
            name: "Equality fixture".into(),
            nodes: vec![crate::SystemNode {
                id: "fixture".into(),
                module: "fixture.source".into(),
                params: json!({"enabled":true}),
                bindings: BTreeMap::new(),
                after: vec![],
            }],
        });
        authored.game = Some(project);
        let mut changed = authored.clone();
        changed
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects[0]
            .object
            .transform
            .translation[0] += 1.;
        assert!(!authored.execution_eq(&changed));
        changed = authored.clone();
        changed.game.as_mut().unwrap().execution.stages[0].nodes[0].params["enabled"] =
            json!(false);
        assert!(!authored.execution_eq(&changed));
    }

    #[test]
    fn persistent_nested_document_and_required_edges() {
        let registry = ModuleRegistry::builtin();
        let mut document = demo_document(WorldKind::Objects);
        let text = serde_json::to_string_pretty(&document).unwrap();
        let recovered: GraphDocument = serde_json::from_str(&text).unwrap();
        assert_eq!(document, recovered);
        let diagnostics = validate_graph(&document, &registry);
        assert!(
            diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity == Severity::Warning)
        );
        assert_eq!(diagnostics.len(), 2);
        document.root.edges.retain(|e| e.to_node != "extract");
        assert!(
            validate_graph(&document, &registry)
                .iter()
                .any(|d| d.severity == Severity::Error && d.message.contains("Required input"))
        );
        assert!(Runtime::from_document(&document, &registry).is_err());
    }

    #[test]
    fn rejects_wrong_types_cycles_missing_modules_and_broken_internals() {
        let registry = ModuleRegistry::builtin();
        let mut d = demo_document(WorldKind::Ecs);
        d.root.edges[0].from_node = "base".into();
        d.root.edges[0].from_port = "value".into();
        assert!(
            validate_graph(&d, &registry)
                .iter()
                .any(|d| d.message.contains("Type mismatch"))
        );
        d = demo_document(WorldKind::Ecs);
        d.root
            .edges
            .push(make_edge("speed", "value", "speed", "base"));
        assert!(
            validate_graph(&d, &registry)
                .iter()
                .any(|d| d.message.contains("cycle"))
        );
        d = demo_document(WorldKind::Ecs);
        d.root.nodes[0].module = "world.missing".into();
        assert!(Runtime::from_document(&d, &registry).is_err());
        d = demo_document(WorldKind::Ecs);
        d.root.nodes[2].subgraph.as_mut().unwrap().edges.pop();
        assert!(Runtime::from_document(&d, &registry).is_err());
    }
}
