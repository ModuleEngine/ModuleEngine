//! Published engine blueprints shared by authoring and Player applications.
//! The saved profile defines identity and availability. A Full project's local
//! graph/settings may evolve independently; exact active locks still apply.
//! Frozen Team architecture and package/SDK file verification remain caller policy.

use module_engine_core::{
    CompositionContext, EngineConfiguration, ExecutionGraph, Graph, GraphDocument, ProfileIdentity,
    SdkIdentity, WORLD_STORE_CONTRACT,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "EngineBlueprintWire")]
pub struct EngineBlueprint {
    pub root: Graph,
    pub engine: EngineConfiguration,
    pub shader_sources: BTreeMap<String, String>,
    /// Explicit schedule for New/Empty; absence of a previous game is not a
    /// reason to select a genre. Existing projects retain their own schedule.
    pub default_execution: ExecutionGraph,
    /// Permitted source modules, not an activity list or another version map.
    /// Graph/settings/scheduled systems determine which contracts require pins.
    pub available_modules: BTreeSet<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineBlueprintWire {
    pub root: Graph,
    pub engine: EngineConfiguration,
    pub shader_sources: BTreeMap<String, String>,
    /// Explicit schedule for New/Empty; absence of a previous game is not a
    /// reason to select a genre. Existing projects retain their own schedule.
    pub default_execution: ExecutionGraph,
    /// Permitted source modules, not an activity list or another version map.
    /// Graph/settings/scheduled systems determine which contracts require pins.
    pub available_modules: BTreeSet<String>,
    #[serde(default)]
    custom_sources: BTreeMap<String, String>,
}
impl TryFrom<EngineBlueprintWire> for EngineBlueprint {
    type Error = String;
    fn try_from(wire: EngineBlueprintWire) -> Result<Self, String> {
        for module in &wire.available_modules {
            module_engine_core::validate_native_module(module)?;
        }
        if !wire.custom_sources.is_empty() {
            return Err("Unsupported legacy Custom Rust sources in Engine profile; use a native Cargo game project. Original data was not changed".into());
        }
        Ok(Self {
            root: wire.root,
            engine: wire.engine,
            shader_sources: wire.shader_sources,
            default_execution: wire.default_execution,
            available_modules: wire.available_modules,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineProfile {
    pub identity: ProfileIdentity,
    pub blueprint: EngineBlueprint,
    /// Required reader support for a bound post-effect package. The installed
    /// shader snapshot remains ordinary gpu.custom data in the authored graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    post_effect_package_schema: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bindings: Option<EngineBindings>,
}

/// Reader requirements for explicit slots. Graph and exact pins retain the
/// implementation ID and version, so neither needs to be duplicated here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineBindings {
    world_store: String,
}

pub const POST_EFFECT_PACKAGE_BINDING: &str = "post_effect_package";

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostEffectPackageId {
    pub id: String,
    pub version: String,
}

impl PostEffectPackageId {
    pub fn is_valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 64
            && self.id.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte)
            })
            && self.version.split('.').count() == 3
            && self
                .version
                .split('.')
                .all(|number| number.parse::<u32>().is_ok_and(|n| n.to_string() == number))
    }
}

impl std::fmt::Display for PostEffectPackageId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} {}", self.id, self.version)
    }
}

fn validate_post_effect_bindings(graph: &Graph) -> Result<bool, String> {
    let mut bound = false;
    for node in &graph.nodes {
        if node.module == "gpu.custom"
            && let Some(binding) = node.params.get(POST_EFFECT_PACKAGE_BINDING)
        {
            let package: PostEffectPackageId =
                serde_json::from_value(binding.clone()).map_err(|error| {
                    format!("Pass '{}': invalid post-effect binding: {error}", node.id)
                })?;
            if !package.is_valid() {
                return Err(format!(
                    "Pass '{}': invalid post-effect package ID or version",
                    node.id
                ));
            }
            bound = true;
        }
        if let Some(graph) = node.subgraph.as_deref() {
            bound |= validate_post_effect_bindings(graph)?;
        }
    }
    Ok(bound)
}

impl EngineProfile {
    pub fn new(
        id: impl Into<String>,
        version: impl Into<String>,
        blueprint: EngineBlueprint,
    ) -> Result<Self, String> {
        let identity = ProfileIdentity::from_payload(id, version, &blueprint)?;
        let post_effect_package_schema =
            validate_post_effect_bindings(&blueprint.root)?.then_some(1);
        let profile = Self {
            identity,
            blueprint,
            post_effect_package_schema,
            bindings: None,
        };
        profile.validate()?;
        Ok(profile)
    }

    pub fn validate(&self) -> Result<(), String> {
        for module in &self.blueprint.available_modules {
            module_engine_core::validate_native_module(module)?;
        }
        module_engine_core::validate_native_only_graph(&self.blueprint.root)?;
        module_engine_core::validate_native_only_execution(&self.blueprint.default_execution)?;
        if let Some(bindings) = &self.bindings
            && bindings.world_store != WORLD_STORE_CONTRACT
        {
            return Err(format!(
                "World input requires {WORLD_STORE_CONTRACT}, saved binding is '{}'",
                bindings.world_store
            ));
        }
        self.validate_blueprint_identity()?;
        self.validate_post_effect_package_reader(&self.blueprint.root)?;
        if self
            .blueprint
            .available_modules
            .iter()
            .any(|id| id.trim().is_empty() || id.chars().any(char::is_control))
        {
            return Err("Engine profile availability needs nonempty module IDs".into());
        }
        for node in self
            .blueprint
            .default_execution
            .stages
            .iter()
            .flat_map(|stage| &stage.nodes)
        {
            if !self.blueprint.available_modules.contains(&node.module) {
                return Err(format!(
                    "Engine profile default schedule requires unavailable module '{}'",
                    node.module
                ));
            }
        }
        Ok(())
    }

    fn validate_blueprint_identity(&self) -> Result<(), String> {
        let blueprint = serde_json::to_value(&self.blueprint).map_err(|error| error.to_string())?;
        let payload = |blueprint: Value| match &self.bindings {
            Some(bindings) => serde_json::json!([blueprint, bindings]),
            None => blueprint,
        };
        match self.identity.validate_payload(&payload(blueprint.clone())) {
            Ok(()) => Ok(()),
            Err(native_error) => {
                // The only compatibility framing is the old empty source map.
                // Prove the original exact fingerprint; never repin or admit text.
                let mut legacy = blueprint;
                legacy
                    .as_object_mut()
                    .ok_or("Engine blueprint must be an object")?
                    .insert("custom_sources".into(), serde_json::json!({}));
                self.identity
                    .validate_payload(&payload(legacy))
                    .map_err(|_| native_error)
            }
        }
    }

    fn validate_post_effect_package_reader(&self, graph: &Graph) -> Result<(), String> {
        let bound = validate_post_effect_bindings(graph)?;
        match self.post_effect_package_schema {
            Some(1) => Ok(()),
            None if !bound => Ok(()),
            None => Err(
                "Bound post-effect packages require Engine profile post_effect_package_schema 1"
                    .into(),
            ),
            Some(version) => Err(format!(
                "Unsupported Engine profile post_effect_package_schema {version}; expected 1"
            )),
        }
    }

    pub fn with_post_effect_package_reader(mut self) -> Self {
        self.post_effect_package_schema = Some(1);
        self
    }

    pub fn has_world_store_binding(&self) -> bool {
        self.bindings.is_some()
    }

    pub fn with_world_store_reader(mut self) -> Result<Self, String> {
        let bindings = EngineBindings {
            world_store: WORLD_STORE_CONTRACT.into(),
        };
        self.identity = ProfileIdentity::from_payload(
            &self.identity.id,
            &self.identity.version,
            &(&self.blueprint, &bindings),
        )?;
        self.bindings = Some(bindings);
        Ok(self)
    }

    /// Called by an explicit world replacement after changing the graph candidate.
    pub fn bind_world_store(
        document: &mut GraphDocument,
        composition: &CompositionContext,
    ) -> Result<(), String> {
        let previous = Self::from_document(document)?;
        let world = composition.modules.render_route(document)?.world;
        let module = world.module.clone();
        if !previous.blueprint.available_modules.contains(&module) {
            return Err(format!(
                "World input {WORLD_STORE_CONTRACT}: '{module}' is unavailable in the selected profile"
            ));
        }
        let version = composition.modules.module_version(&module).ok_or_else(|| {
            format!("World input {WORLD_STORE_CONTRACT}: '{module}' has no installed version")
        })?;
        let selected = previous.clone().with_world_store_reader()?;
        let profile = selected.document_value()?;
        let lock = document
            .engine_lock
            .as_ref()
            .ok_or("World binding requires an exact engine lock")?;
        let lock = lock.bind_provider(
            &previous.identity,
            selected.identity,
            &mut document.module_versions,
            &module,
            version,
        )?;
        document.engine_profile = Some(profile);
        document.engine_lock = Some(lock);
        Ok(())
    }

    /// Project only the immutable Player copy. Validate the original profile and
    /// lock before clearing either map, including inactive blueprint sources.
    pub fn player_projection(
        document: &GraphDocument,
        composition: &CompositionContext,
    ) -> Result<GraphDocument, String> {
        let mut profile = Self::from_document(document)?;
        profile.validate_document(document, composition)?;
        let mut runtime = document.clone();
        runtime.shader_sources.clear();
        if !profile.blueprint.shader_sources.is_empty() {
            let previous = profile.identity.clone();
            profile.blueprint.shader_sources.clear();
            let payload = match &profile.bindings {
                Some(bindings) => serde_json::json!([profile.blueprint, bindings]),
                None => serde_json::json!(profile.blueprint),
            };
            profile.identity =
                ProfileIdentity::from_payload(&previous.id, &previous.version, &payload)?;
            let lock = document
                .engine_lock
                .as_ref()
                .ok_or("Player requires an exact engine lock")?;
            runtime.engine_lock = Some(lock.for_player_profile(
                &previous,
                profile.identity.clone(),
                &document.module_versions,
            )?);
            runtime.engine_profile = Some(profile.document_value()?);
        }
        profile.validate_document(&runtime, composition)?;
        Ok(runtime)
    }

    pub fn document_value(&self) -> Result<Value, String> {
        self.validate()?;
        serde_json::to_value(self).map_err(|error| format!("Engine profile JSON: {error}"))
    }

    /// Read the retained profile, never a mutable catalog fallback or a profile
    /// inferred from the current game's schedule/installed modules.
    pub fn from_document(document: &GraphDocument) -> Result<Self, String> {
        let value = document.engine_profile.as_ref().ok_or(
            "Project has no selected Engine profile; choose one through New or explicit migration",
        )?;
        let profile: Self = serde_json::from_value(value.clone())
            .map_err(|error| format!("Saved Engine profile: {error}"))?;
        profile.validate()?;
        profile.validate_post_effect_package_reader(&document.root)?;
        Ok(profile)
    }

    /// Validate the saved published payload, selection and exact active pins.
    /// This deliberately does not compare the current root/settings to the base
    /// blueprint. Actual installed SDK identity is checked by validate_with_sdk
    /// or CompositionContext::validate_lock at the host/compile boundary.
    pub fn validate_document(
        &self,
        document: &GraphDocument,
        composition: &CompositionContext,
    ) -> Result<(), String> {
        self.validate()?;
        let saved = Self::from_document(document)?;
        if &saved != self {
            return Err("Saved Engine profile differs from the selected published profile".into());
        }
        if document.schema_version != 4 {
            return Err("Engine profiles require explicit format 4 migration".into());
        }
        let lock = document
            .engine_lock
            .as_ref()
            .ok_or("Selected Engine profile requires an exact engine lock")?;
        lock.validate_profile(&self.identity)?;
        lock.validate_integrity(&document.module_versions)?;
        let required = composition.required_contracts(document)?;
        for id in required.module_versions.keys() {
            if !self.blueprint.available_modules.contains(id) {
                return Err(format!(
                    "Selected Engine profile '{}' does not provide required module '{id}'",
                    self.identity.id
                ));
            }
        }
        require_pins(
            "module",
            &required.module_versions,
            &document.module_versions,
        )?;
        require_pins(
            "component schema",
            &required.component_schemas,
            &lock.component_schemas,
        )?;
        require_pins(
            "system state schema",
            &required.system_state_schemas,
            &lock.system_state_schemas,
        )?;

        Ok(())
    }

    /// Callers with checked SDK evidence can perform the complete portable
    /// profile+lock check together. Native-only projects need no SDK installation.
    pub fn validate_with_sdk(
        &self,
        document: &GraphDocument,
        composition: &CompositionContext,
        installed_sdk: Option<&SdkIdentity>,
    ) -> Result<(), String> {
        self.validate_document(document, composition)?;
        composition.validate_lock(document, installed_sdk)
    }
}

fn require_pins<T: PartialEq>(
    kind: &str,
    required: &BTreeMap<String, T>,
    pins: &BTreeMap<String, T>,
) -> Result<(), String> {
    for (id, installed) in required {
        match pins.get(id) {
            None => return Err(format!("Required {kind} '{id}' has no exact pin")),
            Some(pinned) if pinned != installed => {
                return Err(format!("Required {kind} '{id}' differs from its exact pin"));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{
        GameProject, ModuleRegistry, SystemRegistry, WorldKind, demo_document,
    };
    use serde_json::json;

    fn composition() -> CompositionContext {
        let mut systems = SystemRegistry::builtin();
        systems.install_module("fixture.extra", "1").unwrap();
        CompositionContext::new(ModuleRegistry::builtin(), systems).unwrap()
    }

    fn blueprint(composition: &CompositionContext) -> EngineBlueprint {
        let document = demo_document(WorldKind::Objects);
        let mut available_modules = composition
            .required_contracts(&document)
            .unwrap()
            .module_versions
            .into_keys()
            .collect::<BTreeSet<_>>();
        available_modules.insert("world.ecs".into());
        EngineBlueprint {
            root: document.root,
            engine: document.engine,
            shader_sources: document.shader_sources,
            default_execution: ExecutionGraph::default(),
            available_modules,
        }
    }

    fn profile(composition: &CompositionContext) -> EngineProfile {
        EngineProfile::new("fixture.engine", "1", blueprint(composition)).unwrap()
    }

    fn document(profile: &EngineProfile, composition: &CompositionContext) -> GraphDocument {
        let mut document = demo_document(WorldKind::Objects);
        document.schema_version = 4;
        document.engine_profile = Some(profile.document_value().unwrap());
        document.game = Some(GameProject::empty());
        composition
            .capture_lock(
                &document,
                profile.identity.clone(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        document
    }

    #[test]
    fn empty_legacy_source_framing_preserves_native_profile_identity_across_reload() {
        let composition = composition();
        for bound in [false, true] {
            let mut native = profile(&composition);
            if bound {
                native = native.with_world_store_reader().unwrap();
            }
            let mut legacy_blueprint = serde_json::to_value(&native.blueprint).unwrap();
            legacy_blueprint["custom_sources"] = json!({});
            let payload = match &native.bindings {
                Some(bindings) => json!([legacy_blueprint, bindings]),
                None => legacy_blueprint,
            };
            native.identity = ProfileIdentity::from_payload(
                &native.identity.id,
                &native.identity.version,
                &payload,
            )
            .unwrap();
            let identity = native.identity.clone();
            native.validate().unwrap();
            let encoded = native.document_value().unwrap();
            assert!(encoded["blueprint"].get("custom_sources").is_none());
            let mut reloaded: EngineProfile = serde_json::from_value(encoded).unwrap();
            reloaded.validate().unwrap();
            assert_eq!(reloaded.identity, identity);
            reloaded
                .blueprint
                .shader_sources
                .insert("modified".into(), "text".into());
            assert!(
                reloaded
                    .validate()
                    .unwrap_err()
                    .contains("fingerprint differs")
            );
        }
    }

    #[test]
    fn native_blueprint_rejects_retired_sources_and_nested_nodes() {
        let composition = composition();
        let original = blueprint(&composition);
        let mut value = serde_json::to_value(&original).unwrap();
        value["custom_sources"] = json!({"legacy":"fn old() {}"});
        assert!(
            serde_json::from_value::<EngineBlueprint>(value)
                .unwrap_err()
                .to_string()
                .contains("legacy Custom Rust")
        );
        let mut value = serde_json::to_value(&original).unwrap();
        value["custom_sources"] = json!({});
        assert_eq!(
            serde_json::from_value::<EngineBlueprint>(value).unwrap(),
            original
        );
        let mut retired = original.clone();
        retired
            .available_modules
            .insert("custom.rust.update".into());
        let value = serde_json::to_value(&retired).unwrap();
        assert!(serde_json::from_value::<EngineBlueprint>(value).is_err());
        assert!(EngineProfile::new("fixture", "1", retired).is_err());
        let mut nested = original.clone();
        nested.root.nodes[2].subgraph.as_mut().unwrap().nodes[0].module = "custom.rust".into();
        assert!(
            EngineProfile::new("fixture", "1", nested)
                .unwrap_err()
                .contains("legacy Custom Rust")
        );
        let mut shader = original;
        shader
            .shader_sources
            .insert("custom".into(), "// HLSL".into());
        EngineProfile::new("fixture", "1", shader).unwrap();
    }

    #[test]
    fn explicit_world_binding_reuses_the_connected_node_and_exact_pin_map() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        assert!(
            document
                .engine_profile
                .as_ref()
                .unwrap()
                .get("bindings")
                .is_none()
        );
        document.module_versions.remove("world.ecs");
        composition
            .capture_lock(
                &document,
                profile.identity.clone(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        let previous = document.engine_lock.clone().unwrap();
        let nodes = &mut document.root.nodes;
        nodes[0].module = "world.ecs".into();
        let old_pins = document.module_versions.clone();
        EngineProfile::bind_world_store(&mut document, &composition).unwrap();
        let bound = EngineProfile::from_document(&document).unwrap();
        assert!(bound.has_world_store_binding());
        assert_eq!(
            document.engine_profile.as_ref().unwrap()["bindings"],
            json!({"world_store": WORLD_STORE_CONTRACT})
        );
        assert_eq!(
            composition
                .modules
                .render_route(&document)
                .unwrap()
                .world
                .module,
            "world.ecs"
        );
        assert_eq!(
            document.module_versions.remove("world.ecs").as_deref(),
            composition.module_version("world.ecs")
        );
        assert_eq!(document.module_versions, old_pins);
        document.module_versions.insert(
            "world.ecs".into(),
            composition.module_version("world.ecs").unwrap().into(),
        );
        let lock = document.engine_lock.as_ref().unwrap();
        assert_eq!(lock.sdk, previous.sdk);
        assert_eq!(lock.component_schemas, previous.component_schemas);
        assert_eq!(lock.system_state_schemas, previous.system_state_schemas);
        assert_ne!(lock.profile.fingerprint, previous.profile.fingerprint);
        bound
            .validate_with_sdk(&document, &composition, Some(&SdkIdentity::current()))
            .unwrap();

        let mut incompatible = document.clone();
        incompatible.engine_profile.as_mut().unwrap()["bindings"]["world_store"] =
            json!("world.store@2");
        assert_eq!(
            EngineProfile::from_document(&incompatible).unwrap_err(),
            "World input requires world.store@1, saved binding is 'world.store@2'"
        );
        document
            .engine_profile
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("bindings");
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("fingerprint differs")
        );
    }

    #[test]
    fn identity_covers_sources_settings_default_schedule_and_availability() {
        let composition = composition();
        let original = profile(&composition);
        let changes: [fn(&mut EngineBlueprint); 5] = [
            |blueprint| blueprint.root.nodes[0].module = "world.ecs".into(),
            |blueprint| blueprint.engine.initialized = true,
            |blueprint| {
                blueprint
                    .default_execution
                    .resources
                    .push(module_engine_core::SystemResource {
                        name: "native.fixture".into(),
                        data_type: "Value".into(),
                        external: true,
                        initial: Value::Null,
                    })
            },
            |blueprint| {
                blueprint
                    .shader_sources
                    .insert("engine shader".into(), "text".into());
            },
            |blueprint| {
                blueprint.available_modules.insert("fixture.extra".into());
            },
        ];
        for change in changes {
            let mut changed = original.clone();
            change(&mut changed.blueprint);
            assert!(changed.validate().unwrap_err().contains("fingerprint"));
        }
        let mut changed = original;
        changed
            .blueprint
            .default_execution
            .resources
            .push(module_engine_core::SystemResource {
                name: "explicit resource".into(),
                data_type: "Fixture/1".into(),
                external: false,
                initial: Value::Null,
            });
        assert!(changed.validate().is_err());
    }

    #[test]
    fn retained_profile_roundtrips_and_missing_or_malformed_selection_has_no_fallback() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        let encoded = serde_json::to_vec(&document).unwrap();
        let reopened: GraphDocument = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(EngineProfile::from_document(&reopened).unwrap(), profile);
        profile
            .validate_with_sdk(&reopened, &composition, Some(&SdkIdentity::current()))
            .unwrap();
        document.engine_profile = None;
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("no selected Engine profile")
        );
        document.engine_profile =
            Some(json!({"identity":profile.identity,"blueprint":profile.blueprint,"unknown":true}));
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("unknown field")
        );
    }

    #[test]
    fn post_effect_binding_requires_a_supported_reader_and_exact_id() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        assert!(
            document
                .engine_profile
                .as_ref()
                .unwrap()
                .get("post_effect_package_schema")
                .is_none()
        );
        document.root.nodes.push(module_engine_core::make_node(
            "effect",
            "gpu.custom",
            "Effect",
            [0., 0.],
            json!({"post_effect_package": {"id":"sample", "version":"1.0.0"}}),
        ));
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("schema 1")
        );
        document.engine_profile = Some(
            profile
                .with_post_effect_package_reader()
                .document_value()
                .unwrap(),
        );
        assert!(EngineProfile::from_document(&document).is_ok());
        document.root.nodes.last_mut().unwrap().params[POST_EFFECT_PACKAGE_BINDING]["version"] =
            json!("latest");
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("invalid post-effect package ID or version")
        );
        document.root.nodes.pop();
        document.engine_profile.as_mut().unwrap()["post_effect_package_schema"] = json!(2);
        assert!(
            EngineProfile::from_document(&document)
                .unwrap_err()
                .contains("Unsupported Engine profile")
        );
    }

    #[test]
    fn local_full_engine_graph_and_settings_can_differ_from_published_base() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "world")
            .unwrap()
            .module = "world.ecs".into();
        document.engine.initialized = true;
        composition
            .capture_lock(
                &document,
                profile.identity.clone(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        assert_ne!(document.root, profile.blueprint.root);
        assert_ne!(document.engine, profile.blueprint.engine);
        profile.validate_document(&document, &composition).unwrap();
        assert_eq!(EngineProfile::from_document(&document).unwrap(), profile);
    }

    #[test]
    fn installed_module_outside_selected_availability_rejects_even_with_fresh_lock() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        document
            .engine
            .enabled_modules
            .insert("fixture.extra".into());
        composition
            .capture_lock(
                &document,
                profile.identity.clone(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        assert!(
            profile
                .validate_document(&document, &composition)
                .unwrap_err()
                .contains("does not provide required module 'fixture.extra'")
        );
    }

    #[test]
    fn profile_selection_and_exact_pins_cannot_be_silently_replaced() {
        let composition = composition();
        let profile = profile(&composition);
        let original = document(&profile, &composition);
        let mut selected = original.clone();
        let another = EngineProfile::new("another.engine", "1", profile.blueprint.clone()).unwrap();
        composition
            .capture_lock(&selected, another.identity, Some(SdkIdentity::current()))
            .unwrap()
            .apply_to(&mut selected);
        assert!(
            profile
                .validate_document(&selected, &composition)
                .unwrap_err()
                .contains("selected exact profile")
        );
        let mut pin = original.clone();
        pin.module_versions.remove("world.objects");
        assert!(profile.validate_document(&pin, &composition).is_err());
        let mut payload = original;
        payload.engine_profile.as_mut().unwrap()["blueprint"]["available_modules"] = json!([]);
        assert!(
            EngineProfile::from_document(&payload)
                .unwrap_err()
                .contains("fingerprint")
        );
    }

    #[test]
    fn inactive_catalog_versions_are_archived_without_invalidating_profile() {
        let composition = composition();
        let profile = profile(&composition);
        let mut document = document(&profile, &composition);
        document
            .module_versions
            .insert("fixture.extra".into(), "unrelated old version".into());
        composition
            .capture_lock(
                &document,
                profile.identity.clone(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        profile.validate_document(&document, &composition).unwrap();
        assert_eq!(
            document.module_versions["fixture.extra"],
            "unrelated old version"
        );
        assert!(profile.blueprint.default_execution.stages.is_empty());
    }
}
