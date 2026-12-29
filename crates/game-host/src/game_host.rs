//! Shared authored-game execution. Applications supply the installed composition.
#[cfg(test)]
#[path = "compat_tests.rs"]
mod compat_tests;
#[path = "player_settings.rs"]
mod player_settings;
#[cfg(test)]
#[path = "presentation_tests.rs"]
pub(crate) mod presentation_tests;
#[cfg(test)]
#[path = "render_extraction_tests.rs"]
mod render_extraction_tests;
#[path = "retained_presentation.rs"]
mod retained_presentation;
#[cfg(test)]
#[path = "test_support.rs"]
mod test_support;
use crate::activity::{ActivitySnapshot, BuildProgress};
use module_engine_content::ContentLibrary;
use module_engine_core::*;
use module_engine_host_services::{
    HostServiceContext, HostServiceRegistry, HostServices, PREFERENCES_STORAGE_SLOT,
};
use module_engine_script::{
    CompiledProgramStore, CompiledScript, JobLease, ScriptInput, ScriptRuntimeRegistry, ScriptTick,
};
use player_settings::PlayerSettingsState;
use retained_presentation::RetainedPresentation;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub enum RenderMode {
    Graph,
    /// The explicitly selected registered world is usable without a viewport.
    Headless {
        world_node: String,
    },
}
#[derive(Clone)]
pub struct HostOptions {
    pub asset_root: PathBuf,
    pub backend_root: Option<PathBuf>,
    pub compile_root: Option<PathBuf>,
    pub render: RenderMode,
    pub services: HostServiceRegistry,
    pub script_runtimes: ScriptRuntimeRegistry,
    pub services_enabled: bool,
}

impl HostOptions {
    fn build_gameplay_services(
        &self,
        requests: &[HostServiceRequest],
        context: &HostServiceContext<'_>,
    ) -> Result<HostServices, String> {
        match self.render {
            RenderMode::Graph => self
                .services
                .build(requests, context, self.services_enabled),
            RenderMode::Headless { .. } => {
                self.services
                    .build_headless_gameplay(requests, context, self.services_enabled)
            }
        }
    }
}

fn validate_host_contracts(
    composition: &CompositionContext,
    document: &GraphDocument,
    render: &RenderMode,
) -> Result<(), String> {
    let sdk = SdkIdentity::current();
    let bound_world = if document.engine_profile.is_some() {
        let profile = module_engine_project::EngineProfile::from_document(document)?;
        profile.validate_with_sdk(document, composition, Some(&sdk))?;
        profile.has_world_store_binding()
    } else {
        composition.validate_lock(document, Some(&sdk))?;
        false
    };
    if let RenderMode::Headless { world_node } = render {
        if bound_world {
            let selected = composition.modules.render_route(document)?.world;
            if selected.id != *world_node {
                return Err(format!(
                    "World input {WORLD_STORE_CONTRACT} is connected to '{}', not '{world_node}'",
                    selected.id
                ));
            }
        }
        let world = composition.modules.world_node(document, world_node)?;
        let activity = composition.activity(document)?;
        if !activity.modules.contains(&world.module) {
            return Err(format!(
                "Headless selected world '{}' must be active in the document; declare '{}' in engine.enabled_modules",
                world.id, world.module,
            ));
        }
        let installed = composition
            .modules
            .module_version(&world.module)
            .ok_or("Headless selected world is not installed")?;
        if document
            .module_versions
            .get(&world.module)
            .map(String::as_str)
            != Some(installed)
        {
            return Err(format!(
                "Headless selected world '{}' requires an exact implementation pin",
                world.module
            ));
        }
    }
    Ok(())
}
pub type ScriptSlot = Arc<Mutex<CompiledScript>>;
struct RenderPreparation {
    document: GraphDocument,
    receiver: mpsc::Receiver<Result<Box<dyn FrameRenderer>, String>>,
    progress: BuildProgress,
    dependencies: RendererDependencyWatch,
    _job: Option<JobLease>,
}
impl RenderPreparation {
    fn retire(mut self) {
        self._job.take();
        retire_in_background(self);
    }
}
impl Drop for RenderPreparation {
    fn drop(&mut self) {
        self._job.take();
        let receiver = std::mem::replace(&mut self.receiver, mpsc::channel().1);
        retire_in_background(receiver);
    }
}

fn retire_in_background(value: impl Send + 'static) {
    let _ = module_engine_script::spawn_job(move |_| drop(value));
}

fn check_preparation_cancelled(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Acquire) {
        Err("Game preparation cancelled".into())
    } else {
        Ok(())
    }
}

/// A bounded-frequency adapter dependency watch also retains failed states.
#[derive(Clone)]
pub struct RendererDependencyWatch {
    revision: Result<u64, String>,
    checked: Instant,
}
impl RendererDependencyWatch {
    pub fn new(document: &GraphDocument, modules: &ModuleRegistry) -> Self {
        Self {
            revision: Self::revision(document, modules),
            checked: Instant::now(),
        }
    }
    fn revision(document: &GraphDocument, modules: &ModuleRegistry) -> Result<u64, String> {
        let route = modules.render_route(document)?;
        modules
            .renderer_adapter(&route.renderer.module)
            .ok_or("Missing renderer adapter")?
            .dependency_revision(route.renderer, document)
            .map_err(String::from)
    }
    pub fn changed(&mut self, document: &GraphDocument, modules: &ModuleRegistry) -> bool {
        if self.checked.elapsed() < Duration::from_millis(250) {
            return false;
        }
        self.checked = Instant::now();
        let revision = Self::revision(document, modules);
        let changed = self.revision != revision;
        self.revision = revision;
        changed
    }
}
fn renderer_key(modules: &ModuleRegistry, document: &GraphDocument) -> Result<Value, String> {
    let route = modules.render_route(document)?;
    let adapter = modules
        .renderer_adapter(&route.renderer.module)
        .ok_or("Missing renderer adapter")?;
    Ok(json!([
        route.renderer.id,
        route.renderer.module,
        adapter.configuration_key_with_registry(route.renderer, document, modules)
    ]))
}
pub fn graphics_only_change(
    modules: &ModuleRegistry,
    previous: &GraphDocument,
    document: &GraphDocument,
) -> bool {
    let mut normalized = document.clone();
    normalized.shader_sources = previous.shader_sources.clone();
    normalized.engine.exposure = previous.engine.exposure.clone();
    normalized.project = previous.project.clone();
    normalize_renderer_nodes(modules, &previous.root, &mut normalized.root);
    previous.execution_eq_with_registry(&normalized, modules)
}
fn normalize_renderer_nodes(modules: &ModuleRegistry, previous: &Graph, graph: &mut Graph) {
    for (node, old) in graph.nodes.iter_mut().zip(&previous.nodes) {
        if node.module == old.module && modules.is_renderer(&node.module) {
            node.params = old.params.clone();
            node.subgraph = old.subgraph.clone();
        }
    }
}
pub fn engine_structure_eq(modules: &ModuleRegistry, previous: &Graph, graph: &Graph) -> bool {
    let mut normalized = graph.clone();
    normalize_renderer_nodes(modules, previous, &mut normalized);
    previous.execution_eq_with_registry(&normalized, modules)
}
fn retained_render_controls(
    modules: &ModuleRegistry,
    previous: &GraphDocument,
    document: &GraphDocument,
    controls: &RenderOverrides,
) -> Result<RenderOverrides, String> {
    let old = modules.render_route(previous)?;
    let new = modules.render_route(document)?;
    let old_targets = modules
        .renderer_adapter(&old.renderer.module)
        .ok_or("Missing renderer adapter")?
        .control_targets(old.renderer, previous)?;
    let new_targets = modules
        .renderer_adapter(&new.renderer.module)
        .ok_or("Missing renderer adapter")?
        .control_targets(new.renderer, document)?;
    let (Some(old), Some(new)) = (old_targets, new_targets) else {
        return Ok(controls.clone());
    };
    let removed_pass = |id: &str| old.controls.contains(id) && !new.controls.contains(id);
    let removed_resource = |id: &str| old.resources.contains(id) && !new.resources.contains(id);
    let mut retained = controls.clone();
    retained.parameters.retain(|id, _| !removed_pass(id));
    retained.enabled.retain(|id, _| !removed_pass(id));
    retained.resource_commands.retain(|command| match command {
        RenderResourceCommand::ClearResource { name, .. } => !removed_resource(name),
        RenderResourceCommand::CopyResource { from, to } => {
            !removed_resource(from) && !removed_resource(to)
        }
    });
    Ok(retained)
}
fn effective_render_controls(
    document: &GraphDocument,
    time: f64,
    controls: &RenderOverrides,
) -> Result<RenderOverrides, String> {
    let commands = project_commands(document, time)?
        .into_iter()
        .filter_map(|command| match command {
            ControlCommand::Render(c) => Some(c),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut effective = RenderOverrides::default();
    effective.apply_commands(&commands)?;
    for (pass, parameters) in &controls.parameters {
        effective
            .parameters
            .entry(pass.clone())
            .or_default()
            .extend(parameters.clone());
    }
    effective.enabled.extend(controls.enabled.clone());
    effective
        .resource_commands
        .extend(controls.resource_commands.clone());
    Ok(effective)
}
pub fn validate_render_settings(
    modules: &ModuleRegistry,
    document: &GraphDocument,
) -> Result<(), String> {
    let route = modules.render_route(document)?;
    modules.validate_renderer_controls(
        route.renderer,
        document,
        &effective_render_controls(document, 0., &RenderOverrides::default())?,
    )?;
    for group in document.engine.exposure.variants.values() {
        for variant in group.options.values() {
            let mut controls = RenderOverrides::default();
            controls.apply_commands(&variant.commands)?;
            modules.validate_renderer_controls(route.renderer, document, &controls)?;
        }
    }
    Ok(())
}
fn validate_candidate_controls(
    modules: &ModuleRegistry,
    document: &GraphDocument,
    controls: &RenderOverrides,
    time: f64,
) -> Result<(), String> {
    validate_render_settings(modules, document)?;
    let route = modules.render_route(document)?;
    modules
        .validate_renderer_controls(
            route.renderer,
            document,
            &effective_render_controls(document, time, controls)?,
        )
        .map_err(String::from)
}
fn service_requests(
    contributions: &[GameContribution],
    game: &GameProject,
) -> Result<Vec<HostServiceRequest>, String> {
    contributions.iter().try_fold(vec![], |mut result, c| {
        result.extend((c.service_requests)(game)?);
        Ok(result)
    })
}
fn preference_requests(
    game: &GameProject,
    gameplay: &[HostServiceRequest],
    registry: &HostServiceRegistry,
    enabled: bool,
) -> Result<Vec<HostServiceRequest>, String> {
    if !enabled && registry.provider(PREFERENCES_STORAGE_SLOT).is_none() {
        return Ok(Vec::new());
    }
    let request = registry.preferences_request(game)?;
    if let Some(preference) = &request
        && gameplay.iter().any(|service| {
            registry.canonical_id(&service.id) == preference.id
                && service.config.get("namespace") == preference.config.get("namespace")
                && service
                    .config
                    .get("slot")
                    .and_then(Value::as_str)
                    .unwrap_or("state")
                    == "player-settings"
        })
    {
        return Err(
            "Player preferences and gameplay persistence cannot own the same namespace/slot".into(),
        );
    }
    Ok(request.into_iter().collect())
}
#[cfg(feature = "history-probe")]
static HISTORY_SESSION_BUILDS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
#[cfg(feature = "history-probe")]
pub fn history_session_build_attempts() -> usize {
    HISTORY_SESSION_BUILDS.load(std::sync::atomic::Ordering::Relaxed)
}

fn build_session(
    game: GameProject,
    registry: SystemRegistry,
    context: &ComponentValidationContext<'_>,
    modules: &ModuleRegistry,
    world: &Node,
) -> Result<GameSession, String> {
    // Factories consume a fresh, filtered runtime clone. Authored node params
    // (including frozen Team execution) never become a derived-data cache.
    let game = game.prepare_runtime_with_context(&registry, context)?;
    let metadata = modules
        .world_metadata(&world.module)
        .ok_or("Missing world metadata")?;
    (metadata.validate_params)(&world.params)?;
    #[cfg(feature = "history-probe")]
    HISTORY_SESSION_BUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match metadata.game_policy {
        GameWorldPolicy::CanonicalEcs => {
            GameSession::new_with_registry_and_context(game, metadata.kind, registry, context)
        }
        GameWorldPolicy::Projection => {
            let modules = modules.clone();
            let world = world.clone();
            GameSession::new_with_world_factory_and_context(
                game,
                metadata.kind,
                registry,
                move |objects| {
                    modules
                        .create_game_world(&world, objects)
                        .map_err(String::from)
                },
                context,
            )
        }
    }
}
fn script_asset_paths(
    manifest: &Value,
    inputs: Option<&ScriptWorldInputs>,
) -> Result<BTreeMap<String, String>, String> {
    let Some(ids) = inputs.and_then(|inputs| inputs.resources.as_ref()) else {
        return Ok(module_engine_project::AssetManifest::from_value(manifest)?.asset_paths());
    };
    let mut paths = BTreeMap::new();
    for id in ids {
        let entry = manifest
            .get("assets")
            .and_then(|assets| assets.get(id))
            .ok_or_else(|| format!("Custom resource '{id}' is missing from asset_manifest"))?;
        let entry: module_engine_project::AssetEntry = serde_json::from_value(entry.clone())
            .map_err(|error| format!("Custom resource '{id}': {error}"))?;
        paths.insert(id.clone(), entry.path);
    }
    Ok(paths)
}

// The public registry can be backed by a caller's mutable document. The host
// publishes immutable generations to the same systems without a second deep copy.
struct RustSystem<D> {
    slot: ScriptSlot,
    document: Arc<Mutex<D>>,
    root: PathBuf,
    modules: ModuleRegistry,
    overrides: Arc<Mutex<RenderOverrides>>,
    settings: Arc<Mutex<PlayerSettingsState>>,
    instance: String,
    pending: Option<ScriptTick>,
    checkpoint: Option<(Value, RenderOverrides, PlayerSettingsState)>,
    input_contributions: Vec<GameContribution>,
    components: ComponentRegistry,
    active_components: BTreeSet<String>,
}
impl<D: std::borrow::Borrow<GraphDocument> + Send + 'static> ExecutableSystem for RustSystem<D> {
    fn accesses_module_data(&self) -> bool {
        // Custom receives ECS data, input, events and its own script state.
        false
    }

    fn initialize(
        &mut self,
        _ctx: &mut SystemContext<'_>,
        state: &mut Value,
    ) -> Result<(), String> {
        let mut script = self.slot.lock().map_err(|_| "Custom slot poisoned")?;
        let guard = self
            .document
            .lock()
            .map_err(|_| "Game configuration poisoned")?;
        let document = D::borrow(&guard);
        let paths = script_asset_paths(&document.asset_manifest, script.world_inputs())?;
        CompiledScript::validate_asset_paths(&paths)
            .map_err(|error| format!("Custom '{}': {error}", self.instance))?;
        drop(guard);
        if script.asset_root() != self.root {
            *script = script
                .clone()
                .with_asset_root(&self.root)
                .map_err(|e| e.to_string())?;
        }
        script.reset_state().map_err(|e| e.to_string())?;
        *state = script.state_declaration().initial.clone();
        Ok(())
    }
    fn resume_after_stop(
        &mut self,
        _ctx: &mut SystemContext<'_>,
        _state: &Value,
    ) -> Result<(), String> {
        // The default stop leaves the slot alive. Its current committed state
        // can include a migration newer than the executor's last mirror.
        Ok(())
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        self.pending = None;
        self.checkpoint = None;
        let guard = self
            .document
            .lock()
            .map_err(|_| "Game configuration poisoned")?;
        let document = D::borrow(&guard);
        let script_input = document
            .game
            .as_ref()
            .and_then(|game| {
                self.input_contributions
                    .iter()
                    .find(|contribution| contribution.is_active(&game.execution))
            })
            .map_or(
                generic_script_input as fn(&GameInput) -> Value,
                |contribution| contribution.script_input,
            );
        let settings = self
            .settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .snapshot(
                document,
                ctx.game.time,
                &*self
                    .overrides
                    .lock()
                    .map_err(|_| "Render controls poisoned")?,
            )?;
        let script = self
            .slot
            .lock()
            .map_err(|_| "Custom script slot poisoned")?;
        let mut input = self.components.script_context_with_world_inputs(
            ctx.game.time,
            ctx.dt as f64,
            &ctx.game.world,
            &self.active_components,
            script.world_inputs(),
        );
        input.asset_paths = script_asset_paths(&document.asset_manifest, script.world_inputs())?;
        input.input = script_input(ctx.input);
        input.ui_actions = script_ui_actions(ctx.input, &self.instance);
        input.settings = settings;
        input.events = ctx
            .events
            .iter()
            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
            .collect();
        input.parameters = module_engine_core::resolved_parameters(document);
        let timeout = Duration::from_millis(150);
        let tick = if ctx.physics_queries_available() {
            script.tick_with_physics_queries(&input, timeout, |query| ctx.query_physics(query))
        } else {
            script.tick(&input, timeout)
        }
        .map_err(|e| e.to_string())?;
        self.pending = Some(tick.clone());
        validate_project_controls(document, &tick.commands)?;
        let (world, render) = {
            let mut world = vec![];
            let mut render = vec![];
            for c in &tick.commands {
                match c {
                    ControlCommand::World(c) => world.push(c.clone()),
                    ControlCommand::Render(c) => render.push(c.clone()),
                }
            }
            (world, render)
        };
        // Both targets validate before publishing the candidate script state.
        let time = ctx.game.time;
        let world_commands = ctx.game.world.prepare_commands(&world)?;
        let mut overrides = self
            .overrides
            .lock()
            .map_err(|_| "Render control slot poisoned")?;
        let mut candidate = overrides.clone();
        candidate.apply_commands(&render)?;
        let mut settings = self
            .settings
            .lock()
            .map_err(|_| "Player settings poisoned")?;
        let old_settings = settings.clone();
        validate_script_ui(&tick.script_ui)?;
        let requested = old_settings.stage_request(
            document,
            time,
            &candidate,
            &tick.setting_requests,
            |effective| {
                let route = self.modules.render_route(document)?;
                self.modules
                    .validate_renderer_controls(route.renderer, document, effective)
                    .map_err(String::from)
            },
        );
        let (mut candidate_settings, preference_event) = match requested {
            Ok(candidate) => candidate,
            Err(error) => {
                // A stale/unavailable UI choice is recoverable, unlike malformed
                // world/render packets. Publish only its refusal after this tick commits.
                let checkpoint = script.state().map_err(|e| e.to_string())?;
                script.reject_tick(&tick).map_err(|e| e.to_string())?;
                settings.reject(&tick.setting_requests, &error);
                self.checkpoint = Some((checkpoint, overrides.clone(), old_settings));
                self.pending = None;
                return Ok(());
            }
        };
        candidate_settings
            .menus
            .insert(self.instance.clone(), tick.script_ui.clone());
        if !render.is_empty() {
            validate_candidate_controls(&self.modules, document, &candidate, time)?;
        }
        let checkpoint = script.state().map_err(|e| e.to_string())?;
        let events = tick
            .events
            .iter()
            .map(|v| {
                serde_json::from_value::<GameEvent>(v.clone())
                    .map_err(|e| format!("Invalid emitted GameEvent: {e}"))
            })
            .collect::<Result<Vec<_>, _>>();
        let mut events = events?;
        if events
            .iter()
            .any(|event| event.name == PLAYER_SETTINGS_WRITE_EVENT)
        {
            return Err("Custom cannot emit the reserved player settings persistence event".into());
        }
        events.extend(preference_event);
        self.checkpoint = Some((checkpoint, overrides.clone(), old_settings));
        world_commands.apply();
        *overrides = candidate;
        *settings = candidate_settings;
        *state = tick.state.clone();
        ctx.events.extend(events);
        self.pending = Some(tick);
        Ok(())
    }
    fn validate_tick(&mut self) -> Result<(), String> {
        if let Some(tick) = &self.pending {
            self.slot
                .lock()
                .map_err(|_| "Custom slot poisoned")?
                .validate_tick(tick)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn commit_tick(&mut self) -> Result<(), String> {
        if let Some(tick) = &self.pending {
            self.slot
                .lock()
                .map_err(|_| "Custom slot poisoned")?
                .commit_tick(tick)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    fn rollback_tick(&mut self) -> Result<(), String> {
        if let Some((state, overrides, settings)) = self.checkpoint.take() {
            self.slot
                .lock()
                .map_err(|_| "Custom slot poisoned")?
                .migrate_state(state)
                .map_err(|e| e.to_string())?;
            *self.overrides.lock().map_err(|_| "Render slot poisoned")? = overrides;
            *self
                .settings
                .lock()
                .map_err(|_| "Player settings poisoned")? = settings;
        } else if let Some(tick) = &self.pending {
            self.slot
                .lock()
                .map_err(|_| "Custom slot poisoned")?
                .reject_tick(tick)
                .map_err(|e| e.to_string())?;
        }
        self.pending = None;
        Ok(())
    }
}

pub fn script_ids(game: &GameProject, modules: &ModuleRegistry) -> Vec<String> {
    game.execution
        .stages
        .iter()
        .flat_map(|s| &s.nodes)
        .filter(|node| modules.script_mode(&node.module) == Some(ScriptMode::Update))
        .filter_map(|n| {
            n.params
                .get("source_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

pub fn bind_game_registry(
    document: Arc<Mutex<GraphDocument>>,
    root: &Path,
    composition: &CompositionContext,
    slots: &BTreeMap<String, ScriptSlot>,
    overrides: Arc<Mutex<RenderOverrides>>,
) -> Result<SystemRegistry, String> {
    let activity = {
        let document = document.lock().map_err(|_| "Game configuration poisoned")?;
        composition.activity(&document)?
    };
    bind_game_registry_with_settings(
        document,
        root,
        composition,
        slots,
        overrides,
        Arc::default(),
        &activity.components,
    )
}
fn bind_game_registry_with_settings<D: std::borrow::Borrow<GraphDocument> + Send + 'static>(
    document: Arc<Mutex<D>>,
    root: &Path,
    composition: &CompositionContext,
    slots: &BTreeMap<String, ScriptSlot>,
    overrides: Arc<Mutex<RenderOverrides>>,
    settings: Arc<Mutex<PlayerSettingsState>>,
    active_components: &BTreeSet<String>,
) -> Result<SystemRegistry, String> {
    let mut registry = composition.systems.clone();
    let installed: Vec<_> = registry
        .descriptors()
        .filter(|descriptor| {
            composition.modules.script_mode(&descriptor.id) == Some(ScriptMode::Update)
        })
        .map(|descriptor| descriptor.id.clone())
        .collect();
    if installed.is_empty() {
        if !slots.is_empty() {
            return Err("Compiled Custom slots require an installed Custom contract".into());
        }
        return Ok(registry);
    }
    let modules = composition.modules.clone();
    let input_contributions = registry.game_contributions().cloned().collect::<Vec<_>>();
    let components = registry.components().clone();
    let active_components = active_components.clone();
    let slots = slots.clone();
    let root = root.to_path_buf();

    let factory = move |params: &Value| -> Result<Box<dyn ExecutableSystem>, String> {
        let id = params
            .get("source_id")
            .and_then(Value::as_str)
            .ok_or("Rust system needs params.source_id")?;
        let instance = params
            .get("__instance_id")
            .and_then(Value::as_str)
            .unwrap_or(id);
        let slot = slots
            .get(instance)
            .ok_or_else(|| format!("No compiled Rust system '{id}' / '{instance}'"))?
            .clone();
        Ok(Box::new(RustSystem {
            slot,
            document: document.clone(),
            root: root.clone(),
            modules: modules.clone(),
            overrides: overrides.clone(),
            settings: settings.clone(),
            instance: instance.into(),
            pending: None,
            checkpoint: None,
            input_contributions: input_contributions.clone(),
            components: components.clone(),
            active_components: active_components.clone(),
        }))
    };
    for id in installed {
        registry.bind_factory(&id, factory.clone())?;
    }
    Ok(registry)
}

fn generic_script_input(input: &GameInput) -> Value {
    serde_json::to_value(input).expect("Portable input contains JSON values")
}

/// Why a successful presentation was eligible; this never represents a fake tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum PresentationOrigin {
    CommittedState,
    InterpolatedPose,
    Invalidated,
}

/// Provenance paired with completed pixels. Endpoint ticks/times are committed
/// simulation data; alpha is the evaluated pose fraction, never an invented tick.
#[derive(Clone, Debug, serde::Serialize)]
pub struct PresentationProvenance {
    pub generation: u64,
    pub previous_tick: u64,
    pub current_tick: u64,
    pub previous_time: f64,
    pub current_time: f64,
    pub alpha: f64,
    pub visual_time: f64,
    pub origin: PresentationOrigin,
}

pub struct RenderedPresentation {
    pub frame: Arc<Frame>,
    pub camera: Camera,
    pub source_revision: u64,
    pub provenance: PresentationProvenance,
}

pub(crate) enum InterpolatedPresentationAttempt {
    NoFrame,
    Busy,
    Ready(RenderedPresentation),
}

#[derive(Clone, PartialEq)]
struct PresentationSample {
    scene: String,
    tick: u64,
    time: f64,
    snapshot: SceneSnapshot,
    identities: BTreeMap<u64, PresentationIdentity>,
    target: Option<[f32; 3]>,
}
impl PresentationSample {
    fn capture(host: &GameHost) -> Result<Self, String> {
        let state = host.session.state();
        let identities =
            if host.renderer.is_none() || host.session.world_kind() == WorldKind::Custom {
                BTreeMap::new()
            } else {
                state
                    .world
                    .entity_ids()
                    .filter_map(|id| {
                        Some((
                            id,
                            PresentationIdentity {
                                lifetime: state.world.lifetime(id)?,
                                parent: state.world.object(id)?.parent,
                            },
                        ))
                    })
                    .collect()
            };
        Ok(Self {
            scene: state.scene.clone(),
            tick: state.tick,
            time: state.time,
            snapshot: if host.renderer.is_some() {
                host.session.presentation_snapshot()?
            } else {
                SceneSnapshot::default()
            },
            identities,
            target: host.frame_target(),
        })
    }
}
#[derive(PartialEq)]
enum SampledGeometry {
    Retained(u64),
    Snapshot(Vec<(u64, [[f32; 4]; 4], Mesh)>),
}

struct PresentationEvaluation {
    sampled_geometry: Option<SampledGeometry>,
    generation: u64,
    tick: u64,
    revision: u64,
    size: [usize; 2],
    source_camera: Camera,
    camera: Camera,
    models: Vec<(u64, [[f32; 4]; 4])>,
    controls: RenderOverrides,
}

struct InterpolatedScene {
    current: (u64, f64),
    previous: (u64, f64),
    camera: Camera,
    alpha: f64,
    snapped: bool,
    input: InterpolatedInput,
}

enum InterpolatedInput {
    Snapshot(SceneSnapshot),
    Retained(BTreeMap<u64, [[f32; 4]; 4]>),
}

fn adjacent_alpha(current: u64, previous: u64, alpha: f64) -> f64 {
    if current == previous {
        1.
    } else {
        alpha.clamp(0., 1.)
    }
}

fn presentation_camera(
    mut camera: Camera,
    previous: Option<[f32; 3]>,
    current: Option<[f32; 3]>,
    same_hierarchy: bool,
    alpha: f64,
) -> Camera {
    // Follow contributions return a point without the followed object's ID.
    // Snap the camera on a hierarchy or lifetime change.
    if same_hierarchy
        && let (Some(a), Some(b)) = (previous, current)
        && camera.target == b
    {
        camera.target = std::array::from_fn(|i| a[i] + alpha as f32 * (b[i] - a[i]));
    }
    camera
}

#[derive(Clone, PartialEq)]
struct AuthoredPresentationRequest {
    generation: u64,
    revision: u64,
    size: [usize; 2],
    camera: Camera,
    scene: AuthoredSceneKey,
    controls: RenderOverrides,
    settings: ScriptSettingsSnapshot,
}

#[derive(Clone, PartialEq)]
enum AuthoredSceneKey {
    Snapshot(SceneSnapshot),
    Retained { revision: u64, time: f32 },
}

enum PendingPresentationKind {
    Authored {
        owner: u64,
        request: AuthoredPresentationRequest,
    },
    Interpolated {
        evaluation: PresentationEvaluation,
        provenance: PresentationProvenance,
    },
}

struct PendingPresentation {
    ticket: u64,
    started: Instant,
    host_timings: Option<HostFrameTimings>,
    kind: PendingPresentationKind,
}

struct HostFrameTimings {
    tick_ms: Option<f64>,
    extract_ms: f64,
}

impl HostFrameTimings {
    fn attach(self, frame: &mut Frame) {
        let timings = frame.timings.get_or_insert_with(Default::default);
        timings.cpu_tick_ms = self.tick_ms;
        timings.cpu_extract_ms = Some(self.extract_ms);
        if timings.gpu.is_none() {
            timings.gpu = Some(module_engine_core::GpuTimings::Unavailable {
                reason: "Selected renderer does not collect GPU timestamps".into(),
            });
        }
    }
}

/// Private owner identity for a native interpolated submission, never pixels
/// or metadata inferred from the current simulation state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingPresentationIdentity {
    pub ticket: u64,
    pub generation: u64,
    pub source_revision: u64,
    pub current_tick: u64,
}

enum CompletedPresentation {
    Authored(u64, Frame, Camera, u64, ScriptSettingsSnapshot),
    Interpolated(RenderedPresentation),
}

pub struct GameHost {
    #[cfg(any(test, feature = "native-inspector"))]
    pub(crate) native_attachment: Option<crate::native_link::GamePort>,
    pub session: GameSession,
    pub content: ContentLibrary,
    pub camera: Camera,
    pub slots: BTreeMap<String, ScriptSlot>,
    pub script_sources: BTreeMap<String, String>,
    pub last_step_ms: f64,
    pub last_render_ms: f64,
    frame_profiling: bool,
    persistence_tracing: bool,
    uncapped_presentation: bool,
    pub device: String,
    pub root: PathBuf,
    pub backend_root: PathBuf,
    document: Arc<GraphDocument>,
    live_document: Arc<Mutex<Arc<GraphDocument>>>,
    renderer: Option<Box<dyn FrameRenderer>>,
    presentation_target: Option<Arc<dyn PresentationTarget>>,
    composition: CompositionContext,
    options: HostOptions,
    retired: Arc<std::sync::atomic::AtomicBool>,
    rejected_render: Option<(GraphDocument, String)>,
    rejected_render_dependencies: Option<RendererDependencyWatch>,
    overrides: Arc<Mutex<RenderOverrides>>,
    simulation_started: bool,
    pub services: HostServices,
    preference_services: HostServices,
    player_settings: Arc<Mutex<PlayerSettingsState>>,
    render_preparation: Option<RenderPreparation>,
    render_activity: Option<BuildProgress>,
    service_activity: Option<BuildProgress>,
    rejected_preparation: Option<(GraphDocument, String)>,
    rejected_preparation_dependencies: Option<RendererDependencyWatch>,
    presentation_revision: u64,
    contributions: Vec<GameContribution>,
    presentation_previous: Option<PresentationSample>,
    presentation_current: Option<PresentationSample>,
    retained: RetainedPresentation,
    presentation_generation: u64,
    presentation_evaluation: Option<PresentationEvaluation>,
    pending_presentation: Option<PendingPresentation>,
    authored_presentation_requests: BTreeMap<u64, AuthoredPresentationRequest>,
    authored_presentation_owners: BTreeSet<u64>,
    authored_presentation_waiters: VecDeque<u64>,
    last_presented_camera: Option<Camera>,
    last_presented_revision: Option<u64>,
    last_presented_settings: ScriptSettingsSnapshot,
    ready_authored_presentations: BTreeMap<u64, (Frame, Camera, u64, ScriptSettingsSnapshot)>,
}
fn next_presentation_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
pub(crate) struct RestartProfile(BTreeMap<String, Value>);

impl GameHost {
    /// The caller must grant local access explicitly.
    #[cfg(any(test, feature = "native-inspector"))]
    pub fn attach_native_editor(
        &mut self,
        port: crate::native_link::GamePort,
    ) -> Result<(), String> {
        if self.native_attachment.is_some() {
            return Err("Native Editor attachment is already configured".into());
        }
        self.native_attachment = Some(port);
        Ok(())
    }
    #[cfg(any(test, feature = "native-inspector"))]
    pub(crate) fn native_frame_profiling(&self) -> bool {
        self.frame_profiling
    }
    pub fn presentation_ids(&self) -> Vec<String> {
        self.contributions
            .iter()
            .map(|contribution| contribution.id.clone())
            .collect()
    }
    pub fn presentation_id(&self) -> Option<&str> {
        self.contributions
            .first()
            .map(|contribution| contribution.id.as_str())
    }
    pub fn frame_target(&self) -> Option<[f32; 3]> {
        self.contributions
            .iter()
            .find_map(|contribution| (contribution.follow_target)(self.session.state()))
    }
    pub fn game_diagnostics(&self) -> Value {
        self.contributions.first().map_or_else(
            || json!({}),
            |contribution| (contribution.diagnostics)(self.session.state()),
        )
    }
    pub fn player_settings_snapshot(&self) -> Result<ScriptSettingsSnapshot, String> {
        let raw = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        self.player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .snapshot(&self.document, self.session.state().time, &raw)
    }
    pub fn script_ui_snapshot(&self) -> Result<ScriptUiSnapshot, String> {
        self.script_ui_for(&self.player_settings_snapshot()?)
    }
    pub(crate) fn script_ui_for(
        &self,
        settings: &ScriptSettingsSnapshot,
    ) -> Result<ScriptUiSnapshot, String> {
        Ok(self
            .player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .menus(settings))
    }
    /// Diagnostic access to the separate preference service owner; no path is invented here.
    pub fn player_preferences_diagnostics(&self) -> Value {
        self.preference_services.diagnostics()
    }

    pub fn physics_provider(&self) -> Option<module_engine_core::PhysicsProvider> {
        self.composition
            .systems
            .scheduled_physics_provider(&self.session.project().execution)
    }

    /// Runtime opt-in; authored requests and preference storage stay unchanged.
    pub fn with_async_saves(mut self) -> Result<Self, String> {
        self.services = std::mem::take(&mut self.services).with_background_writes()?;
        Ok(self)
    }

    pub fn background_saves_enabled(&self) -> bool {
        self.services.background_writes_enabled()
    }

    /// Diagnostic opt-in for replay benchmarks, never player preferences.
    pub fn set_persistence_tracing(&mut self, enabled: bool) {
        self.persistence_tracing = enabled;
        self.services.set_persistence_tracing(enabled);
    }

    pub fn persistence_tracing_enabled(&self) -> bool {
        self.persistence_tracing
    }

    pub fn retry_saves(&mut self) {
        if let Err(error) = self.services.retry_pending() {
            self.record_service_error("save retry", error);
        }
    }

    /// Collect completions without waiting for disk, including while paused.
    pub fn poll_services(&mut self) -> bool {
        if !self.services.has_pending_effects() {
            return false;
        }
        let before = (
            self.services.has_pending_effects(),
            self.services.has_unsaved_effects(),
        );
        if let Err(error) = self.services.poll() {
            self.record_service_error("save completion", error);
        }
        before
            != (
                self.services.has_pending_effects(),
                self.services.has_unsaved_effects(),
            )
    }

    pub fn set_services_enabled(&mut self, enabled: bool) {
        self.services.set_enabled(enabled);
        self.preference_services.set_enabled(enabled);
        if let Ok(mut settings) = self.player_settings.lock() {
            settings.observe_storage(
                self.preference_services
                    .slot_diagnostics(PREFERENCES_STORAGE_SLOT)
                    .as_ref(),
                false,
            );
        }
    }
    fn effective_controls(&self, raw: &RenderOverrides) -> Result<RenderOverrides, String> {
        self.player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .controls(&self.document, self.session.state().time, raw)
    }
    fn consume_session_events(&mut self) {
        if let Err(error) = self.services.consume(self.session.events()) {
            self.record_service_error("step", error);
        }
        if let Err(error) = self.preference_services.consume(self.session.events()) {
            self.record_service_error("player preferences", error);
        }
        if let Ok(mut settings) = self.player_settings.lock() {
            settings.observe_storage(
                self.preference_services
                    .slot_diagnostics(PREFERENCES_STORAGE_SLOT)
                    .as_ref(),
                self.session
                    .events()
                    .iter()
                    .any(|event| event.name == PLAYER_SETTINGS_WRITE_EVENT),
            );
        }
    }
    fn follow_camera(&mut self) {
        for contribution in &self.contributions {
            if let Some(target) = (contribution.follow_target)(self.session.state()) {
                self.camera.target = target;
            }
        }
    }
    /// Unique host/presentation identity. Cosmetic graph edits do not invalidate
    /// the displayed frame; accepted world/GPU changes and simulation do.
    pub fn presentation_revision(&self) -> u64 {
        self.presentation_revision
    }
    pub fn renderer_performance(&self) -> RendererPerformance {
        self.renderer
            .as_ref()
            .map_or_else(RendererPerformance::default, |renderer| {
                renderer.performance()
            })
    }
    pub fn invalidate_content(&mut self) {
        self.content.invalidate();
        self.presentation_revision = next_presentation_revision();
        self.reset_presentation_history();
    }
    pub fn set_detailed_stats(&mut self, enabled: bool) {
        if let Some(renderer) = &mut self.renderer {
            renderer.set_detailed_stats(enabled);
        }
    }
    pub fn build(
        document: GraphDocument,
        composition: CompositionContext,
        options: HostOptions,
        progress: Option<&BuildProgress>,
    ) -> Result<Self, String> {
        Self::build_cancellable(
            document,
            composition,
            options,
            progress,
            &AtomicBool::new(false),
        )
    }
    /// Background owners signal cancellation without joining on the UI thread.
    /// Native renderer creation finishes on its registered owner before exit.
    pub fn build_cancellable(
        document: GraphDocument,
        composition: CompositionContext,
        options: HostOptions,
        progress: Option<&BuildProgress>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        Self::build_cancellable_with_store(
            document,
            composition,
            options,
            progress,
            cancelled,
            None,
        )
    }
    /// Reuse immutable compiled code while this host always creates fresh
    /// instances, state and owned workers. The application owns store lifetime.
    pub fn build_cancellable_with_store(
        document: GraphDocument,
        composition: CompositionContext,
        options: HostOptions,
        progress: Option<&BuildProgress>,
        cancelled: &AtomicBool,
        programs: Option<Arc<CompiledProgramStore>>,
    ) -> Result<Self, String> {
        check_preparation_cancelled(cancelled)?;
        validate_host_contracts(&composition, &document, &options.render)?;
        let root = options
            .asset_root
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let backend_root = match options.render {
            RenderMode::Graph => options
                .backend_root
                .as_deref()
                .unwrap_or(&root)
                .canonicalize()
                .map_err(|error| error.to_string())?,
            RenderMode::Headless { .. } => root.clone(),
        };
        let compile_root = options.compile_root.as_deref();
        if let Some(progress) = progress {
            progress.stage("Validating modules and the game scene");
        }
        let mut game = document
            .game
            .clone()
            .ok_or("Project has no authored game")?;

        let errors = composition
            .validate_document(&document)
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.message)
            .collect::<Vec<_>>();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        let world = match &options.render {
            RenderMode::Graph => composition.modules.render_route(&document)?.world,
            RenderMode::Headless { world_node } => {
                composition.modules.world_node(&document, world_node)?
            }
        }
        .clone();
        let metadata = composition
            .modules
            .world_metadata(&world.module)
            .ok_or("Missing world metadata")?;
        (metadata.validate_params)(&world.params)?;
        if matches!(options.render, RenderMode::Graph) {
            validate_render_settings(&composition.modules, &document)?;
        }
        let mut sources = BTreeMap::new();
        if let Some(progress) = progress {
            progress.stage("Preparing Rust Custom");
        }
        let modules = &composition.modules;
        for id in script_ids(&game, modules) {
            check_preparation_cancelled(cancelled)?;
            if sources.contains_key(&id) {
                continue;
            }
            let runtime = options.script_runtimes.resolve()?;
            let script = if let Some(compile_root) = compile_root {
                let source = document
                    .custom_sources
                    .get(&id)
                    .ok_or_else(|| format!("Missing game Custom '{id}'"))?;
                runtime.prepare(ScriptInput::Authored {
                    sdk: compile_root,
                    source,
                    programs: programs.as_ref(),
                    cancelled,
                })?
            } else {
                if id.is_empty()
                    || !id
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    return Err("Invalid precompiled script ID".into());
                }
                runtime.prepare(ScriptInput::Packaged {
                    manifest: &root.join("scripts").join(&id).join("script.json"),
                    asset_root: &root,
                })?
            };
            let script = script.with_asset_root(&root).map_err(|e| e.to_string())?;
            sources.insert(id, script);
        }
        let mut slots = BTreeMap::new();
        let mut script_sources = BTreeMap::new();
        for node in game
            .execution
            .stages
            .iter_mut()
            .flat_map(|s| &mut s.nodes)
            .filter(|node| modules.script_mode(&node.module) == Some(ScriptMode::Update))
        {
            let id = node
                .params
                .get("source_id")
                .and_then(Value::as_str)
                .ok_or("Custom node has no source_id")?
                .to_owned();
            slots.insert(
                node.id.clone(),
                Arc::new(Mutex::new(sources[&id].fork_instance())),
            );
            script_sources.insert(node.id.clone(), id);
            node.params["__instance_id"] = json!(node.id);
        }
        let overrides = Arc::new(Mutex::new(RenderOverrides::default()));
        let player_settings = Arc::new(Mutex::new(PlayerSettingsState::default()));
        let document = Arc::new(document);
        let live_document = Arc::new(Mutex::new(Arc::clone(&document)));
        let activity = composition.activity(&document)?;
        let registry = bind_game_registry_with_settings(
            live_document.clone(),
            &root,
            &composition,
            &slots,
            overrides.clone(),
            player_settings.clone(),
            &activity.components,
        )?;
        let asset_paths =
            module_engine_project::AssetManifest::from_value(&document.asset_manifest)?
                .asset_paths();
        let context = ComponentValidationContext {
            scenes: &game.scenes,
            modules: &activity.modules,
            asset_paths: Some(&asset_paths),
            active_components: Some(&activity.components),
        };
        let mut session = build_session(
            game.clone(),
            registry.clone(),
            &context,
            &composition.modules,
            &world,
        )?;
        let contributions = registry
            .active_game_contributions(&session.project().execution)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if contributions.len() > 1 {
            return Err("Composition selects multiple game control presentations".into());
        }
        let camera = contributions
            .first()
            .map_or_else(Camera::default, |contribution| {
                (contribution.initial_camera)(session.project())
            });
        check_preparation_cancelled(cancelled)?;
        let mut renderer = match options.render {
            RenderMode::Graph => {
                if let Some(progress) = progress {
                    progress.stage("Preparing the selected renderer");
                }
                let route = composition.modules.render_route(&document)?;
                Some(
                    composition
                        .modules
                        .create_renderer(route.renderer, &document)?,
                )
            }
            RenderMode::Headless { .. } => None,
        };
        check_preparation_cancelled(cancelled)?;
        if let Some(renderer) = &mut renderer {
            renderer.set_detailed_stats(false);
        }
        let device = renderer
            .as_ref()
            .map_or_else(|| "Headless".into(), |r| r.backend_name().to_owned());
        if let Some(progress) = progress {
            progress.stage("Loading models, textures and audio");
        }
        let mut content = ContentLibrary::new(&root)?;
        let assets = module_engine_project::AssetManifest::from_value(&document.asset_manifest)?;
        content.set_asset_paths(assets.asset_paths());
        if renderer.is_some() {
            let context = ComponentValidationContext {
                scenes: &session.project().scenes,
                ..context
            };
            for scene in session.project().scenes.keys() {
                check_preparation_cancelled(cancelled)?;
                let resolved = session
                    .project()
                    .resolve_scene_with_context(scene, &registry, &context)?;
                for e in resolved {
                    if let Some(mesh) = e.components.get("mesh") {
                        content.prepare_model(mesh, &composition.animation)?;
                    }
                    if context.active_components.is_some_and(|components| {
                        components.contains(module_engine_core::ENVIRONMENT_COMPONENT)
                    }) {
                        content.validate_environment_component(
                            e.components.get(module_engine_core::ENVIRONMENT_COMPONENT),
                        )?;
                    }
                }
            }
        }
        let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        check_preparation_cancelled(cancelled)?;
        let requests = service_requests(&contributions, session.project())?;
        let preferences_enabled = options.services_enabled && renderer.is_some();
        let preferences = preference_requests(
            session.project(),
            &requests,
            &options.services,
            preferences_enabled,
        )?;
        let services = options.build_gameplay_services(
            &requests,
            &HostServiceContext {
                asset_root: &root,
                asset_paths: &asset_paths,
                resolve_relative: module_engine_project::resolve_relative,
                retired: retired.clone(),
            },
        )?;
        let preference_services = options.services.build(
            &preferences,
            &HostServiceContext {
                asset_root: &root,
                asset_paths: &asset_paths,
                resolve_relative: module_engine_project::resolve_relative,
                retired: retired.clone(),
            },
            preferences_enabled,
        )?;
        let preference_data = preference_services.initial_module_data()?;
        player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .load(
                &document,
                preference_data.get(PLAYER_SETTINGS_DATA_KEY),
                preference_services
                    .slot_diagnostics(PREFERENCES_STORAGE_SLOT)
                    .as_ref(),
            );
        player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .validate_loaded(&document, |controls| {
                let route = composition.modules.render_route(&document)?;
                composition
                    .modules
                    .validate_renderer_controls(route.renderer, &document, controls)
                    .map_err(String::from)
            })?;
        session.seed_module_data(services.initial_module_data()?)?;
        Ok(Self {
            session,
            content,
            camera,
            slots,
            script_sources,
            #[cfg(any(test, feature = "native-inspector"))]
            native_attachment: None,
            last_step_ms: 0.,
            last_render_ms: 0.,
            frame_profiling: false,
            persistence_tracing: false,
            uncapped_presentation: false,
            device,
            root,
            backend_root,
            document,
            contributions,
            live_document,
            renderer,
            presentation_target: None,
            composition,
            options,
            retired,
            rejected_render: None,
            rejected_render_dependencies: None,
            overrides,
            simulation_started: false,
            services,
            preference_services,
            player_settings,
            render_preparation: None,
            render_activity: None,
            service_activity: None,
            rejected_preparation: None,
            rejected_preparation_dependencies: None,
            presentation_revision: next_presentation_revision(),
            presentation_previous: None,
            presentation_current: None,
            retained: RetainedPresentation::default(),
            presentation_generation: next_presentation_revision(),
            presentation_evaluation: None,
            pending_presentation: None,
            authored_presentation_requests: BTreeMap::new(),
            authored_presentation_owners: BTreeSet::from([0]),
            authored_presentation_waiters: VecDeque::new(),
            last_presented_camera: None,
            last_presented_revision: None,
            last_presented_settings: BTreeMap::new(),
            ready_authored_presentations: BTreeMap::new(),
        })
    }
    /// Replace only the authored preview, retaining GPU resources, decoded
    /// content, compiled Custom slots and camera. This is deliberately separate
    /// from a Play update: the caller must stay outside its Play session and
    /// supply the selected preview scene in `game.entry_scene`.
    ///
    /// Engine/execution changes require the existing explicit rebuild/apply
    /// path. A scene/resource validation error keeps the last accepted session
    /// and document; loading a candidate may merely warm the content cache.
    pub fn refresh_author_preview(&mut self, document: &GraphDocument) -> Result<(), String> {
        validate_host_contracts(&self.composition, document, &self.options.render)?;
        self.validate_script_asset_manifest(document)?;
        if self.simulation_started
            || self.session.state().tick != 0
            || self.session.state().time != 0.
        {
            return Err("Authored preview refresh is unavailable during Play; stop first".into());
        }
        if document.execution_eq_with_registry(&self.document, &self.composition.modules) {
            // Graph gestures update the saved/live source without reconstructing
            // systems, decoding content or disturbing accepted Custom state.
            return self.sync_document(document);
        }
        let previous = self.document.game.as_ref().ok_or("No authored preview")?;
        let mut game = document.game.clone().ok_or("No authored game project")?;
        if !document
            .root
            .execution_eq_with_registry(&self.document.root, &self.composition.modules)
            || document.shader_sources != self.document.shader_sources
            || game.execution != previous.execution
        {
            return Err(
                "Engine or execution structure changed; rebuild the preview explicitly".into(),
            );
        }
        for id in self.script_sources.values() {
            if self.document.custom_sources.contains_key(id)
                && !document.custom_sources.contains_key(id)
            {
                return Err(format!(
                    "Connected Custom source '{id}' was removed; rebuild explicitly"
                ));
            }
        }
        let composition = self.composition.clone();
        let errors = composition
            .validate_document(document)
            .into_iter()
            .filter(|d| d.severity == Severity::Error)
            .map(|d| d.message)
            .collect::<Vec<_>>();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        // Transform/resource edits cannot change render contracts. Revalidating
        // every preset on every gizmo sample used to duplicate this work.
        if document.engine.exposure != self.document.engine.exposure
            || document.project != self.document.project
        {
            let controls = self
                .overrides
                .lock()
                .map_err(|_| "Render controls poisoned")?
                .clone();
            if self.renderer.is_some() {
                validate_candidate_controls(&composition.modules, document, &controls, 0.)?;
            }
        }
        let assets = module_engine_project::AssetManifest::from_value(&document.asset_manifest)?;
        let asset_paths = assets.asset_paths();
        let activity = composition.activity(document)?;
        let context = ComponentValidationContext {
            scenes: &game.scenes,
            modules: &activity.modules,
            asset_paths: Some(&asset_paths),
            active_components: Some(&activity.components),
        };
        let old_assets =
            module_engine_project::AssetManifest::from_value(&self.document.asset_manifest)?;
        let mut staged_content = if assets.assets != old_assets.assets {
            let mut content = ContentLibrary::new(&self.root)?;
            content.set_asset_paths(assets.asset_paths());
            Some(content)
        } else {
            None
        };
        for node in game
            .execution
            .stages
            .iter_mut()
            .flat_map(|stage| &mut stage.nodes)
            .filter(|node| {
                composition.modules.script_mode(&node.module) == Some(ScriptMode::Update)
            })
        {
            node.params["__instance_id"] = json!(node.id);
        }
        let registry = bind_game_registry_with_settings(
            self.live_document.clone(),
            &self.root,
            &composition,
            &self.slots,
            self.overrides.clone(),
            self.player_settings.clone(),
            &activity.components,
        )?;
        // System construction does not initialize or execute Custom. Existing
        // accepted code/state remain in the retained slots until explicit Play.
        let world = match &self.options.render {
            RenderMode::Graph => composition.modules.render_route(document)?.world,
            RenderMode::Headless { world_node } => {
                composition.modules.world_node(document, world_node)?
            }
        };
        let mut session = build_session(
            game.clone(),
            registry.clone(),
            &context,
            &composition.modules,
            world,
        )?;
        let content = staged_content.as_mut().unwrap_or(&mut self.content);
        if self.renderer.is_some() {
            let context = ComponentValidationContext {
                scenes: &session.project().scenes,
                ..context
            };
            for scene in session.project().scenes.keys() {
                for entity in session
                    .project()
                    .resolve_scene_with_context(scene, &registry, &context)?
                {
                    if let Some(mesh) = entity.components.get("mesh") {
                        content.prepare_model(mesh, &composition.animation)?;
                    }
                    content.material_dependencies(
                        entity.components.get("material"),
                        entity
                            .components
                            .get(module_engine_core::MATERIAL_ASSET_COMPONENT),
                    )?;
                    if activity
                        .components
                        .contains(module_engine_core::ENVIRONMENT_COMPONENT)
                    {
                        content.validate_environment_component(
                            entity
                                .components
                                .get(module_engine_core::ENVIRONMENT_COMPONENT),
                        )?;
                    }
                }
            }
        }
        let requests = service_requests(&self.contributions, session.project())?;
        let old_requests = service_requests(&self.contributions, self.session.project())?;
        let preferences_enabled = self.options.services_enabled
            && self.renderer.is_some()
            && self.preference_services.enabled();
        let preferences = preference_requests(
            session.project(),
            &requests,
            &self.options.services,
            preferences_enabled,
        )?;
        let old_preferences = preference_requests(
            self.session.project(),
            &old_requests,
            &self.options.services,
            preferences_enabled,
        )?;
        let preference_services = if preferences != old_preferences {
            Some(self.options.services.build(
                &preferences,
                &HostServiceContext {
                    asset_root: &self.root,
                    asset_paths: &asset_paths,
                    resolve_relative: module_engine_project::resolve_relative,
                    retired: self.retired.clone(),
                },
                preferences_enabled,
            )?)
        } else {
            None
        };
        let mut preference_state = self
            .player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?
            .clone();
        if let Some(services) = &preference_services {
            let data = services.initial_module_data()?;
            preference_state.load(
                document,
                data.get(PLAYER_SETTINGS_DATA_KEY),
                services.slot_diagnostics(PREFERENCES_STORAGE_SLOT).as_ref(),
            );
            preference_state.validate_loaded(document, |controls| {
                let route = composition.modules.render_route(document)?;
                composition
                    .modules
                    .validate_renderer_controls(route.renderer, document, controls)
                    .map_err(String::from)
            })?;
        }
        preference_state.reconcile(document);
        // The headless save owner never resolves assets. Keep the same lease,
        // writer and receipts across resource-only author preview refreshes.
        let assets_changed = self.renderer.is_some() && asset_paths != old_assets.asset_paths();
        let services = if requests != old_requests || assets_changed {
            if self.renderer.is_none() && !self.services.is_empty() {
                return Err(
                    "Headless save requests changed; replace the complete host explicitly".into(),
                );
            }
            let mut services = self.options.build_gameplay_services(
                &requests,
                &HostServiceContext {
                    asset_root: &self.root,
                    asset_paths: &asset_paths,
                    resolve_relative: module_engine_project::resolve_relative,
                    retired: self.retired.clone(),
                },
            )?;
            services.set_enabled(self.services.enabled());
            Some(services)
        } else {
            None
        };
        session.seed_module_data(
            services
                .as_ref()
                .unwrap_or(&self.services)
                .initial_module_data()?,
        )?;
        let contributions = registry
            .active_game_contributions(&session.project().execution)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        if contributions.len() > 1 {
            return Err("Composition selects multiple game control presentations".into());
        }
        let published = Arc::new(document.clone());
        let mut live = self
            .live_document
            .lock()
            .map_err(|_| "Game configuration poisoned")?;
        let mut settings = self
            .player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?;
        self.session = session;
        self.contributions = contributions;
        self.document = Arc::clone(&published);
        *live = published;
        if let Some(content) = staged_content {
            self.content = content;
        }
        if let Some(services) = services {
            self.services = services;
        }
        if let Some(services) = preference_services {
            self.preference_services = services;
        }
        *settings = preference_state;
        drop(settings);
        self.presentation_revision = next_presentation_revision();
        drop(live);
        self.reset_presentation_history();
        Ok(())
    }
    pub fn step(&mut self, dt: f64, input: &GameInput) -> Result<usize, String> {
        self.step_budget(dt, input, 15)
    }
    /// Yield to the interactive owner's mailbox after a bounded number of
    /// actual fixed ticks. The synchronous CLI path keeps its 15-tick budget.
    pub fn step_budget(
        &mut self,
        dt: f64,
        input: &GameInput,
        max_ticks: usize,
    ) -> Result<usize, String> {
        if input.restart {
            if !dt.is_finite() || dt < 0. {
                return Err("Game dt/input must be finite and dt nonnegative".into());
            }
            self.restart()?;
            self.simulation_started = true;
            return Ok(0);
        }
        self.simulation_started = true;
        let started = Instant::now();
        let scopes = self.retained_scopes();
        let mut before = None;
        if let Some(scopes) = &scopes {
            if self
                .observe_retained(scopes, false)
                .is_ok_and(|changed| changed)
            {
                self.reset_presentation_frames();
            }
        } else if self.renderer.is_some() {
            before = PresentationSample::capture(self).ok();
        }
        let before_tick = self.session.state().tick;
        let before_scene = self.session.state().scene.clone();
        // Rendered hosts retain ordered resource operations until a request is
        // accepted. RenderOverrides enforces the existing 4096-operation bound;
        // a full backlog rejects the next tick transaction instead of dropping it.
        // Headless hosts execute no GPU effects and discard each call's bounded batch.
        if self.renderer.is_none() {
            self.overrides
                .lock()
                .map_err(|_| "Render controls poisoned")?
                .begin_frame();
        }
        self.session.set_tick_profiling(self.frame_profiling);
        let result = self.session.step_budget(dt, input, max_ticks);
        if self.renderer.is_none() {
            self.overrides
                .lock()
                .map_err(|_| "Render controls poisoned")?
                .begin_frame();
        }
        if result.is_err() {
            if self.session.state().tick != before_tick
                || self.session.state().scene != before_scene
            {
                self.reset_presentation_frames();
                // A catchup call can commit earlier ticks before a later tick
                // rejects. Those accepted events still own their effects. A
                // no-commit error must not replay events retained by an earlier
                // call (for example when dt validation failed before clearing).
                self.consume_session_events();
            }
            return result;
        }
        let ticks = result?;
        self.follow_camera();
        if ticks > 0 {
            let reset = self.session.events().iter().any(|event| {
                event.name == "SceneChanged" || event.name == PRESENTATION_RESET_EVENT
            });
            if let Some(scopes) = &scopes {
                if self
                    .observe_retained(scopes, ticks == 1 && !reset)
                    .unwrap_or(true)
                    || reset
                {
                    self.reset_presentation_frames();
                }
            } else if let Some(before) = before
                && ticks == 1
                && !reset
                && let Ok(current) = PresentationSample::capture(self)
                && current.scene == before.scene
            {
                self.presentation_previous = Some(before);
                self.presentation_current = Some(current);
            } else if self.renderer.is_some() {
                self.reset_presentation_history();
            }
            self.presentation_revision = next_presentation_revision();
        }
        self.last_step_ms = started.elapsed().as_secs_f64() * 1000.;
        self.consume_session_events();
        Ok(ticks)
    }
    /// Restart the whole hosted game, including state held outside GameSession.
    /// Retain compiled code, GPU resources and personal camera orbit.
    pub fn restart(&mut self) -> Result<(), String> {
        let profile = self.prepare_restart()?;
        self.restart_prepared(profile)
    }

    /// A refused restart must leave the current game able to resolve or retry
    /// its save. This phase does not stop the executor or touch pending input.
    pub(crate) fn prepare_restart(&mut self) -> Result<RestartProfile, String> {
        self.poll_services();
        self.services
            .restart_module_data()
            .map(RestartProfile)
            .inspect_err(|error| {
                let activity = self
                    .service_activity
                    .get_or_insert_with(|| BuildProgress::new("Game services"));
                activity.fail(format!(
                    "Restart refused. The current game is still active. {error}"
                ));
            })
    }

    pub(crate) fn restart_prepared(&mut self, profile: RestartProfile) -> Result<(), String> {
        let mut slots = self
            .slots
            .values()
            .map(|slot| slot.lock().map_err(|_| "Custom slot poisoned".to_string()))
            .collect::<Result<Vec<_>, _>>()?;
        let replacements = slots
            .iter()
            .map(|script| script.fork_instance())
            .collect::<Vec<_>>();
        let mut controls = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?;
        self.session.restart_with_module_data(profile.0)?;
        for (slot, replacement) in slots.iter_mut().zip(replacements) {
            **slot = replacement;
        }
        *controls = RenderOverrides::default();
        drop(controls);
        drop(slots);
        if let Err(error) = self.services.reset() {
            self.record_service_error("restart", error);
        }
        if let Err(error) = self.preference_services.reset() {
            self.record_service_error("player preferences restart", error);
        }
        self.follow_camera();
        self.last_step_ms = 0.;
        self.last_render_ms = 0.;
        self.presentation_revision = next_presentation_revision();
        self.reset_presentation_history();
        Ok(())
    }
    /// Snap future presentations after a discontinuity, retaining the last good
    /// published frame on failure. Native modules may emit PresentationReset in
    /// a committed tick; Custom uses its existing emit_event("PresentationReset")
    /// envelope. No velocity/distance heuristic guesses whether motion teleports.
    pub fn reset_presentation_history(&mut self) {
        self.retained = RetainedPresentation::default();
        self.reset_presentation_frames();
    }

    fn reset_presentation_frames(&mut self) {
        self.discard_pending_presentation();
        self.authored_presentation_requests.clear();
        self.authored_presentation_waiters.clear();
        self.ready_authored_presentations.clear();
        self.presentation_previous = None;
        self.presentation_current = None;
        self.presentation_generation = next_presentation_revision();
    }

    fn retained_scopes(&self) -> Option<Vec<GamePresentationScope>> {
        if !self.session.has_render_changes()
            || self.renderer.as_ref()?.scene_sync() == SceneSync::SnapshotOnly
        {
            return None;
        }
        self.contributions
            .iter()
            .map(|contribution| {
                self.composition
                    .systems
                    .presentation_scope(&contribution.id)
            })
            .collect()
    }

    fn observe_retained(
        &mut self,
        scopes: &[GamePresentationScope],
        adjacent: bool,
    ) -> Result<bool, String> {
        let target = self.frame_target();
        match self
            .retained
            .observe(&mut self.session, target, scopes, adjacent)
        {
            Ok(changed) => Ok(changed),
            Err(error) => {
                self.reset_presentation_history();
                Err(error)
            }
        }
    }

    fn project_retained(
        &mut self,
        models: &BTreeMap<u64, [[f32; 4]; 4]>,
        time: f32,
    ) -> Result<(), String> {
        let content = &mut self.content;
        let state = self.session.state();
        let contributions = &self.contributions;
        let solvers = &self.composition.animation;
        let defer_skin = self
            .renderer
            .as_ref()
            .is_some_and(|r| r.supports_deferred_skinning())
            && contributions.iter().all(|c| {
                self.composition
                    .systems
                    .presentation_scope(&c.id)
                    .is_some_and(|s| s.supports_deferred_skinning)
            });
        let lights = state.world.render_lights(models);
        let environment = Self::project_environment(content, &state.world)?;
        self.retained
            .project(models, time, lights, environment, |snapshot| {
                Self::enrich_items(content, state, contributions, solvers, snapshot, defer_skin)
            })
    }
    /// The exact renderer-neutral geometry/materials displayed by Scene and Game.
    /// Imported primitives retain their authored object IDs for picking.
    pub fn author_snapshot(&mut self) -> Result<SceneSnapshot, String> {
        let snapshot = match self.session.presentation_snapshot() {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.reset_presentation_history();
                return Err(error);
            }
        };
        self.enrich_presentation(snapshot)
            .map(|(snapshot, _)| snapshot)
    }
    fn enrich_presentation(
        &mut self,
        mut snapshot: SceneSnapshot,
    ) -> Result<(SceneSnapshot, BTreeSet<u64>), String> {
        snapshot.environment =
            Self::project_environment(&mut self.content, &self.session.state().world)?;
        Self::enrich_items(
            &mut self.content,
            self.session.state(),
            &self.contributions,
            &self.composition.animation,
            snapshot,
            false,
        )
    }

    fn project_environment(
        content: &mut ContentLibrary,
        world: &module_engine_core::EcsWorld,
    ) -> Result<Option<module_engine_core::RenderEnvironment>, String> {
        world
            .environment_settings()
            .map(|settings| content.prepare_environment(settings))
            .transpose()
    }

    fn enrich_items(
        content: &mut ContentLibrary,
        state: &GameState,
        contributions: &[GameContribution],
        solvers: &module_engine_core::PoseRegistry,
        mut snapshot: SceneSnapshot,
        defer_skin: bool,
    ) -> Result<(SceneSnapshot, BTreeSet<u64>), String> {
        if state.world.has_lights() {
            snapshot
                .items
                .retain(|item| !state.world.is_light_only(item.id));
        }
        if state.world.has_environment() {
            snapshot
                .items
                .retain(|item| !state.world.is_environment_only(item.id));
        }
        let binding = |id| {
            module_engine_core::hot_path_probe::sample(
                module_engine_core::hot_path_probe::Site::AnimationMeshBinding,
                || {
                    let mesh = state.world.component(id, "mesh")?;
                    Some((
                        mesh.get("path")?.as_str()?,
                        mesh.get(module_engine_core::MESH_ANIMATION_KEY),
                    ))
                },
            )
        };
        let animated =
            content.project_animated_items(&mut snapshot, solvers, binding, defer_skin)?;
        for item in &mut snapshot.items {
            content.apply_material_components(
                &mut item.material,
                state.world.component(item.id, "material"),
                state
                    .world
                    .component(item.id, module_engine_core::MATERIAL_ASSET_COMPONENT),
            )?;
        }
        for contribution in contributions {
            (contribution.decorate_snapshot)(&mut snapshot, state);
        }
        // The legacy alpha-tested shadow path still needs CPU vertices.
        for item in &mut snapshot.items {
            if item
                .material
                .pbr
                .as_ref()
                .is_some_and(|p| p.alpha_mode == module_engine_core::AlphaMode::Mask)
            {
                item.mesh.resolve_skin()?;
            }
        }
        Ok((snapshot, animated))
    }
    pub fn render(&mut self, width: usize, height: usize) -> Result<Frame, String> {
        if self.renderer.is_none() {
            return Err("Headless host has no renderer".into());
        }
        let started = Instant::now();
        let scene = self.prepare_authored_scene()?;
        let extraction_ms = self.extraction_ms(started);
        let controls = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        let overrides = self.effective_controls(&controls)?;
        let renderer = self
            .renderer
            .as_mut()
            .ok_or("Headless host has no renderer")?;
        renderer.set_frame_profiling(self.frame_profiling);
        let (frame, expanded) = match scene {
            AuthoredSceneKey::Snapshot(snapshot) => (
                renderer.render(&snapshot, self.camera, width, height, &overrides),
                true,
            ),
            AuthoredSceneKey::Retained { time, .. } => {
                if let Some(snapshot) = self.retained.expanded_snapshot(renderer.as_mut(), time) {
                    (
                        renderer.render(&snapshot, self.camera, width, height, &overrides),
                        true,
                    )
                } else {
                    self.retained.sync(renderer.as_mut(), time)?;
                    (
                        renderer.render_retained(self.camera, width, height, &overrides),
                        false,
                    )
                }
            }
        };
        let mut frame = frame?;
        if let Some(work) = self.content.animation_work.as_mut() {
            work.expanded_renders += usize::from(expanded);
        }
        if let Some(timings) = self.accept_frame_timings(extraction_ms) {
            timings.attach(&mut frame);
        }
        self.consume_render_batch(controls.resource_commands.len())?;
        self.last_render_ms = started.elapsed().as_secs_f64() * 1000.;
        Ok(frame)
    }

    fn prepare_authored_scene(&mut self) -> Result<AuthoredSceneKey, String> {
        if let Some(scopes) = self.retained_scopes() {
            if self.observe_retained(&scopes, false)? {
                self.reset_presentation_frames();
            }
            let time = self.session.state().time as f32;
            self.project_retained(&BTreeMap::new(), time)?;
            Ok(AuthoredSceneKey::Retained {
                revision: self.retained.revision(),
                time,
            })
        } else {
            self.author_snapshot().map(AuthoredSceneKey::Snapshot)
        }
    }

    /// Select the preset measurement cadence before starting the owner.
    pub fn enable_uncapped_presentation(&mut self) {
        self.uncapped_presentation = true;
    }

    pub(crate) fn uncapped_presentation(&self) -> bool {
        self.uncapped_presentation
    }

    pub fn set_frame_profiling(&mut self, enabled: bool) {
        if self.frame_profiling != enabled {
            self.frame_profiling = enabled;
            self.session.set_tick_profiling(enabled);
            // A paused viewport can acquire a new measurement of its current
            // inputs. Pending requests still own their original capture state.
            self.presentation_evaluation = None;
            self.authored_presentation_requests.clear();
        }
    }

    fn extraction_ms(&self, started: Instant) -> Option<f64> {
        self.frame_profiling
            .then(|| started.elapsed().as_secs_f64() * 1000.)
    }

    fn accept_frame_timings(&mut self, extraction_ms: Option<f64>) -> Option<HostFrameTimings> {
        extraction_ms.map(|extract_ms| HostFrameTimings {
            tick_ms: self.session.take_profiled_ticks_ms(),
            extract_ms,
        })
    }

    /// Install a window-owned native endpoint transactionally, before the next
    /// display render. Explicit CPU render/capture APIs remain unchanged.
    pub fn set_presentation_target(
        &mut self,
        target: Option<Arc<dyn PresentationTarget>>,
    ) -> Result<(), String> {
        if match (&self.presentation_target, &target) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        } {
            return Ok(());
        }
        if let Some(renderer) = &mut self.renderer {
            renderer.set_presentation_target(target.clone())?;
            self.device = renderer.backend_name().into();
        }
        self.presentation_target = target;
        self.reset_presentation_history();
        Ok(())
    }

    pub fn has_pending_presentation(&self) -> bool {
        self.pending_presentation.is_some()
    }

    pub(crate) fn pending_interpolated_identity(&self) -> Option<PendingPresentationIdentity> {
        let pending = self.pending_presentation.as_ref()?;
        let PendingPresentationKind::Interpolated {
            evaluation,
            provenance,
        } = &pending.kind
        else {
            return None;
        };
        Some(PendingPresentationIdentity {
            ticket: pending.ticket,
            generation: evaluation.generation,
            source_revision: evaluation.revision,
            current_tick: provenance.current_tick,
        })
    }

    pub fn has_ready_authored_presentation(&self) -> bool {
        !self.ready_authored_presentations.is_empty()
    }

    pub fn has_ready_authored_presentation_for(&self, owner: u64) -> bool {
        self.ready_authored_presentations.contains_key(&owner)
    }

    pub fn has_pending_authored_presentation_for(&self, owner: u64) -> bool {
        self.authored_presentation_waiters.contains(&owner)
            || matches!(
                self.pending_presentation.as_ref().map(|pending| &pending.kind),
                Some(PendingPresentationKind::Authored { owner: pending_owner, .. })
                    if *pending_owner == owner
            )
    }

    /// Called after all authored panes were visited for a UI frame. Hidden or
    /// closed panes release their mailbox and queue position; their submitted
    /// native resources remain protected by the renderer's completion owner.
    /// Owner zero is the compatibility route for callers without pane identity.
    pub fn retain_authored_presentation_owners(&mut self, visible: &BTreeSet<u64>) {
        let keep = |owner: &u64| *owner == 0 || visible.contains(owner);
        if matches!(
            self.pending_presentation.as_ref().map(|pending| &pending.kind),
            Some(PendingPresentationKind::Authored { owner, .. }) if !keep(owner)
        ) {
            self.discard_pending_presentation();
        }
        self.authored_presentation_owners.retain(keep);
        self.authored_presentation_waiters.retain(keep);
        self.authored_presentation_requests
            .retain(|owner, _| keep(owner));
        self.ready_authored_presentations
            .retain(|owner, _| keep(owner));
    }

    /// Metadata of the completed authored frame returned most recently. A newer
    /// accepted request never changes the camera of the retained pixels.
    pub fn last_presented_camera(&self) -> Option<Camera> {
        self.last_presented_camera
    }

    pub fn last_presented_revision(&self) -> Option<u64> {
        self.last_presented_revision
    }
    pub fn last_presented_settings(&self) -> &ScriptSettingsSnapshot {
        &self.last_presented_settings
    }

    fn discard_pending_presentation(&mut self) {
        if let Some(pending) = self.pending_presentation.take()
            && let Some(renderer) = &mut self.renderer
        {
            // Abandon only publication. The renderer retains submitted native
            // resources through completion, including after wrapper replacement.
            let _ = renderer.discard_presented(pending.ticket);
        }
    }

    fn poll_pending_presentation(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<CompletedPresentation>, String> {
        let Some(pending) = self.pending_presentation.take() else {
            return Ok(None);
        };
        let result = self
            .renderer
            .as_mut()
            .ok_or("Headless host has no renderer")?
            .poll_presented_for(pending.ticket, timeout);
        let mut frame = match result {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                self.pending_presentation = Some(pending);
                return Ok(None);
            }
            Err(error) => {
                if let Some(renderer) = &mut self.renderer {
                    let _ = renderer.discard_presented(pending.ticket);
                }
                // Accepted one-shots cannot be replayed after an uncertain GPU
                // error. Only a new request may be attempted on recovery.
                if let PendingPresentationKind::Authored { owner, .. } = &pending.kind {
                    self.authored_presentation_requests.remove(owner);
                }
                return Err(error.into());
            }
        };
        if let Some(timings) = pending.host_timings {
            timings.attach(&mut frame);
        }
        self.last_render_ms = pending.started.elapsed().as_secs_f64() * 1000.;
        Ok(Some(match pending.kind {
            PendingPresentationKind::Authored { owner, request } => {
                CompletedPresentation::Authored(
                    owner,
                    frame,
                    request.camera,
                    request.revision,
                    request.settings,
                )
            }
            PendingPresentationKind::Interpolated {
                evaluation,
                provenance,
            } => {
                let camera = evaluation.camera;
                let source_revision = evaluation.revision;
                self.presentation_evaluation = Some(evaluation);
                CompletedPresentation::Interpolated(RenderedPresentation {
                    frame: Arc::new(frame),
                    camera,
                    source_revision,
                    provenance,
                })
            }
        }))
    }

    /// Poll independently of simulation and submission cadence. Discontinuities
    /// discard the saved envelope before it can acquire a new epoch or revision.
    pub fn poll_interpolated_presentation(
        &mut self,
    ) -> Result<Option<RenderedPresentation>, String> {
        self.poll_interpolated_for(Duration::ZERO)
    }

    pub(crate) fn poll_interpolated_for(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<RenderedPresentation>, String> {
        if !matches!(
            self.pending_presentation
                .as_ref()
                .map(|pending| &pending.kind),
            Some(PendingPresentationKind::Interpolated { .. })
        ) {
            return Ok(None);
        }
        match self.poll_pending_presentation(timeout)? {
            Some(CompletedPresentation::Interpolated(rendered)) => Ok(Some(rendered)),
            _ => Ok(None),
        }
    }

    /// Complete hidden authored work without starting another render. Keep its
    /// output and frozen metadata for the next visible authored render call.
    /// Buffered output does not count as a pending GPU ticket or require polling.
    pub fn poll_authored_presentation(&mut self) -> Result<(), String> {
        if !matches!(
            self.pending_presentation
                .as_ref()
                .map(|pending| &pending.kind),
            Some(PendingPresentationKind::Authored { .. })
        ) {
            return Ok(());
        }
        if let Some(CompletedPresentation::Authored(owner, frame, camera, revision, settings)) =
            self.poll_pending_presentation(Duration::ZERO)?
        {
            self.ready_authored_presentations
                .insert(owner, (frame, camera, revision, settings));
        }
        Ok(())
    }

    /// Native authored/paused viewport route. Busy preserves the pending one-shot
    /// batch. Accepted requests consume only their submitted prefix. Completion
    /// retains its submitted camera/revision while current inputs can advance.
    pub fn render_presented(
        &mut self,
        width: usize,
        height: usize,
    ) -> Result<Option<Frame>, String> {
        self.render_presented_for(0, width, height)
    }

    /// One stable pane identity owns its pending and completed authored output.
    /// At most 64 owner registrations (including compatibility owner zero) are
    /// retained; callers release hidden owners after their complete UI frame.
    pub fn render_presented_for(
        &mut self,
        owner: u64,
        width: usize,
        height: usize,
    ) -> Result<Option<Frame>, String> {
        if !self.authored_presentation_owners.contains(&owner) {
            if self.authored_presentation_owners.len() == 64 {
                return Err("Authored presentation exceeds 64 registered owners".into());
            }
            self.authored_presentation_owners.insert(owner);
        }
        if matches!(
            self.pending_presentation
                .as_ref()
                .map(|pending| &pending.kind),
            Some(PendingPresentationKind::Interpolated { .. })
        ) {
            self.discard_pending_presentation();
        }
        self.poll_authored_presentation()?;
        let completed = self.ready_authored_presentations.remove(&owner);
        let result = self.submit_authored_presentation(owner, width, height, completed.is_some());
        if result.is_err() {
            // A bad owner's request must not block other live panes in FIFO.
            self.authored_presentation_waiters
                .retain(|queued| *queued != owner);
        }
        let output = match result {
            Ok(Some(output)) => Some(output),
            Ok(None) => completed,
            // Completion and successor admission are independent operations.
            // A failure preparing or submitting the successor must still publish
            // the accepted completed sample. A later attempt reports its error.
            Err(_) if completed.is_some() => completed,
            Err(error) => return Err(error),
        };
        Ok(output.map(|(frame, camera, revision, settings)| {
            self.last_presented_camera = Some(camera);
            self.last_presented_revision = Some(revision);
            self.last_presented_settings = settings;
            frame
        }))
    }

    fn submit_authored_presentation(
        &mut self,
        owner: u64,
        width: usize,
        height: usize,
        completed: bool,
    ) -> Result<Option<(Frame, Camera, u64, ScriptSettingsSnapshot)>, String> {
        if self.pending_presentation.is_some() && !completed {
            if !self.has_pending_authored_presentation_for(owner) {
                self.authored_presentation_waiters.push_back(owner);
            }
            return Ok(None);
        }
        let started = Instant::now();
        let scene = self.prepare_authored_scene()?;
        let extraction_ms = self.extraction_ms(started);
        let controls = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        let overrides = self.effective_controls(&controls)?;
        let mut persistent = overrides.clone();
        persistent.resource_commands.clear();
        let request = AuthoredPresentationRequest {
            generation: self.presentation_generation,
            revision: self.presentation_revision,
            size: [width, height],
            camera: self.camera,
            scene,
            controls: persistent,
            settings: self.player_settings_snapshot()?,
        };
        if completed
            && controls.resource_commands.is_empty()
            && self.authored_presentation_requests.get(&owner) == Some(&request)
        {
            self.authored_presentation_waiters
                .retain(|queued| *queued != owner);
            return Ok(None);
        }
        if self.pending_presentation.is_some() {
            if !self.has_pending_authored_presentation_for(owner) {
                self.authored_presentation_waiters.push_back(owner);
            }
            return Ok(None);
        }
        if !self.authored_presentation_waiters.contains(&owner) {
            self.authored_presentation_waiters.push_back(owner);
        }
        if self.authored_presentation_waiters.front() != Some(&owner) {
            return Ok(None);
        }
        let renderer = self
            .renderer
            .as_mut()
            .ok_or("Headless host has no renderer")?;
        renderer.set_frame_profiling(self.frame_profiling);
        let submission = match &request.scene {
            AuthoredSceneKey::Snapshot(snapshot) => {
                renderer.render_presented(snapshot, self.camera, width, height, &overrides)
            }
            AuthoredSceneKey::Retained { time, .. } => {
                if let Some(snapshot) = self.retained.expanded_snapshot(renderer.as_mut(), *time) {
                    renderer.render_presented(&snapshot, self.camera, width, height, &overrides)
                } else {
                    self.retained.sync(renderer.as_mut(), *time)?;
                    renderer.render_retained_presented(self.camera, width, height, &overrides)
                }
            }
        }?;
        match submission {
            RenderSubmission::Busy => Ok(None),
            RenderSubmission::Pending(ticket) => {
                self.pending_presentation = Some(PendingPresentation {
                    ticket,
                    started,
                    host_timings: self.accept_frame_timings(extraction_ms),
                    kind: PendingPresentationKind::Authored {
                        owner,
                        request: request.clone(),
                    },
                });
                self.authored_presentation_waiters.pop_front();
                self.authored_presentation_requests.insert(owner, request);
                self.consume_render_batch(controls.resource_commands.len())?;
                Ok(None)
            }
            RenderSubmission::Ready(mut frame) => {
                if let Some(timings) = self.accept_frame_timings(extraction_ms) {
                    timings.attach(&mut frame);
                }
                self.consume_render_batch(controls.resource_commands.len())?;
                self.last_render_ms = started.elapsed().as_secs_f64() * 1000.;
                let camera = request.camera;
                let revision = request.revision;
                let settings = request.settings.clone();
                self.authored_presentation_waiters.pop_front();
                self.authored_presentation_requests.insert(owner, request);
                Ok(Some((frame, camera, revision, settings)))
            }
        }
    }
    fn consume_render_batch(&mut self, count: usize) -> Result<(), String> {
        let mut controls = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?;
        // Only the submitted prefix is consumed, never a later accepted batch.
        let count = count.min(controls.resource_commands.len());
        controls.resource_commands.drain(..count);
        Ok(())
    }
    /// Render a one-fixed-tick-delayed pose without stepping gameplay, Custom,
    /// audio or input. A new committed tick/configuration keeps the historical
    /// one-render entitlement. Additional presentations require changed evaluated
    /// models/camera, not alpha or visual time alone. None retains the caller's
    /// entire previous successful frame/provenance/completion tuple.
    pub fn try_render_interpolated(
        &mut self,
        width: usize,
        height: usize,
        alpha: f64,
    ) -> Result<Option<RenderedPresentation>, String> {
        match self.attempt_interpolated_presentation(width, height, alpha)? {
            InterpolatedPresentationAttempt::Ready(rendered) => Ok(Some(rendered)),
            InterpolatedPresentationAttempt::NoFrame | InterpolatedPresentationAttempt::Busy => {
                Ok(None)
            }
        }
    }

    pub(crate) fn attempt_interpolated_presentation(
        &mut self,
        width: usize,
        height: usize,
        alpha: f64,
    ) -> Result<InterpolatedPresentationAttempt, String> {
        if !alpha.is_finite() {
            return Err("Presentation alpha must be finite".into());
        }
        if self.renderer.is_none() {
            return Err("Headless host has no renderer".into());
        }
        let extraction_started = self.frame_profiling.then(Instant::now);
        let scopes = self.retained_scopes();
        if let Some(scopes) = &scopes {
            if self.observe_retained(scopes, false)? {
                self.reset_presentation_frames();
            }
        } else {
            let observed = match PresentationSample::capture(self) {
                Ok(observed) => observed,
                Err(error) => {
                    self.reset_presentation_history();
                    return Err(error);
                }
            };
            if self.presentation_current.as_ref() != Some(&observed) {
                self.reset_presentation_history();
                self.presentation_current = Some(observed);
            }
        }
        if matches!(
            self.pending_presentation
                .as_ref()
                .map(|pending| &pending.kind),
            Some(PendingPresentationKind::Authored { .. })
        ) {
            self.discard_pending_presentation();
        }
        if let Some(rendered) = self.poll_interpolated_presentation()? {
            return Ok(InterpolatedPresentationAttempt::Ready(rendered));
        }
        if self.pending_presentation.is_some() {
            return Ok(InterpolatedPresentationAttempt::NoFrame);
        }
        let InterpolatedScene {
            current,
            previous,
            camera,
            alpha,
            snapped,
            input,
        } = if scopes.is_some() {
            self.interpolate_retained(alpha)
        } else {
            self.interpolate_snapshot(alpha)
        };
        let models: Vec<_> = match &input {
            InterpolatedInput::Snapshot(snapshot) => snapshot
                .items
                .iter()
                .map(|item| (item.id, item.model))
                .collect(),
            InterpolatedInput::Retained(models) => {
                models.iter().map(|(&id, &model)| (id, model)).collect()
            }
        };
        let alpha = if snapped { 1. } else { alpha };
        let visual_time = previous.1 + alpha * (current.1 - previous.1);
        let controls = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        let batch_len = controls.resource_commands.len();
        // Authored project control evaluation retains its committed simulation
        // clock. Visual time alone cannot create extra presentation eligibility.
        let mut persistent = self.effective_controls(&controls)?;
        let actual_controls = persistent.clone();
        persistent.resource_commands.clear();
        // A different clock sample alone does not justify a new frame. Compare
        // against the last accepted evaluation so a busy submission can retry.
        let started = Instant::now();
        let (input, sampled_geometry) = if self.uncapped_presentation {
            match input {
                InterpolatedInput::Retained(ref transforms) => {
                    self.project_retained(transforms, visual_time as f32)?;
                    (
                        input,
                        Some(SampledGeometry::Retained(self.retained.revision())),
                    )
                }
                InterpolatedInput::Snapshot(mut raw) => {
                    raw.time = visual_time as f32;
                    let (snapshot, animated) = self.enrich_presentation(raw)?;
                    let geometry = snapshot
                        .items
                        .iter()
                        .filter(|item| animated.contains(&item.id))
                        .map(|item| (item.id, item.model, item.mesh.clone()))
                        .collect();
                    (
                        InterpolatedInput::Snapshot(snapshot),
                        Some(SampledGeometry::Snapshot(geometry)),
                    )
                }
            }
        } else {
            (input, None)
        };
        let origin = match &self.presentation_evaluation {
            None => PresentationOrigin::Invalidated,
            Some(old)
                if old.generation != self.presentation_generation
                    || (old.revision != self.presentation_revision && old.tick == current.0)
                    || old.size != [width, height]
                    || old.source_camera != self.camera
                    || old.controls != persistent =>
            {
                PresentationOrigin::Invalidated
            }
            Some(old) if old.tick != current.0 => PresentationOrigin::CommittedState,
            Some(_) if batch_len > 0 => PresentationOrigin::Invalidated,
            Some(old)
                if old.models != models
                    || old.camera != camera
                    || old.sampled_geometry != sampled_geometry =>
            {
                PresentationOrigin::InterpolatedPose
            }
            Some(_) => return Ok(InterpolatedPresentationAttempt::NoFrame),
        };
        let provenance = PresentationProvenance {
            generation: self.presentation_generation,
            previous_tick: if snapped { current.0 } else { previous.0 },
            current_tick: current.0,
            previous_time: if snapped { current.1 } else { previous.1 },
            current_time: current.1,
            alpha,
            visual_time,
            origin,
        };
        let evaluation = PresentationEvaluation {
            sampled_geometry,
            generation: self.presentation_generation,
            tick: current.0,
            revision: self.presentation_revision,
            size: [width, height],
            source_camera: self.camera,
            camera,
            models,
            controls: persistent,
        };
        let snapshot = match input {
            InterpolatedInput::Snapshot(raw) if self.uncapped_presentation => Some(raw),
            InterpolatedInput::Snapshot(mut raw) => {
                raw.time = visual_time as f32;
                Some(self.enrich_presentation(raw)?.0)
            }
            InterpolatedInput::Retained(models) => {
                if !self.uncapped_presentation {
                    self.project_retained(&models, visual_time as f32)?;
                }
                self.retained
                    .expanded_snapshot(self.renderer.as_deref_mut().unwrap(), visual_time as f32)
            }
        };
        let extraction_ms = extraction_started.and_then(|started| self.extraction_ms(started));
        let renderer = self.renderer.as_mut().unwrap();
        renderer.set_frame_profiling(self.frame_profiling);
        let submission = if let Some(snapshot) = snapshot {
            renderer.render_presented(&snapshot, camera, width, height, &actual_controls)
        } else {
            self.retained.sync(renderer.as_mut(), visual_time as f32)?;
            renderer.render_retained_presented(camera, width, height, &actual_controls)
        }?;
        match submission {
            RenderSubmission::Busy => Ok(InterpolatedPresentationAttempt::Busy),
            RenderSubmission::Pending(ticket) => {
                self.pending_presentation = Some(PendingPresentation {
                    ticket,
                    started,
                    host_timings: self.accept_frame_timings(extraction_ms),
                    kind: PendingPresentationKind::Interpolated {
                        evaluation,
                        provenance,
                    },
                });
                self.consume_render_batch(batch_len)?;
                Ok(InterpolatedPresentationAttempt::NoFrame)
            }
            RenderSubmission::Ready(mut frame) => {
                if let Some(timings) = self.accept_frame_timings(extraction_ms) {
                    timings.attach(&mut frame);
                }
                self.consume_render_batch(batch_len)?;
                self.last_render_ms = started.elapsed().as_secs_f64() * 1000.;
                let source_revision = evaluation.revision;
                self.presentation_evaluation = Some(evaluation);
                Ok(InterpolatedPresentationAttempt::Ready(
                    RenderedPresentation {
                        frame: Arc::new(frame),
                        camera,
                        source_revision,
                        provenance,
                    },
                ))
            }
        }
    }

    fn interpolate_retained(&self, alpha: f64) -> InterpolatedScene {
        let current = self.retained.current.as_ref().unwrap();
        let previous = self
            .retained
            .previous
            .as_ref()
            .filter(|_| self.retained.has_objects())
            .unwrap_or(current);
        let alpha = adjacent_alpha(current.tick, previous.tick, alpha);
        let models = self.retained.interpolate(alpha);
        let camera = presentation_camera(
            self.camera,
            previous.target,
            current.target,
            !self.retained.hierarchy_changed,
            alpha,
        );
        let snapped = alpha < 1.
            && camera == self.camera
            && models.is_empty()
            && self.retained.models_changed;
        InterpolatedScene {
            current: (current.tick, current.time),
            previous: (previous.tick, previous.time),
            camera,
            alpha,
            snapped,
            input: InterpolatedInput::Retained(models),
        }
    }

    fn interpolate_snapshot(&self, alpha: f64) -> InterpolatedScene {
        let current = self.presentation_current.as_ref().unwrap();
        let previous = self
            .presentation_previous
            .as_ref()
            .filter(|_| !current.identities.is_empty())
            .unwrap_or(current);
        let alpha = adjacent_alpha(current.tick, previous.tick, alpha);
        let raw = interpolate_scene_models(
            &previous.snapshot,
            &current.snapshot,
            &previous.identities,
            &current.identities,
            alpha,
        );
        let camera = presentation_camera(
            self.camera,
            previous.target,
            current.target,
            !current.identities.is_empty() && previous.identities == current.identities,
            alpha,
        );
        let current_models = current
            .snapshot
            .items
            .iter()
            .map(|item| (item.id, item.model));
        let snapped = alpha < 1.
            && camera == self.camera
            && raw
                .items
                .iter()
                .map(|item| (item.id, item.model))
                .eq(current_models)
            && previous
                .snapshot
                .items
                .iter()
                .map(|item| (item.id, item.model))
                .ne(current
                    .snapshot
                    .items
                    .iter()
                    .map(|item| (item.id, item.model)));
        InterpolatedScene {
            current: (current.tick, current.time),
            previous: (previous.tick, previous.time),
            camera,
            alpha,
            snapped,
            input: InterpolatedInput::Snapshot(raw),
        }
    }
    pub fn apply_candidate(
        &mut self,
        id: &str,
        candidate: CompiledScript,
        reset: bool,
    ) -> Result<(), String> {
        let mut replacements = vec![];
        for (instance, source) in &self.script_sources {
            if source == id {
                let paths =
                    script_asset_paths(&self.document.asset_manifest, candidate.world_inputs())?;
                CompiledScript::validate_asset_paths(&paths)
                    .map_err(|error| format!("Custom '{instance}': {error}"))?;
                let slot = &self.slots[instance];
                let active = slot.lock().map_err(|_| "Custom slot poisoned")?;
                let replacement = candidate
                    .fork_instance()
                    .with_asset_root(&self.root)
                    .map_err(|e| e.to_string())?;
                if !reset {
                    replacement
                        .inherit_state_from(&active)
                        .map_err(|e| e.to_string())?;
                }
                replacements.push((slot.clone(), replacement));
            }
        }
        if replacements.is_empty() {
            return Err("Custom is not connected to the game graph".into());
        }
        for (slot, replacement) in replacements {
            *slot.lock().map_err(|_| "Custom slot poisoned")? = replacement;
        }
        self.reset_presentation_history();
        Ok(())
    }
    pub fn apply_candidate_migrated(
        &mut self,
        id: &str,
        candidate: &CompiledScript,
        state: Value,
    ) -> Result<(), String> {
        let mut replacements = vec![];
        for (instance, source) in &self.script_sources {
            if source == id {
                let paths =
                    script_asset_paths(&self.document.asset_manifest, candidate.world_inputs())?;
                CompiledScript::validate_asset_paths(&paths)
                    .map_err(|error| format!("Custom '{instance}': {error}"))?;
                let replacement = candidate
                    .fork_instance()
                    .with_asset_root(&self.root)
                    .map_err(|e| e.to_string())?;
                replacement
                    .migrate_state(state.clone())
                    .map_err(|e| e.to_string())?;
                replacements.push((self.slots[instance].clone(), replacement));
            }
        }
        if replacements.is_empty() {
            return Err("Custom is not connected".into());
        }
        for (slot, replacement) in replacements {
            *slot.lock().map_err(|_| "Custom slot poisoned")? = replacement;
        }
        self.reset_presentation_history();
        Ok(())
    }
    pub fn has_renderer(&self) -> bool {
        self.renderer.is_some()
    }
    pub fn retirement_signal(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.retired.clone()
    }
    pub fn graphics_only_change(&self, document: &GraphDocument) -> bool {
        graphics_only_change(&self.composition.modules, &self.document, document)
    }
    fn validate_session_compatibility(&self, document: &GraphDocument) -> Result<(), String> {
        if self.simulation_started
            && document
                .game
                .as_ref()
                .and_then(|game| game.player_preferences.as_ref())
                != self
                    .document
                    .game
                    .as_ref()
                    .and_then(|game| game.player_preferences.as_ref())
        {
            return Err(
                "Player preferences identity changed; replace the complete host explicitly".into(),
            );
        }
        if document.game.as_ref().map(|game| &game.execution)
            != self.document.game.as_ref().map(|game| &game.execution)
        {
            return Err("Game execution changed; replace the complete host explicitly".into());
        }
        let world = |document: &GraphDocument| -> Result<(String, String, Value), String> {
            let node = match &self.options.render {
                RenderMode::Graph => self.composition.modules.render_route(document)?.world,
                RenderMode::Headless { world_node } => {
                    self.composition.modules.world_node(document, world_node)?
                }
            };
            Ok((node.id.clone(), node.module.clone(), node.params.clone()))
        };
        if world(document)? != world(&self.document)? {
            return Err(
                "Selected world route or parameters changed; replace the complete host explicitly"
                    .into(),
            );
        }
        Ok(())
    }
    pub fn sync_document(&mut self, document: &GraphDocument) -> Result<(), String> {
        if document == self.document.as_ref() {
            return Ok(());
        }
        self.validate_script_asset_manifest(document)?;
        validate_host_contracts(&self.composition, document, &self.options.render)?;
        self.validate_session_compatibility(document)?;
        if !self.simulation_started
            && self.session.state().tick == 0
            && self.session.state().time == 0.
            && document.game != self.document.game
        {
            return self.refresh_author_preview(document);
        }
        if document.execution_eq_with_registry(&self.document, &self.composition.modules) {
            return self.accept_document(document);
        }
        if self.renderer.is_none() {
            if !document
                .root
                .execution_eq_with_registry(&self.document.root, &self.composition.modules)
            {
                return Err("Headless engine structure changed; rebuild explicitly".into());
            }
            return self.accept_document(document);
        }
        if let Some((failed, error)) = &self.rejected_render
            && failed.execution_eq_with_registry(document, &self.composition.modules)
            && !self
                .rejected_render_dependencies
                .as_mut()
                .is_some_and(|watch| watch.changed(document, &self.composition.modules))
        {
            return Err(error.clone());
        }
        let modules = &self.composition.modules;
        let current = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        let controls = retained_render_controls(modules, &self.document, document, &current)?;
        let changed = renderer_key(modules, document)? != renderer_key(modules, &self.document)?;
        let dependencies = RendererDependencyWatch::new(document, modules);
        let result: Result<Option<Box<dyn FrameRenderer>>, String> = (|| {
            validate_candidate_controls(modules, document, &controls, self.session.state().time)?;
            if changed {
                let node = modules.render_route(document)?.renderer;
                let previous = modules.render_route(&self.document)?.renderer;
                let candidate = if previous.module == node.module {
                    self.renderer
                        .as_mut()
                        .unwrap()
                        .prepare_candidate(node, document)?
                } else {
                    None
                };
                let mut candidate = match candidate {
                    Some(candidate) => candidate,
                    None => modules.create_renderer(node, document)?,
                };
                candidate.set_presentation_target(self.presentation_target.clone())?;
                Ok(Some(candidate))
            } else {
                Ok(None)
            }
        })();
        let candidate = match result {
            Ok(candidate) => candidate,
            Err(error) => {
                self.rejected_render = Some((document.clone(), error.clone()));
                self.rejected_render_dependencies = Some(dependencies);
                return Err(error);
            }
        };
        self.accept_render_document(document, controls)?;
        if let Some(candidate) = candidate {
            self.device = candidate.backend_name().into();
            self.renderer = Some(candidate);
        }
        self.rejected_render = None;
        self.rejected_render_dependencies = None;
        Ok(())
    }
    pub fn preparation_activity(&self) -> Option<ActivitySnapshot> {
        self.render_activity.as_ref().map(BuildProgress::snapshot)
    }
    /// Service errors remain visible after later successful operations. External
    /// effects run after game publication and cannot reject that committed tick
    /// or restart; callers must still acknowledge input and advance the epoch.
    pub fn activities(&self) -> Vec<ActivitySnapshot> {
        self.render_activity
            .iter()
            .chain(self.service_activity.iter())
            .map(BuildProgress::snapshot)
            .collect()
    }
    fn record_service_error(&mut self, operation: &str, error: String) {
        let activity = self.service_activity.get_or_insert_with(|| {
            let activity = BuildProgress::new("Game services");
            activity.stage("Game state accepted; service reported an error");
            activity
        });
        activity.fail(format!("After committed {operation}: {error}"));
    }
    pub fn has_pending_preparation(&self) -> bool {
        self.render_preparation.is_some()
    }
    pub fn cancel_preparation(&mut self) {
        if let Some(job) = self.render_preparation.take() {
            job.progress
                .succeed("Request superseded; current renderer preserved");
            job.retire();
        }
    }
    pub fn sync_document_deferred(&mut self, document: &GraphDocument) -> Result<(), String> {
        self.validate_script_asset_manifest(document)?;
        validate_host_contracts(&self.composition, document, &self.options.render)?;
        self.validate_session_compatibility(document)?;
        if !self.simulation_started
            && self.session.state().tick == 0
            && self.session.state().time == 0.
            && document.game != self.document.game
        {
            return self.refresh_author_preview(document);
        }
        if self
            .rejected_preparation
            .as_ref()
            .is_some_and(|(failed, _)| {
                !failed.execution_eq_with_registry(document, &self.composition.modules)
            })
        {
            self.rejected_preparation = None;
            self.rejected_preparation_dependencies = None;
            self.render_activity = None;
        }
        self.poll_preparation(document)?;
        if document == self.document.as_ref() {
            return Ok(());
        }
        if document.execution_eq_with_registry(&self.document, &self.composition.modules) {
            self.cancel_preparation();
            return self.accept_document(document);
        }
        if self.renderer.is_none()
            || renderer_key(&self.composition.modules, document)?
                == renderer_key(&self.composition.modules, &self.document)?
        {
            self.cancel_preparation();
            return self.sync_document(document);
        }
        if let Some((failed, error)) = &self.rejected_preparation
            && failed.execution_eq_with_registry(document, &self.composition.modules)
            && !self
                .rejected_preparation_dependencies
                .as_mut()
                .is_some_and(|watch| watch.changed(document, &self.composition.modules))
        {
            return Err(error.clone());
        }
        if self.render_preparation.is_some() {
            return Ok(());
        }
        let candidate = document.clone();
        let modules = self.composition.modules.clone();
        let current = self
            .overrides
            .lock()
            .map_err(|_| "Render controls poisoned")?
            .clone();
        let controls = retained_render_controls(&modules, &self.document, document, &current)?;
        let worker_document = candidate.clone();
        let time = self.session.state().time;
        let progress = BuildProgress::new("Game / Scene renderer");
        let worker_progress = progress.clone();
        let dependencies = RendererDependencyWatch::new(document, &modules);
        let (receiver, job) = module_engine_script::spawn_job(move |cancelled| {
            worker_progress
                .stage("Preparing the selected renderer; current frame remains available");
            (|| {
                check_preparation_cancelled(cancelled)?;
                validate_candidate_controls(&modules, &worker_document, &controls, time)?;
                let node = modules.render_route(&worker_document)?.renderer;
                let mut renderer = modules.create_renderer(node, &worker_document)?;
                check_preparation_cancelled(cancelled)?;
                renderer.set_detailed_stats(false);
                Ok(renderer)
            })()
        });
        self.render_activity = Some(progress.clone());
        self.render_preparation = Some(RenderPreparation {
            document: candidate,
            receiver,
            progress,
            dependencies,
            _job: Some(job),
        });
        self.rejected_preparation = None;
        self.rejected_preparation_dependencies = None;
        Ok(())
    }
    pub fn poll_preparation(&mut self, document: &GraphDocument) -> Result<(), String> {
        validate_host_contracts(&self.composition, document, &self.options.render)?;
        self.validate_session_compatibility(document)?;
        if self
            .rejected_preparation
            .as_ref()
            .is_some_and(|(failed, _)| {
                !failed.execution_eq_with_registry(document, &self.composition.modules)
            })
        {
            self.rejected_preparation = None;
            self.rejected_preparation_dependencies = None;
            self.render_activity = None;
        }
        let Some(job) = &self.render_preparation else {
            return Ok(());
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Renderer preparation thread ended without a result".into())
            }
        };
        let job = self.render_preparation.take().unwrap();
        if !job
            .document
            .execution_eq_with_registry(document, &self.composition.modules)
        {
            job.progress
                .succeed("Stale request superseded; current renderer preserved");
            retire_in_background(result);
            return Ok(());
        }
        let candidate = result.and_then(|mut candidate| {
            let validation = (|| {
                let current = self
                    .overrides
                    .lock()
                    .map_err(|_| "Render controls poisoned")?
                    .clone();
                let controls = retained_render_controls(
                    &self.composition.modules,
                    &self.document,
                    document,
                    &current,
                )?;
                validate_candidate_controls(
                    &self.composition.modules,
                    document,
                    &controls,
                    self.session.state().time,
                )?;
                candidate.set_presentation_target(self.presentation_target.clone())?;
                self.accept_render_document(document, controls)
            })();
            if let Err(error) = validation {
                retire_in_background(candidate);
                return Err(error);
            }
            Ok(candidate)
        });
        match candidate {
            Ok(candidate) => {
                self.device = candidate.backend_name().into();
                let old = self.renderer.replace(candidate);
                self.rejected_render = None;
                self.rejected_render_dependencies = None;
                self.rejected_preparation = None;
                self.rejected_preparation_dependencies = None;
                job.progress
                    .succeed("New renderer applied; game state preserved");
                retire_in_background(old);
                Ok(())
            }
            Err(error) => {
                job.progress.fail(error.clone());
                self.rejected_preparation = Some((document.clone(), error.clone()));
                self.rejected_preparation_dependencies = Some(job.dependencies.clone());
                Err(error)
            }
        }
    }
    pub fn accepted_document(&self) -> &GraphDocument {
        &self.document
    }
    /// A stable read-only generation shared with the host's script bindings.
    /// Retaining it across an edit keeps that version, never a mutable view.
    pub fn shared_document(&self) -> Arc<GraphDocument> {
        Arc::clone(&self.document)
    }

    pub(crate) fn accepted_execution_eq(&self, document: &GraphDocument) -> bool {
        self.document
            .execution_eq_with_registry(document, &self.composition.modules)
    }
    fn validate_script_asset_manifest(&self, document: &GraphDocument) -> Result<(), String> {
        if document.asset_manifest == self.document.asset_manifest {
            return Ok(());
        }
        // Only installed scheduled instances consume this table. An unused
        // Custom declaration must not impose a requirement on project edits.
        for (instance, slot) in &self.slots {
            let active = slot.lock().map_err(|_| "Custom slot poisoned")?;
            let paths = script_asset_paths(&document.asset_manifest, active.world_inputs())?;
            CompiledScript::validate_asset_paths(&paths)
                .map_err(|error| format!("Custom '{instance}': {error}"))?;
        }
        Ok(())
    }
    fn accept_render_document(
        &mut self,
        document: &GraphDocument,
        controls: RenderOverrides,
    ) -> Result<(), String> {
        self.publish_document(document, Some(controls))?;
        self.presentation_revision = next_presentation_revision();
        self.reset_presentation_history();
        Ok(())
    }
    fn accept_document(&mut self, document: &GraphDocument) -> Result<(), String> {
        self.publish_document(document, None)
    }
    fn publish_document(
        &mut self,
        document: &GraphDocument,
        controls: Option<RenderOverrides>,
    ) -> Result<(), String> {
        self.validate_script_asset_manifest(document)?;
        let published = Arc::new(document.clone());
        // Acquire every fallible guard before replacing even the first field.
        // A failed settings lock must leave both document readers on the old
        // generation, along with the controls for the still active renderer.
        let mut live = self
            .live_document
            .lock()
            .map_err(|_| "Game configuration poisoned")?;
        let update = match controls {
            Some(value) => Some((
                self.overrides
                    .lock()
                    .map_err(|_| "Render controls poisoned")?,
                value,
            )),
            None => None,
        };
        let mut settings = self
            .player_settings
            .lock()
            .map_err(|_| "Player settings poisoned")?;
        settings.reconcile(&published);
        self.document = Arc::clone(&published);
        *live = published;
        if let Some((mut target, value)) = update {
            *target = value;
        }
        Ok(())
    }
}

impl Drop for GameHost {
    fn drop(&mut self) {
        self.discard_pending_presentation();
    }
}
