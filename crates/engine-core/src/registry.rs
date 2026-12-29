use crate::builtin_contracts::{SCENE_EXTRACT_ID, SCRIPT_SCALAR_ID, SCRIPT_UPDATE_ID};
use crate::{
    DefaultRendererAdapter, EcsWorld, FrameRenderer, GraphDocument, Node, ObjectsWorld,
    RendererAdapter, SoftwareRenderer, WorldCommand, WorldKind, WorldObject, WorldProvider,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

/// A named pin contract; type names are compared exactly, without implicit casts.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortDescriptor {
    pub name: String,
    pub data_type: String,
    pub required: bool,
}

/// Execution shape of a source-backed script node. The host binds its provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptMode {
    Scalar,
    Update,
}

/// Behavior declared by the installed module, independent of its persisted ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleRole {
    Renderer,
    SceneSource,
    ViewportOutput,
    ScriptRuntime(ScriptMode),
    /// Consumes the extended Core render component contracts.
    RenderComponents,
    ScalarValue,
    ClockTime,
    InterfaceInput,
    InterfaceOutput,
    /// The authored shader manifest declares the node's pins.
    ShaderManifestPorts,
    CompoundRenderer,
    SoftwareRasterizer,
}

/// The public contract of a registered source module.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModuleDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub inputs: Vec<PortDescriptor>,
    pub outputs: Vec<PortDescriptor>,
    #[serde(default)]
    pub properties: Vec<crate::PropertySchema>,
    /// Installation metadata. Project and delivery wire data retain exact IDs and pins.
    #[serde(skip)]
    pub roles: Vec<ModuleRole>,
}

impl ModuleDescriptor {
    pub fn has_role(&self, role: ModuleRole) -> bool {
        self.roles.contains(&role)
    }

    pub fn script_mode(&self) -> Option<ScriptMode> {
        self.roles.iter().find_map(|role| match role {
            ModuleRole::ScriptRuntime(mode) => Some(*mode),
            _ => None,
        })
    }

    fn with_roles(mut self, roles: impl IntoIterator<Item = ModuleRole>) -> Self {
        self.roles.extend(roles);
        self
    }
}

type WorldFactory =
    Arc<dyn Fn(&Value) -> Result<Box<dyn WorldProvider>, crate::WorldError> + Send + Sync>;
type RendererFactory = Arc<
    dyn Fn(&Node, &GraphDocument) -> Result<Box<dyn FrameRenderer>, crate::RendererError>
        + Send
        + Sync,
>;

/// Authored gameplay keeps its own ECS; compatible providers are projections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GameWorldPolicy {
    CanonicalEcs,
    Projection,
}

#[derive(Clone, Copy, Debug)]
pub struct WorldMetadata {
    pub kind: WorldKind,
    pub game_policy: GameWorldPolicy,
    pub validate_params: fn(&Value) -> Result<(), String>,
}
impl Default for WorldMetadata {
    fn default() -> Self {
        Self {
            kind: WorldKind::Custom,
            game_policy: GameWorldPolicy::Projection,
            validate_params: |_| Ok(()),
        }
    }
}

/// Authored source retained by a delivered graph node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliverySourceKind {
    Rust,
    Hlsl,
}

/// Installed source modules and their executable world factories.
///
/// A third world is registered in the application composition root through
/// [`Self::register_world`]; no change to graph validation or rendering is needed.
/// Other executable extension points are intentionally not implemented yet.
#[derive(Clone)]
pub struct ModuleRegistry {
    descriptors: Vec<ModuleDescriptor>,
    world_factories: BTreeMap<String, WorldFactory>,
    world_metadata: BTreeMap<String, WorldMetadata>,
    renderer_factories: BTreeMap<String, RendererFactory>,
    renderer_adapters: BTreeMap<String, Arc<dyn RendererAdapter>>,
    delivery_sources: BTreeMap<String, DeliverySourceKind>,
    versions: BTreeMap<String, String>,
    capability_metadata: BTreeMap<String, crate::CapabilityMetadata>,
}

impl Default for ModuleRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ModuleRegistry {
    pub(crate) fn builtin_ref() -> &'static Self {
        static REGISTRY: OnceLock<ModuleRegistry> = OnceLock::new();
        REGISTRY.get_or_init(Self::builtin)
    }

    /// Create the installed source registry for this prototype.
    pub fn builtin() -> Self {
        Self::build_builtin::<true>()
    }

    /// Core providers for a native application that does not use script nodes.
    /// Script contracts, delivery sources and metadata are omitted together.
    pub fn builtin_without_scripts() -> Self {
        Self::build_builtin::<false>()
    }

    fn build_builtin<const SCRIPTS: bool>() -> Self {
        let mut registry = Self {
            descriptors: vec![],
            world_factories: BTreeMap::new(),
            world_metadata: BTreeMap::new(),
            renderer_factories: BTreeMap::new(),
            renderer_adapters: BTreeMap::new(),
            delivery_sources: BTreeMap::new(),
            versions: BTreeMap::new(),
            capability_metadata: BTreeMap::new(),
        };
        registry.descriptors.extend([
            module(
                SCENE_EXTRACT_ID,
                "Scene extraction",
                "Extract neutral meshes and transforms from the selected World provider.",
                vec![pin("world", "World", true)],
                vec![pin("scene", "Scene3D", false)],
            )
            .with_roles([ModuleRole::SceneSource]),
            module(
                "render.software3d",
                "Software 3D",
                "Compound perspective renderer: inspect its actual rasterizer graph.",
                vec![pin("scene", "Scene3D", true)],
                vec![pin("frame", "Frame3D", false)],
            )
            .with_roles([ModuleRole::Renderer, ModuleRole::CompoundRenderer]),
            module(
                "render.rasterize",
                "Depth rasterizer",
                "CPU triangle rasterization with perspective projection and a depth buffer.",
                vec![pin("scene", "Scene3D", true)],
                vec![pin("frame", "Frame3D", false)],
            )
            .with_roles([ModuleRole::SoftwareRasterizer]),
            module(
                "viewport.output",
                "Viewport",
                "Present the connected rendered frame.",
                vec![pin("frame", "Frame3D", true)],
                vec![],
            )
            .with_roles([ModuleRole::ViewportOutput]),
            module(
                "scalar.value",
                "Scalar",
                "A numeric source. Parameter: value.",
                vec![],
                vec![pin("value", "Scalar", false)],
            )
            .with_roles([ModuleRole::ScalarValue]),
            module(
                "clock.time",
                "Time",
                "Host simulation time in seconds, evaluated by the scalar host.",
                vec![],
                vec![pin("value", "Scalar", false)],
            )
            .with_roles([ModuleRole::ClockTime]),
        ]);
        if SCRIPTS {
            registry.descriptors.push(
                module(
                    SCRIPT_SCALAR_ID,
                    "Custom Rust",
                    "Host-evaluated supported Rust expressions; unsupported source remains explicit.",
                    vec![pin("time", "Scalar", false), pin("base", "Scalar", false)],
                    vec![pin("value", "Scalar", false)],
                )
                .with_roles([ModuleRole::ScriptRuntime(ScriptMode::Scalar)]),
            );
        }
        registry.descriptors.extend([
            module(
                "interface.input",
                "Interface input",
                "Nested input. Parameters: parent port, data_type; output pin is value.",
                vec![],
                vec![],
            )
            .with_roles([ModuleRole::InterfaceInput]),
            module(
                "interface.output",
                "Interface output",
                "Nested output. Parameters: parent port, data_type; input pin is value.",
                vec![],
                vec![],
            )
            .with_roles([ModuleRole::InterfaceOutput]),
        ]);
        registry.renderer_factories.insert(
            "render.software3d".into(),
            Arc::new(|_, _| Ok(Box::new(SoftwareRenderer))),
        );
        registry.renderer_adapters.insert(
            "render.software3d".into(),
            Arc::new(crate::backend::SoftwareRendererAdapter),
        );
        if SCRIPTS {
            registry.descriptors.push(module(
                SCRIPT_UPDATE_ID,
                "Custom update",
                "Compiled Rust produces portable world and renderer commands for the current frame.",
                vec![],
                vec![
                    pin("world", "WorldCommands", false),
                    pin("render", "RenderCommands", false),
                ],
            ).with_roles([ModuleRole::ScriptRuntime(ScriptMode::Update)]));
            for id in [SCRIPT_SCALAR_ID, SCRIPT_UPDATE_ID] {
                registry
                    .declare_delivery_source(id, DeliverySourceKind::Rust)
                    .expect("registered built-in source module");
            }
        }
        registry
            .register_module(crate::motion_property_module())
            .expect("unique gameplay schema module");
        registry
            .register_world_with_metadata(
                world_descriptor(
                    "world.objects",
                    "Object tree",
                    "Owned recursive object hierarchy with per-object transforms and children.",
                ),
                WorldMetadata {
                    kind: WorldKind::Objects,
                    game_policy: GameWorldPolicy::Projection,
                    validate_params: require_empty_world_params,
                },
                |params| {
                    require_empty_world_params(params).map_err(crate::WorldError::Configuration)?;
                    Ok(Box::new(ObjectsWorld::demo()))
                },
            )
            .expect("unique built-in Object world");
        registry
            .register_world_with_metadata(
                world_descriptor(
                    "world.ecs",
                    "ECS tables",
                    "Entity IDs and separate Transform, Parent, Color and Motion component tables.",
                ),
                WorldMetadata {
                    kind: WorldKind::Ecs,
                    game_policy: GameWorldPolicy::CanonicalEcs,
                    validate_params: require_empty_world_params,
                },
                |params| {
                    require_empty_world_params(params).map_err(crate::WorldError::Configuration)?;
                    Ok(Box::new(EcsWorld::demo()))
                },
            )
            .expect("unique built-in ECS world");
        for descriptor in &registry.descriptors {
            registry
                .versions
                .entry(descriptor.id.clone())
                .or_insert_with(|| env!("CARGO_PKG_VERSION").into());
        }
        use crate::{
            CapabilityConfiguration as Route, CapabilityKind as Kind, CapabilityOwner as Owner,
        };
        for (id, owner, kind, routes) in [
            (
                SCENE_EXTRACT_ID,
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph],
            ),
            (
                "render.software3d",
                Owner::Engine,
                Kind::Renderer,
                vec![Route::RootGraph],
            ),
            (
                "render.rasterize",
                Owner::Engine,
                Kind::RenderPass,
                vec![Route::RootGraph],
            ),
            (
                "viewport.output",
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph],
            ),
            (
                "scalar.value",
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph],
            ),
            (
                "clock.time",
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph],
            ),
            (
                SCRIPT_SCALAR_ID,
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph, Route::RustSource],
            ),
            (
                "interface.input",
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph, Route::RenderGraph],
            ),
            (
                "interface.output",
                Owner::Engine,
                Kind::SourceContract,
                vec![Route::RootGraph, Route::RenderGraph],
            ),
            (
                SCRIPT_UPDATE_ID,
                Owner::Engine,
                Kind::ExecutableSystem,
                vec![Route::RootGraph, Route::ExecutionGraph, Route::RustSource],
            ),
            (
                "game.motion",
                Owner::Project,
                Kind::ComponentData,
                vec![Route::ComponentFields],
            ),
            (
                "world.objects",
                Owner::Engine,
                Kind::WorldStorage,
                vec![Route::RootGraph],
            ),
            (
                "world.ecs",
                Owner::Engine,
                Kind::WorldStorage,
                vec![Route::RootGraph],
            ),
        ] {
            if !SCRIPTS && matches!(id, SCRIPT_SCALAR_ID | SCRIPT_UPDATE_ID) {
                continue;
            }
            let descriptor = registry
                .descriptor(id)
                .expect("Installed built-in contract");
            let metadata = crate::CapabilityMetadata::new(
                &descriptor.label,
                &descriptor.description,
                owner,
                kind,
                env!("CARGO_PKG_NAME"),
            )
            .configured_by(routes);
            registry
                .describe_module(id, metadata)
                .expect("Consistent built-in source metadata");
        }
        registry
    }

    /// Contracts in stable insertion order for palette and documentation.
    pub fn descriptors(&self) -> &[ModuleDescriptor] {
        &self.descriptors
    }

    /// Look up the contract of an installed module.
    pub fn descriptor(&self, id: &str) -> Option<&ModuleDescriptor> {
        self.descriptors.iter().find(|d| d.id == id)
    }

    pub fn has_role(&self, id: &str, role: ModuleRole) -> bool {
        self.descriptor(id)
            .is_some_and(|descriptor| descriptor.has_role(role))
    }

    pub fn script_mode(&self, id: &str) -> Option<ScriptMode> {
        self.descriptor(id)?.script_mode()
    }

    pub fn module_version(&self, id: &str) -> Option<&str> {
        self.versions.get(id).map(String::as_str)
    }
    pub fn describe_module(
        &mut self,
        id: &str,
        metadata: crate::CapabilityMetadata,
    ) -> Result<(), String> {
        if self.descriptor(id).is_none() {
            return Err(format!("Cannot describe uninstalled source module '{id}'"));
        }
        crate::capabilities::describe_capability(&mut self.capability_metadata, id, metadata)
    }
    pub fn capability_metadata(&self, id: &str) -> Option<&crate::CapabilityMetadata> {
        self.capability_metadata.get(id)
    }
    pub fn set_module_version(&mut self, id: &str, version: &str) -> Result<(), String> {
        if self.descriptor(id).is_none() || version.trim().is_empty() {
            return Err("Version needs an installed module and a nonempty value".into());
        }
        self.versions.insert(id.into(), version.into());
        Ok(())
    }

    /// Register a compiled-in provider from application or plugin source.
    ///
    /// The descriptor must expose exactly one output named world of type World;
    /// inputs may only contain the optional Scalar speed pin used by the host.
    /// The factory receives the node's JSON parameters. Duplicate IDs are errors.
    /// Dynamic binary loading and arbitrary renderer replacement are future work.
    pub fn register_world<F>(
        &mut self,
        descriptor: ModuleDescriptor,
        factory: F,
    ) -> Result<(), String>
    where
        F: Fn(&Value) -> Result<Box<dyn WorldProvider>, crate::WorldError> + Send + Sync + 'static,
    {
        self.register_world_with_metadata(descriptor, WorldMetadata::default(), factory)
    }

    pub fn register_world_with_metadata<F>(
        &mut self,
        descriptor: ModuleDescriptor,
        metadata: WorldMetadata,
        factory: F,
    ) -> Result<(), String>
    where
        F: Fn(&Value) -> Result<Box<dyn WorldProvider>, crate::WorldError> + Send + Sync + 'static,
    {
        if metadata.game_policy == GameWorldPolicy::CanonicalEcs && metadata.kind != WorldKind::Ecs
        {
            return Err("Canonical ECS policy requires ECS world kind".into());
        }
        for schema in &descriptor.properties {
            crate::validate_property_schema(schema)?;
        }
        if descriptor.id.trim().is_empty() || self.descriptor(&descriptor.id).is_some() {
            return Err(format!(
                "Module '{}' is empty or already registered",
                descriptor.id
            ));
        }
        if descriptor.outputs.len() != 1
            || descriptor.outputs[0].name != "world"
            || descriptor.outputs[0].data_type != "World"
        {
            return Err("World provider must expose one world:World output".into());
        }
        if descriptor.inputs.iter().any(|p| {
            !((p.name == "speed" && p.data_type == "Scalar")
                || (p.name == "commands" && p.data_type == "WorldCommands"))
                || p.required
        }) || descriptor.inputs.len() > 2
        {
            return Err(
                "World provider supports optional speed:Scalar and commands:WorldCommands inputs"
                    .into(),
            );
        }
        self.world_factories
            .insert(descriptor.id.clone(), Arc::new(factory));
        self.world_metadata.insert(descriptor.id.clone(), metadata);
        self.versions
            .insert(descriptor.id.clone(), env!("CARGO_PKG_VERSION").into());
        self.descriptors.push(descriptor);
        Ok(())
    }

    /// Whether a contract has an installed executable world implementation.
    pub fn is_world_provider(&self, id: &str) -> bool {
        self.world_factories.contains_key(id)
    }
    pub fn world_metadata(&self, id: &str) -> Option<&WorldMetadata> {
        self.world_metadata.get(id)
    }

    /// Find the default installed provider for a kind in installation order.
    pub fn world_module_for_kind(&self, kind: WorldKind) -> Option<&str> {
        self.descriptors().iter().find_map(|descriptor| {
            self.world_metadata(&descriptor.id)
                .filter(|metadata| metadata.kind == kind)
                .map(|_| descriptor.id.as_str())
        })
    }

    /// Register an executable source renderer and its visible external contract.
    pub fn register_renderer<F>(
        &mut self,
        descriptor: ModuleDescriptor,
        factory: F,
    ) -> Result<(), String>
    where
        F: Fn(&Node, &GraphDocument) -> Result<Box<dyn FrameRenderer>, crate::RendererError>
            + Send
            + Sync
            + 'static,
    {
        self.register_renderer_with_adapter(descriptor, DefaultRendererAdapter, factory)
    }

    pub fn register_renderer_with_adapter<A, F>(
        &mut self,
        mut descriptor: ModuleDescriptor,
        adapter: A,
        factory: F,
    ) -> Result<(), String>
    where
        A: RendererAdapter + 'static,
        F: Fn(&Node, &GraphDocument) -> Result<Box<dyn FrameRenderer>, crate::RendererError>
            + Send
            + Sync
            + 'static,
    {
        if descriptor.outputs.len() != 1
            || descriptor.outputs[0].name != "frame"
            || descriptor.outputs[0].data_type != "Frame3D"
            || !descriptor
                .inputs
                .iter()
                .any(|p| p.name == "scene" && p.data_type == "Scene3D" && p.required)
        {
            return Err("Renderer must expose scene:Scene3D and frame:Frame3D".into());
        }
        if !descriptor.has_role(ModuleRole::Renderer) {
            descriptor.roles.push(ModuleRole::Renderer);
        }
        let id = descriptor.id.clone();
        self.register_module(descriptor)?;
        self.renderer_factories
            .insert(id.clone(), Arc::new(factory));
        self.renderer_adapters.insert(id, Arc::new(adapter));
        Ok(())
    }

    /// Register a pass contract. Its parent renderer owns execution.
    pub fn register_module(&mut self, descriptor: ModuleDescriptor) -> Result<(), String> {
        if descriptor
            .roles
            .iter()
            .filter(|role| matches!(role, ModuleRole::ScriptRuntime(_)))
            .count()
            > 1
        {
            return Err(format!(
                "Module '{}' declares multiple script modes",
                descriptor.id
            ));
        }
        for schema in &descriptor.properties {
            crate::validate_property_schema(schema)?;
        }
        if descriptor.id.trim().is_empty() || self.descriptor(&descriptor.id).is_some() {
            return Err(format!(
                "Module '{}' is empty or already registered",
                descriptor.id
            ));
        }
        self.versions
            .insert(descriptor.id.clone(), env!("CARGO_PKG_VERSION").into());
        self.descriptors.push(descriptor);
        Ok(())
    }

    pub fn declare_delivery_source(
        &mut self,
        id: &str,
        kind: DeliverySourceKind,
    ) -> Result<(), String> {
        if self.descriptor(id).is_none() || self.delivery_sources.contains_key(id) {
            return Err(format!(
                "Delivery source requires a registered module and unique declaration: '{id}'"
            ));
        }
        self.delivery_sources.insert(id.into(), kind);
        Ok(())
    }

    pub fn delivery_source(&self, id: &str) -> Option<DeliverySourceKind> {
        self.delivery_sources.get(id).copied()
    }

    pub fn is_renderer(&self, id: &str) -> bool {
        self.renderer_factories.contains_key(id)
    }

    pub fn renderer_adapter(&self, id: &str) -> Option<&dyn RendererAdapter> {
        self.renderer_adapters
            .get(id)
            .map(|adapter| adapter.as_ref())
    }

    pub fn validate_renderer_controls(
        &self,
        node: &Node,
        document: &GraphDocument,
        controls: &crate::RenderOverrides,
    ) -> Result<(), crate::RendererError> {
        self.renderer_adapter(&node.module)
            .ok_or_else(|| crate::RendererError::MissingRenderer(node.module.clone()))?
            .validate_controls_with_registry(node, document, controls, self)
    }

    pub fn create_renderer(
        &self,
        node: &Node,
        document: &GraphDocument,
    ) -> Result<Box<dyn FrameRenderer>, crate::RendererError> {
        self.validate_renderer_controls(node, document, &crate::RenderOverrides::default())?;
        self.renderer_factories
            .get(&node.module)
            .ok_or_else(|| crate::RendererError::MissingRenderer(node.module.clone()))?(
            node, document,
        )
    }

    pub fn create_world(
        &self,
        id: &str,
        params: &Value,
    ) -> Result<Box<dyn WorldProvider>, crate::WorldError> {
        (self
            .world_metadata(id)
            .ok_or_else(|| crate::WorldError::MissingProvider(id.to_owned()))?
            .validate_params)(params)
        .map_err(crate::WorldError::Configuration)?;
        self.world_factories
            .get(id)
            .ok_or_else(|| crate::WorldError::MissingProvider(id.to_owned()))?(params)
    }

    /// Build a fresh authored compatibility projection, replacing factory demo
    /// objects atomically and checking the exact scene before acceptance.
    pub fn create_game_world(
        &self,
        node: &Node,
        objects: Vec<WorldObject>,
    ) -> Result<Box<dyn WorldProvider>, crate::WorldError> {
        if self
            .world_metadata(&node.module)
            .ok_or_else(|| crate::WorldError::MissingProvider(node.module.clone()))?
            .game_policy
            == GameWorldPolicy::CanonicalEcs
        {
            return Err(crate::WorldError::Configuration(
                "Canonical ECS gameplay does not create a secondary provider".into(),
            ));
        }
        if node.subgraph.is_some() || objects.iter().any(|object| object.id == 0) {
            return Err(crate::WorldError::Configuration(
                "Authored world needs a flat module and nonzero object IDs".into(),
            ));
        }
        crate::validate_world_commands(&objects, &[]).map_err(crate::WorldError::Commands)?;
        let mut provider = self.create_world(&node.module, &node.params)?;
        let previous = provider.objects()?;
        crate::validate_world_commands(&previous, &[]).map_err(crate::WorldError::Commands)?;
        let mut commands: Vec<_> = previous
            .iter()
            .filter(|object| object.parent.is_none())
            .map(|object| WorldCommand::Remove { id: object.id })
            .collect();
        commands.extend(
            objects
                .iter()
                .cloned()
                .map(|object| WorldCommand::Spawn { object }),
        );
        provider.validate_commands(&commands)?;
        provider.apply_commands(&commands)?;
        let loaded = provider.objects()?;
        crate::validate_world_commands(&loaded, &[]).map_err(crate::WorldError::Commands)?;
        let as_map = |objects: Vec<WorldObject>| {
            objects
                .into_iter()
                .map(|object| (object.id, object))
                .collect::<BTreeMap<_, _>>()
        };
        if loaded.len() != objects.len() || as_map(loaded) != as_map(objects) {
            return Err(crate::WorldError::Configuration(
                "World factory did not load the exact authored objects".into(),
            ));
        }
        Ok(provider)
    }
}

/// Standard contract for a source world module; labels/descriptions remain yours.
pub fn world_descriptor(id: &str, label: &str, description: &str) -> ModuleDescriptor {
    module(
        id,
        label,
        description,
        vec![
            pin("speed", "Scalar", false),
            pin("commands", "WorldCommands", false),
        ],
        vec![pin("world", "World", false)],
    )
}

fn require_empty_world_params(params: &Value) -> Result<(), String> {
    if params.is_null() || params.as_object().is_some_and(|o| o.is_empty()) {
        Ok(())
    } else {
        Err("Built-in worlds do not support parameters yet; expected {}".into())
    }
}

fn pin(name: &str, data_type: &str, required: bool) -> PortDescriptor {
    PortDescriptor {
        name: name.into(),
        data_type: data_type.into(),
        required,
    }
}

fn module(
    id: &str,
    label: &str,
    description: &str,
    inputs: Vec<PortDescriptor>,
    outputs: Vec<PortDescriptor>,
) -> ModuleDescriptor {
    ModuleDescriptor {
        id: id.into(),
        label: label.into(),
        description: description.into(),
        inputs,
        outputs,
        properties: vec![],
        roles: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Camera, DefaultRendererAdapter, GameWorldPolicy, Graph, RenderControlTargets,
        RenderOverrides, RendererPerformance, Runtime, SceneSnapshot, Transform, demo_document,
        make_node, renderer_node_configuration,
    };
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn render_descriptor(id: &str) -> ModuleDescriptor {
        module(
            id,
            "Source CPU renderer",
            "Independent source renderer",
            vec![pin("scene", "Scene3D", true)],
            vec![pin("frame", "Frame3D", false)],
        )
    }
    struct CpuRenderer {
        tint: u8,
        renders: u64,
    }
    impl FrameRenderer for CpuRenderer {
        fn render(
            &mut self,
            scene: &SceneSnapshot,
            camera: Camera,
            width: usize,
            height: usize,
            _: &RenderOverrides,
        ) -> Result<crate::Frame, crate::RendererError> {
            self.renders += 1;
            let mut frame = crate::render_scene(scene, width, height, camera);
            for pixel in frame.rgba.as_chunks_mut::<4>().0 {
                pixel[0] = pixel[0].saturating_add(self.tint);
            }
            Ok(frame)
        }
        fn backend_name(&self) -> &str {
            "Source CPU"
        }
        fn performance(&self) -> RendererPerformance {
            RendererPerformance {
                render_calls: self.renders,
                ..Default::default()
            }
        }
    }
    struct Metadata {
        revision: Arc<AtomicU64>,
    }
    impl RendererAdapter for Metadata {
        fn dependency_revision(
            &self,
            _: &Node,
            _: &GraphDocument,
        ) -> Result<u64, crate::RendererError> {
            let revision = self.revision.load(Ordering::SeqCst);
            if revision == 0 {
                Err(crate::RendererError::Unavailable(
                    "Missing source dependency",
                ))
            } else {
                Ok(revision)
            }
        }
        fn control_targets(
            &self,
            _: &Node,
            _: &GraphDocument,
        ) -> Result<Option<RenderControlTargets>, crate::RendererError> {
            Ok(Some(RenderControlTargets {
                controls: BTreeSet::from(["tint".into()]),
                resources: BTreeSet::from(["frame".into()]),
            }))
        }
    }

    #[test]
    fn failed_factory_keeps_metadata_and_dependency_repair_without_creating_a_device() {
        let mut registry = ModuleRegistry::builtin();
        let revisions = Arc::new(AtomicU64::new(0));
        let factories = Arc::new(AtomicU64::new(0));
        let built = factories.clone();
        registry
            .register_renderer_with_adapter(
                render_descriptor("render.source"),
                Metadata {
                    revision: revisions.clone(),
                },
                move |_, _| {
                    built.fetch_add(1, Ordering::SeqCst);
                    Err(crate::RendererError::Unavailable(
                        "Injected device preparation failure",
                    ))
                },
            )
            .unwrap();
        let document = demo_document(WorldKind::Ecs);
        let node = make_node("source", "render.source", "Source", [1., 2.], json!({}));
        let adapter = registry.renderer_adapter(&node.module).unwrap();
        let key = adapter.configuration_key(&node, &document);
        assert!(adapter.dependency_revision(&node, &document).is_err());
        assert_eq!(factories.load(Ordering::SeqCst), 0);
        assert!(registry.create_renderer(&node, &document).is_err());
        assert_eq!(factories.load(Ordering::SeqCst), 1);
        revisions.store(7, Ordering::SeqCst);
        assert_eq!(adapter.dependency_revision(&node, &document).unwrap(), 7);
        assert_eq!(adapter.configuration_key(&node, &document), key);
        assert!(
            adapter
                .control_targets(&node, &document)
                .unwrap()
                .unwrap()
                .controls
                .contains("tint")
        );
        assert_eq!(factories.load(Ordering::SeqCst), 1);
        let mut controls = RenderOverrides::default();
        controls.enabled.insert("unsupported".into(), true);
        assert!(
            adapter
                .validate_controls(&node, &document, &controls)
                .is_err()
        );
        assert!(
            DefaultRendererAdapter
                .validate_controls(&node, &document, &controls)
                .is_err()
        );
    }

    #[test]
    fn executable_configuration_keys_ignore_layout_but_keep_nested_parameters_and_sources() {
        let mut document = demo_document(WorldKind::Ecs);
        let mut node = make_node(
            "renderer",
            "render.source",
            "Old label",
            [1., 2.],
            json!({"quality":2}),
        );
        node.subgraph = Some(Box::new(Graph {
            nodes: vec![make_node(
                "custom",
                SCRIPT_SCALAR_ID,
                "Custom",
                [8., 9.],
                json!({"source_id":"effect","code_layout":{"x":4},"code_layout_keys":["x"]}),
            )],
            edges: vec![],
        }));
        let original = renderer_node_configuration(&node);
        let original_key = DefaultRendererAdapter.configuration_key(&node, &document);
        node.label = "Moved".into();
        node.position = [99., 100.];
        let child = &mut node.subgraph.as_mut().unwrap().nodes[0];
        child.label = "Renamed".into();
        child.position = [-4., 8.];
        child.params["code_layout"] = json!({"x":99});
        assert_eq!(renderer_node_configuration(&node), original);
        assert_eq!(
            DefaultRendererAdapter.configuration_key(&node, &document),
            original_key
        );
        document
            .shader_sources
            .insert("effect".into(), "changed executable source".into());
        assert_ne!(
            DefaultRendererAdapter.configuration_key(&node, &document),
            original_key
        );
        node.subgraph.as_mut().unwrap().nodes[0].params["source_id"] = json!("different");
        assert_ne!(renderer_node_configuration(&node), original);

        let mut registry = ModuleRegistry::builtin();
        let mut alias = registry.descriptor(SCRIPT_SCALAR_ID).unwrap().clone();
        alias.id = "fixture.script-source".into();
        registry.register_module(alias).unwrap();
        let adapter = Metadata {
            revision: Arc::new(AtomicU64::new(0)),
        };
        let child = &mut node.subgraph.as_mut().unwrap().nodes[0];
        child.module = "fixture.script-source".into();
        let baseline = node.clone();
        node.subgraph.as_mut().unwrap().nodes[0].params["code_layout"] = json!({"x": 105});
        assert!(
            baseline
                .subgraph
                .as_ref()
                .unwrap()
                .execution_eq_with_registry(node.subgraph.as_ref().unwrap(), &registry)
        );
        assert_eq!(
            adapter.configuration_key_with_registry(&baseline, &document, &registry),
            adapter.configuration_key_with_registry(&node, &document, &registry)
        );
        node.subgraph.as_mut().unwrap().nodes[0].params["source_id"] = json!("semantic-edit");
        assert_ne!(
            adapter.configuration_key_with_registry(&baseline, &document, &registry),
            adapter.configuration_key_with_registry(&node, &document, &registry)
        );
    }

    #[test]
    fn explicit_routes_and_headless_world_selection_never_call_registered_factories() {
        let mut registry = ModuleRegistry::builtin();
        let calls = Arc::new(AtomicU64::new(0));
        let built = calls.clone();
        registry
            .register_renderer(render_descriptor("render.source"), move |_, _| {
                built.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(CpuRenderer {
                    tint: 0,
                    renders: 0,
                }))
            })
            .unwrap();
        let built = calls.clone();
        registry
            .register_world(
                world_descriptor("world.source", "Source", "Independent world"),
                move |_| {
                    built.fetch_add(1, Ordering::SeqCst);
                    Ok(Box::new(ObjectsWorld::demo()))
                },
            )
            .unwrap();
        let mut document = demo_document(WorldKind::Ecs);
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "world")
            .unwrap()
            .module = "world.source".into();
        let renderer = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "render.source".into();
        renderer.subgraph = None;
        document.root.nodes.insert(
            0,
            make_node("unused", "render.software3d", "Unused", [0.; 2], json!({})),
        );
        let route = registry.render_route(&document).unwrap();
        assert_eq!(route.renderer.id, "renderer");
        assert_eq!(route.world.module, "world.source");
        document.root.nodes.rotate_left(2);
        assert_eq!(
            registry.render_route(&document).unwrap().renderer.module,
            "render.source"
        );
        let mut headless = document.clone();
        headless.root.nodes.retain(|node| node.id == "world");
        headless.root.edges.clear();
        assert_eq!(
            registry.world_node(&headless, "world").unwrap().module,
            "world.source"
        );
        assert!(registry.render_route(&headless).is_err());
        document
            .root
            .edges
            .retain(|edge| edge.to_node != "viewport");
        assert!(registry.render_route(&document).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let mut duplicated = demo_document(WorldKind::Ecs);
        duplicated.root.edges.push(duplicated.root.edges[2].clone());
        assert!(registry.render_route(&duplicated).is_err());
    }

    #[test]
    fn authored_projection_resets_factory_content_checks_exact_objects_and_keeps_canonical_policy()
    {
        let mut registry = ModuleRegistry::builtin();
        registry
            .register_world(
                world_descriptor("world.source", "Source", "Independent editable projection"),
                |_| Ok(Box::new(ObjectsWorld::demo())),
            )
            .unwrap();
        let node = make_node("world", "world.source", "Source", [0.; 2], json!({}));
        let objects = vec![
            WorldObject {
                id: 2,
                parent: Some(1),
                transform: Transform {
                    translation: [0., 2., 0.],
                    ..Default::default()
                },
                color: [2; 4],
            },
            WorldObject {
                id: 1,
                parent: None,
                transform: Transform::default(),
                color: [1; 4],
            },
        ];
        let mut loaded = registry
            .create_game_world(&node, objects.clone())
            .unwrap()
            .objects()
            .unwrap();
        loaded.sort_by_key(|object| object.id);
        assert_eq!(loaded, vec![objects[1].clone(), objects[0].clone()]);
        assert_eq!(
            registry.world_metadata("world.source").unwrap().kind,
            WorldKind::Custom
        );
        assert_eq!(
            registry
                .world_metadata("world.objects")
                .unwrap()
                .game_policy,
            GameWorldPolicy::Projection
        );
        let canonical = make_node("world", "world.ecs", "Canonical", [0.; 2], json!({}));
        assert_eq!(
            registry.world_metadata("world.ecs").unwrap().game_policy,
            GameWorldPolicy::CanonicalEcs
        );
        assert!(
            registry
                .create_game_world(&canonical, objects.clone())
                .is_err()
        );
        let mut invalid = objects.clone();
        invalid[0].parent = Some(999);
        assert!(registry.create_game_world(&node, invalid).is_err());
        struct IgnoresEdits;
        impl WorldProvider for IgnoresEdits {
            fn step(&mut self, _: f32, _: f32) {}
            fn snapshot(&self) -> SceneSnapshot {
                SceneSnapshot::default()
            }
            fn objects(&self) -> Result<Vec<WorldObject>, crate::WorldError> {
                Ok(vec![])
            }
            fn apply_commands(&mut self, _: &[WorldCommand]) -> Result<(), crate::WorldError> {
                Ok(())
            }
        }
        registry
            .register_world(
                world_descriptor("world.broken", "Broken", "Ignores object loading"),
                |_| Ok(Box::new(IgnoresEdits)),
            )
            .unwrap();
        let broken = make_node("world", "world.broken", "Broken", [0.; 2], json!({}));
        assert!(registry.create_game_world(&broken, objects).is_err());
    }

    #[test]
    fn registered_role_aliases_run_real_pixels_through_the_runtime() {
        let mut registry = ModuleRegistry::builtin();
        let factories = Arc::new(AtomicU64::new(0));
        let built = factories.clone();
        registry
            .register_renderer(render_descriptor("render.source"), move |node, _| {
                built.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(CpuRenderer {
                    tint: node.params["tint"].as_u64().unwrap_or_default() as u8,
                    renders: 0,
                }))
            })
            .unwrap();
        let mut document = demo_document(WorldKind::Ecs);
        let renderer = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "render.source".into();
        renderer.params = json!({"tint":37});
        renderer.subgraph = None;
        for (node_id, new_id) in [
            ("extract", "fixture.scene-source"),
            ("viewport", "fixture.present-frame"),
            ("speed", "fixture.script-scalar"),
        ] {
            let node = document
                .root
                .nodes
                .iter_mut()
                .find(|node| node.id == node_id)
                .unwrap();
            let mut descriptor = registry.descriptor(&node.module).unwrap().clone();
            descriptor.id = new_id.into();
            registry.register_module(descriptor).unwrap();
            node.module = new_id.into();
        }
        let composition =
            crate::CompositionContext::new(registry.clone(), crate::SystemRegistry::builtin())
                .unwrap();
        let profile = document.engine_lock.as_ref().unwrap().profile.clone();
        composition
            .capture_lock(&document, profile, Some(crate::SdkIdentity::current()))
            .unwrap()
            .apply_to(&mut document);
        let active = composition.activity(&document).unwrap();
        for id in [
            "render.source",
            "fixture.scene-source",
            "fixture.present-frame",
            "fixture.script-scalar",
        ] {
            assert!(active.modules.contains(id), "{id}");
        }
        assert!(active.components.contains("mesh"));
        assert!(
            composition
                .capture_lock(
                    &document,
                    document.engine_lock.as_ref().unwrap().profile.clone(),
                    None
                )
                .unwrap_err()
                .contains("explicit SDK identity")
        );
        composition
            .validate_lock(&document, Some(&crate::SdkIdentity::current()))
            .unwrap();
        let runtime = Runtime::from_document(&document, &registry).unwrap();
        assert_eq!(runtime.world_speed_source().as_deref(), Some("speed"));
        assert_eq!(runtime.backend_name(), "Source CPU");

        let mut invalid = document.clone();
        let extract = invalid
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "extract")
            .unwrap();
        let mut roleless = registry.descriptor(&extract.module).unwrap().clone();
        roleless.id = "fixture.scene-lookalike".into();
        roleless.roles.clear();
        extract.module.clone_from(&roleless.id);
        registry.register_module(roleless).unwrap();
        assert_eq!(
            registry.render_route(&invalid).err().unwrap(),
            "Input 'renderer.scene' requires a registered scene-source adapter, got 'fixture.scene-lookalike'"
        );
        let frame = runtime.render(64, 48, Camera::default()).unwrap();
        assert_eq!(frame.rgba.len(), 64 * 48 * 4);
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[0] >= 37)
        );
        assert_eq!(factories.load(Ordering::SeqCst), 1);
        let node = registry.render_route(&document).unwrap().renderer;
        let mut live = registry.create_renderer(node, &document).unwrap();
        live.set_detailed_stats(false);
        assert!(live.prepare_candidate(node, &document).unwrap().is_none());
        assert_eq!(live.performance().render_calls, 0);
        live.render(
            &runtime.snapshot(),
            Camera::default(),
            32,
            24,
            &RenderOverrides::default(),
        )
        .unwrap();
        assert_eq!(live.performance().render_calls, 1);
        assert_eq!(live.performance().pipeline_creations, 0);
    }
}
