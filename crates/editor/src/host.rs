//! One composition root used by the editor, CLI and project exporter.

use module_engine_core::{
    CompositionContext, GraphDocument, ModuleRegistry, ModuleRole, Node, WorldKind, demo_document,
};
use module_engine_vulkan::{PassRole, RenderPath};
#[cfg(any(test, feature = "verification"))]
use std::collections::BTreeMap;

pub fn registry() -> Result<ModuleRegistry, String> {
    registry_at(&module_engine_vulkan::resource_root())
}
/// The selected package supplies includes, DXC and cache paths even if the
/// executable was launched from another full source checkout.
pub fn registry_at(resource_root: &std::path::Path) -> Result<ModuleRegistry, String> {
    Ok(composition_at(resource_root)?.modules)
}

/// The installed native catalog is shared by palettes, authoring validation,
/// runtime preparation and exporters. Host-bound adapters only replace factories
/// of these same contracts; they do not construct a separate builtin catalog.
pub fn composition_at(resource_root: &std::path::Path) -> Result<CompositionContext, String> {
    #[cfg(test)]
    if let Some(composition) = world_fixture::composition_at(resource_root) {
        return Ok(composition);
    }
    module_engine_player::composition_at(resource_root)
}

pub(super) fn connected_renderer<'a>(
    document: &'a GraphDocument,
    registry: &ModuleRegistry,
) -> Option<&'a Node> {
    let mut outputs = document
        .root
        .nodes
        .iter()
        .filter(|node| registry.has_role(&node.module, ModuleRole::ViewportOutput));
    let output = outputs.next()?;
    if outputs.next().is_some() {
        return None;
    }
    let mut sources = document
        .root
        .edges
        .iter()
        .filter(|edge| edge.to_node == output.id && edge.to_port == "frame");
    let source = sources.next()?;
    if source.from_port != "frame" || sources.next().is_some() {
        return None;
    }
    let mut matches = document
        .root
        .nodes
        .iter()
        .filter(|node| node.id == source.from_node);
    let renderer = matches.next()?;
    (matches.next().is_none() && registry.is_renderer(&renderer.module)).then_some(renderer)
}

pub(crate) fn material_preview_renderer(
    registry: &ModuleRegistry,
) -> Result<Box<dyn module_engine_core::FrameRenderer>, String> {
    for descriptor in registry.descriptors() {
        if let Some(adapter) = registry.renderer_adapter(&descriptor.id)
            && let Some(renderer) = adapter.create_material_preview()?
        {
            return Ok(renderer);
        }
    }
    Err("The selected Engine has no material preview renderer".into())
}

pub fn validate_document_at(
    document: &GraphDocument,
    resource_root: &std::path::Path,
) -> Result<(), String> {
    let composition = composition_at(resource_root)?;
    let errors = composition
        .validate_document(document)
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == module_engine_core::Severity::Error)
        .map(|diagnostic| diagnostic.message)
        .collect::<Vec<_>>();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub fn validate_game_at(
    document: &GraphDocument,
    resource_root: &std::path::Path,
) -> Result<(), String> {
    composition_at(resource_root)?.validate_game(document)
}

pub fn asset_workspace_at(
    asset_root: &std::path::Path,
    protected: Vec<String>,
    resource_root: &std::path::Path,
    property_object_ids: Option<std::collections::BTreeSet<u64>>,
) -> Result<module_engine_project::AssetWorkspace, String> {
    let composition = composition_at(resource_root)?;
    let workspace = module_engine_project::AssetWorkspace::new(asset_root, protected)?
        .with_composition(composition.clone())
        .with_validator(move |candidate| composition.validate_game(candidate));
    Ok(match property_object_ids {
        Some(ids) => workspace.with_property_object_ids(ids),
        None => workspace,
    })
}

/// Resolve the selected game's active data using the same schemas as the
/// Inspector and runtime, retaining the author's original document separately.
pub fn prepare_game_at(
    document: &GraphDocument,
    resource_root: &std::path::Path,
) -> Result<module_engine_core::GameProject, String> {
    let composition = composition_at(resource_root)?;
    let game = document
        .game
        .as_ref()
        .ok_or("Project has no authored game")?;
    let activity = composition.activity(document)?;
    let asset_paths =
        module_engine_project::AssetManifest::from_value(&document.asset_manifest)?.asset_paths();
    let context = module_engine_core::ComponentValidationContext {
        scenes: &game.scenes,
        modules: &activity.modules,
        asset_paths: Some(&asset_paths),
        active_components: Some(&activity.components),
    };
    game.prepare_runtime_with_context(&composition.systems, &context)
}

pub fn component_asset_references(
    document: &GraphDocument,
    resource_root: &std::path::Path,
) -> Result<std::collections::BTreeSet<String>, String> {
    let Some(game) = &document.game else {
        return Ok(Default::default());
    };
    let composition = composition_at(resource_root)?;
    let activity = composition.activity(document)?;
    let asset_paths =
        module_engine_project::AssetManifest::from_value(&document.asset_manifest)?.asset_paths();
    let context = module_engine_core::ComponentValidationContext {
        scenes: &game.scenes,
        modules: &activity.modules,
        asset_paths: Some(&asset_paths),
        active_components: Some(&activity.components),
    };
    let mut references = std::collections::BTreeSet::new();
    for id in game.scenes.keys() {
        let entities = game.resolve_scene_with_context(id, &composition.systems, &context)?;
        references.extend(
            composition
                .systems
                .components()
                .asset_references(&entities, &activity.components)?,
        );
    }
    Ok(references)
}

pub fn active_game_entities_at(
    document: &GraphDocument,
    resource_root: &std::path::Path,
) -> Result<Vec<module_engine_core::GameEntity>, String> {
    let Some(game) = &document.game else {
        return Ok(vec![]);
    };
    let composition = composition_at(resource_root)?;
    let activity = composition.activity(document)?;
    let asset_paths =
        module_engine_project::AssetManifest::from_value(&document.asset_manifest)?.asset_paths();
    let context = module_engine_core::ComponentValidationContext {
        scenes: &game.scenes,
        modules: &activity.modules,
        asset_paths: Some(&asset_paths),
        active_components: Some(&activity.components),
    };
    let mut result = vec![];
    for id in game.scenes.keys() {
        for mut entity in game.resolve_scene_with_context(id, &composition.systems, &context)? {
            entity
                .components
                .retain(|name, _| activity.components.contains(name));
            result.push(entity);
        }
    }
    Ok(result)
}

pub fn gpu_document(kind: WorldKind, path: RenderPath) -> GraphDocument {
    let mut document = demo_document(kind);
    let registry = registry().expect("Valid template composition");
    let preset_id = match path {
        RenderPath::Forward => "forward",
        RenderPath::Deferred => "deferred",
    };
    if let Some((descriptor, preset)) = registry.descriptors().iter().find_map(|descriptor| {
        let adapter = registry.renderer_adapter(&descriptor.id)?;
        let preset = adapter
            .graph_presets()
            .iter()
            .find(|preset| preset.id == preset_id)?;
        Some((descriptor, preset))
    }) {
        let renderer = document
            .root
            .nodes
            .iter_mut()
            .find(|node| registry.is_renderer(&node.module))
            .expect("Demo renderer placeholder");
        renderer.module = descriptor.id.clone();
        renderer.label = descriptor.label.clone();
        renderer.subgraph = Some(Box::new((preset.build)()));
        document.name = format!(
            "{kind:?} / {path:?} / {}",
            descriptor.label.trim_end_matches(" renderer")
        );
    }
    crate::engine_profiles::finish_template(
        &mut document,
        crate::engine_profiles::ProfileKind::Neutral,
        &module_engine_vulkan::resource_root(),
    )
    .expect("Valid explicit neutral GPU template");
    document
}

/// A legacy graph gains an explicit Project surface before authoring/exporting.
/// Existing initialized declarations always remain authoritative.
pub fn ensure_authoring_configuration(document: &mut GraphDocument) {
    if !document.engine.initialized
        && let Ok(registry) = registry()
    {
        ensure_authoring_configuration_with_registry(document, &registry);
    }
}

pub(crate) fn ensure_authoring_configuration_with_registry(
    document: &mut GraphDocument,
    registry: &ModuleRegistry,
) {
    if document.engine.initialized {
        return;
    }
    document.engine.initialized = true;
    if let Some(graph) =
        connected_renderer(document, registry).and_then(|node| node.subgraph.as_deref())
    {
        let manifest_has_role = |node: &Node, role| {
            registry.descriptor(&node.module).is_some()
                && module_engine_vulkan::builtin_pass_role(&node.module) == Some(role)
        };
        let tone = graph.nodes.iter().find(|node| {
            manifest_has_role(node, PassRole::ToneMapping)
                && module_engine_vulkan::builtin_manifest(&node.module)
                    .is_some_and(|manifest| manifest.parameters.iter().any(|name| name == "mode"))
        });
        let aa = graph
            .nodes
            .iter()
            .find(|node| manifest_has_role(node, PassRole::SpatialAntialiasing));
        if let (Some(tone), Some(aa)) = (tone, aa) {
            document.engine.exposure =
                module_engine_core::default_renderer_exposure(&tone.id, &aa.id);
        }
    }
}

#[cfg(any(test, feature = "verification"))]
pub fn settings_demo_document(kind: WorldKind) -> GraphDocument {
    let mut document = gpu_document(kind, RenderPath::Deferred);
    ensure_authoring_configuration(&mut document);
    document.name = "ModuleEngine / configurable Project + component properties".into();
    document.engine.enabled_modules.insert("game.motion".into());
    document
        .properties
        .active
        .components
        .entry(1)
        .or_default()
        .insert(
            "game.motion".into(),
            BTreeMap::from([("game.motion.speed".into(), serde_json::json!(1.0))]),
        );
    let source = r#"fn update(ctx: &mut ScriptContext) {
    // These fields are supplied only while this object has the active component.
    if let Some(speed) = ctx.component_property(1, "game.motion", "game.motion.speed")
        .and_then(|value| value.as_f64()) {
        let x = 0.35 + (ctx.time * speed).sin() as f32;
        ctx.set_position(1, [x, 0.25, 0.0]);
        ctx.set_color(1, [245, 75, 125, 255]);
    }
}
"#;
    document
        .custom_sources
        .insert("controller".into(), source.into());
    document.root.nodes.push(module_engine_core::make_node(
        "controller",
        "custom.rust.update",
        "Game motion logic",
        [620., 540.],
        serde_json::json!({"source_id":"controller"}),
    ));
    document.root.edges.push(module_engine_core::make_edge(
        "controller",
        "world",
        "world",
        "commands",
    ));
    document.root.edges.push(module_engine_core::make_edge(
        "controller",
        "render",
        "renderer",
        "commands",
    ));
    crate::engine_profiles::finish_template(
        &mut document,
        crate::engine_profiles::ProfileKind::Neutral,
        &module_engine_vulkan::resource_root(),
    )
    .expect("Valid explicit neutral settings template");
    document
}

#[cfg(test)]
pub(crate) mod world_fixture {
    use module_engine_core::{CompositionContext, ObjectsWorld, world_descriptor};
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };

    pub const ID: &str = "world.editor_fixture";
    static INSTALLATIONS: Mutex<std::collections::BTreeMap<PathBuf, CompositionContext>> =
        Mutex::new(std::collections::BTreeMap::new());

    pub struct Installation(PathBuf);

    impl Installation {
        pub fn at(root: &Path) -> Self {
            let composition = module_engine_player::composition_with(root, |modules, _| {
                modules.register_world(
                    world_descriptor(ID, "Editor fixture", "Native test provider"),
                    |_| {
                        Ok(Box::new(
                            ObjectsWorld::from_objects(vec![])
                                .map_err(module_engine_core::WorldError::Configuration)?,
                        ))
                    },
                )
            })
            .unwrap();
            Self::with_composition(root, composition)
        }

        pub fn with_composition(root: &Path, composition: CompositionContext) -> Self {
            let root = root.canonicalize().unwrap();
            let mut installed = INSTALLATIONS.lock().unwrap();
            assert!(!installed.contains_key(&root));
            installed.insert(root.clone(), composition);
            Self(root)
        }
    }

    impl Drop for Installation {
        fn drop(&mut self) {
            INSTALLATIONS.lock().unwrap().remove(&self.0);
        }
    }

    pub(super) fn composition_at(root: &Path) -> Option<CompositionContext> {
        let installed = INSTALLATIONS.lock().unwrap();
        if installed.is_empty() {
            return None;
        }
        installed
            .get(root)
            .cloned()
            .or_else(|| installed.get(&root.canonicalize().ok()?).cloned())
    }
}
