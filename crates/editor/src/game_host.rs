//! Application policy and checked roots for the shared host.
pub use crate::game_templates::demo_document;
#[cfg(any(test, feature = "verification"))]
pub use crate::game_templates::puzzle_document;
use module_engine_core::*;
pub use module_engine_host::{GameHost, script_ids};
use module_engine_host::{HostOptions, RenderMode};
use module_engine_script::CompiledProgramStore;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub fn new(
    document: GraphDocument,
    root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
) -> Result<GameHost, String> {
    let backend = backend_root_for(root, compile_root)?;
    new_at(document, root, &backend, compile_root, kind)
}
pub fn new_at(
    document: GraphDocument,
    root: &Path,
    backend_root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
) -> Result<GameHost, String> {
    new_at_with_progress(document, root, backend_root, compile_root, kind, None)
}
pub fn new_at_with_progress(
    document: GraphDocument,
    root: &Path,
    backend_root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
    progress: Option<&crate::activity::BuildProgress>,
) -> Result<GameHost, String> {
    new_at_with_progress_cancellable(
        document,
        root,
        backend_root,
        compile_root,
        kind,
        progress,
        &AtomicBool::new(false),
    )
}
pub fn new_at_with_progress_cancellable(
    document: GraphDocument,
    root: &Path,
    backend_root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
    progress: Option<&crate::activity::BuildProgress>,
    cancelled: &AtomicBool,
) -> Result<GameHost, String> {
    new_at_with_controls(
        document,
        root,
        backend_root,
        compile_root,
        kind,
        PreparationControls {
            progress,
            cancelled,
            programs: Arc::default(),
        },
    )
}

pub fn new_at_with_store(
    document: GraphDocument,
    root: &Path,
    backend_root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
    programs: Arc<CompiledProgramStore>,
) -> Result<GameHost, String> {
    new_at_with_controls(
        document,
        root,
        backend_root,
        compile_root,
        kind,
        PreparationControls {
            progress: None,
            cancelled: &AtomicBool::new(false),
            programs,
        },
    )
}

pub struct PreparationControls<'a> {
    pub progress: Option<&'a crate::activity::BuildProgress>,
    pub cancelled: &'a AtomicBool,
    pub programs: Arc<CompiledProgramStore>,
}

pub fn new_at_with_controls(
    mut document: GraphDocument,
    root: &Path,
    backend_root: &Path,
    compile_root: Option<&Path>,
    kind: WorldKind,
    controls: PreparationControls<'_>,
) -> Result<GameHost, String> {
    let composition = crate::host::composition_at(backend_root)?;
    apply_legacy_world_selection(&mut document, &composition.modules, kind)?;
    // Play profiles belong to this authored project's personal data, never the
    // shipping Player's per-user profile or its installed Engine/SDK directory.
    let services = module_engine_player::service_registry_at(root.join(".user/editor-play-state"))?;
    GameHost::build_cancellable_with_store(
        document,
        composition,
        HostOptions {
            asset_root: root.into(),
            backend_root: Some(backend_root.into()),
            compile_root: compile_root.map(Path::to_path_buf),
            render: RenderMode::Graph,
            services,
            script_runtimes: module_engine_player::script_runtime_registry()?,
            services_enabled: true,
        },
        controls.progress,
        controls.cancelled,
        Some(controls.programs),
    )
}

/// The legacy constructor can switch the default Objects and ECS worlds.
/// A separately registered provider keeps its explicit identity in the graph.
fn apply_legacy_world_selection(
    document: &mut GraphDocument,
    modules: &ModuleRegistry,
    kind: WorldKind,
) -> Result<(), String> {
    if kind == WorldKind::Custom {
        return Ok(());
    }
    if document.engine_profile.is_some()
        && module_engine_project::EngineProfile::from_document(document)?.has_world_store_binding()
    {
        return Ok(());
    }
    let world = modules.render_route(document)?.world;
    let current_kind = modules
        .world_metadata(&world.module)
        .ok_or("Missing selected world metadata")?
        .kind;
    if current_kind == kind
        || current_kind == WorldKind::Custom
        || modules.world_module_for_kind(current_kind) != Some(world.module.as_str())
    {
        return Ok(());
    }
    let replacement = modules
        .world_module_for_kind(kind)
        .ok_or_else(|| format!("No installed world provider for {kind:?}"))?;
    let id = world.id.clone();
    let node = document
        .root
        .nodes
        .iter_mut()
        .find(|node| node.id == id)
        .ok_or("The selected world node is missing")?;
    node.module = replacement.into();
    Ok(())
}

pub fn graphics_only_change(
    modules: &ModuleRegistry,
    previous: &GraphDocument,
    document: &GraphDocument,
) -> bool {
    let mut previous = previous.clone();
    let mut document = document.clone();
    previous.root = connected_root(&previous.root, modules);
    document.root = connected_root(&document.root, modules);
    module_engine_host::graphics_only_change(modules, &previous, &document)
}
pub fn engine_structure_eq(modules: &ModuleRegistry, previous: &Graph, graph: &Graph) -> bool {
    previous.execution_eq_with_registry(graph, modules)
        || module_engine_host::engine_structure_eq(
            modules,
            &connected_root(previous, modules),
            &connected_root(graph, modules),
        )
}
fn connected_root(graph: &Graph, modules: &ModuleRegistry) -> Graph {
    let mut active = std::collections::BTreeSet::new();
    let mut pending = graph
        .nodes
        .iter()
        .filter(|node| modules.has_role(&node.module, ModuleRole::ViewportOutput))
        .map(|node| node.id.clone())
        .collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        if active.insert(id.clone()) {
            pending.extend(
                graph
                    .edges
                    .iter()
                    .filter(|edge| edge.to_node == id)
                    .map(|edge| edge.from_node.clone()),
            );
        }
    }
    let mut connected = graph.clone();
    connected.nodes.retain(|node| active.contains(&node.id));
    connected
        .edges
        .retain(|edge| active.contains(&edge.from_node) && active.contains(&edge.to_node));
    connected
}
pub(super) fn comparison_registry() -> Option<&'static ModuleRegistry> {
    static MODULES: std::sync::OnceLock<Result<ModuleRegistry, String>> =
        std::sync::OnceLock::new();
    MODULES.get_or_init(crate::host::registry).as_ref().ok()
}
/// Selection follows the connected renderer route. Archived canvas nodes do
/// not choose storage, and native providers retain their registered kind.
pub fn selected_world_kind(
    document: &GraphDocument,
    modules: &ModuleRegistry,
) -> Result<WorldKind, String> {
    let world = modules.render_route(document)?.world;
    modules
        .world_metadata(&world.module)
        .map(|metadata| metadata.kind)
        .ok_or_else(|| format!("Missing selected world metadata: {}", world.module))
}
pub fn world_kind(document: &GraphDocument) -> Result<WorldKind, String> {
    selected_world_kind(
        document,
        comparison_registry().ok_or("Installed world catalog is unavailable")?,
    )
}
#[derive(Clone)]
pub struct ShaderDependencyWatch {
    modules: ModuleRegistry,
    inner: module_engine_host::RendererDependencyWatch,
}
impl ShaderDependencyWatch {
    pub fn new(document: &GraphDocument, root: &Path) -> Self {
        let modules = crate::host::composition_at(root)
            .map(|c| c.modules)
            .unwrap_or_default();
        Self {
            inner: module_engine_host::RendererDependencyWatch::new(document, &modules),
            modules,
        }
    }
    pub fn changed(&mut self, document: &GraphDocument, _root: &Path) -> bool {
        self.inner.changed(document, &self.modules)
    }
}
/// Resolve only the package selected and checked by distribution policy. A
/// relocated authored project supplies assets; it never has to contain DXC or
/// installed backend files. Precompiled Player packages own both roots.
pub fn backend_root_for(asset_root: &Path, compile_root: Option<&Path>) -> Result<PathBuf, String> {
    let Some(compile_root) = compile_root else {
        return asset_root.canonicalize().map_err(|e| e.to_string());
    };
    let compile_root = compile_root.canonicalize().map_err(|e| e.to_string())?;
    // A Full source project can itself be named `.sdk`. Native editor sources
    // distinguish it from the intentionally reduced Team Custom SDK.
    if compile_root.join("crates/editor/src/main.rs").is_file() {
        return Ok(compile_root);
    }
    if compile_root.file_name().is_some_and(|name| name == ".sdk")
        && compile_root.join("crates/engine-core/Cargo.toml").is_file()
        && let Some(package) = compile_root.parent()
    {
        let manifest: crate::distribution::PackageManifest = serde_json::from_slice(
            &std::fs::read(package.join(crate::distribution::MANIFEST_NAME))
                .map_err(|e| format!("Selected Team backend package unavailable: {e}"))?,
        )
        .map_err(|e| format!("Selected Team backend manifest: {e}"))?;
        if manifest.profile == crate::distribution::DistributionProfile::Team
            && manifest.engine_version == env!("CARGO_PKG_VERSION")
        {
            return Ok(package.to_path_buf());
        }
    }
    Err(
        "Selected compile root is neither a Full engine source project nor its checked Team SDK"
            .into(),
    )
}

#[cfg(test)]
mod world_selection_tests {
    use super::*;

    #[test]
    fn legacy_kind_selects_the_registered_default_and_preserves_an_explicit_provider() {
        let mut modules = ModuleRegistry::builtin();
        let id = "world.object_projection";
        modules
            .register_world_with_metadata(
                world_descriptor(id, "Registered projection", "A second provider for Objects"),
                WorldMetadata {
                    kind: WorldKind::Objects,
                    ..Default::default()
                },
                |_| {
                    Err(WorldError::Configuration(
                        "Selection must not construct a world".into(),
                    ))
                },
            )
            .unwrap();
        let mut document = module_engine_core::demo_document(WorldKind::Objects);
        let archived = make_node(
            "archived",
            "world.ecs",
            "Archived",
            [0., 0.],
            serde_json::json!({}),
        );
        document.root.nodes.insert(0, archived.clone());
        for kind in [WorldKind::Ecs, WorldKind::Objects] {
            apply_legacy_world_selection(&mut document, &modules, kind).unwrap();
            let world = modules.render_route(&document).unwrap().world;
            assert_eq!(
                Some(world.module.as_str()),
                modules.world_module_for_kind(kind)
            );
            assert_eq!(document.root.nodes[0], archived);
        }
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "world")
            .unwrap()
            .module = id.into();
        let before = document.clone();
        apply_legacy_world_selection(&mut document, &modules, WorldKind::Ecs).unwrap();
        assert_eq!(document, before);
        assert_eq!(modules.render_route(&document).unwrap().world.module, id);
    }

    #[test]
    fn selection_uses_active_world_metadata_and_ignores_disconnected_ecs() {
        let mut modules = ModuleRegistry::builtin();
        modules
            .register_world(
                world_descriptor(
                    "world.native_fixture",
                    "Native fixture",
                    "Not a built-in store",
                ),
                |_| {
                    Err(WorldError::Configuration(
                        "Selection must not construct a world".into(),
                    ))
                },
            )
            .unwrap();
        let mut document = module_engine_core::demo_document(WorldKind::Objects);
        document.root.nodes.push(make_node(
            "archived",
            "world.ecs",
            "Archived",
            [0., 0.],
            serde_json::json!({}),
        ));
        assert_eq!(
            selected_world_kind(&document, &modules).unwrap(),
            WorldKind::Objects
        );
        let mut active_only = document.clone();
        active_only.root.nodes.retain(|node| node.id != "archived");
        assert!(engine_structure_eq(
            &modules,
            &document.root,
            &active_only.root
        ));
        assert!(graphics_only_change(&modules, &document, &active_only));
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "world")
            .unwrap()
            .module = "world.native_fixture".into();
        assert_eq!(
            selected_world_kind(&document, &modules).unwrap(),
            WorldKind::Custom
        );
        document.root.nodes.retain(|node| node.id != "archived");
        assert_eq!(
            selected_world_kind(&document, &modules).unwrap(),
            WorldKind::Custom
        );
    }
}
