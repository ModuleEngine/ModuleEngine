mod counter;
use module_engine_core::*;
use module_engine_player::package::{self, PlayerManifest};
use module_engine_project::{EngineBlueprint, EngineProfile, hash_file};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

// The bootstrap writes this file before Cargo is invoked. Each project owns its
// pin independently; neither runtime launch nor Cargo searches for the engine.
const SDK_PIN: &str = include_str!("../sdk.lock.json");

fn composition(root: &Path) -> Result<CompositionContext, String> {
    module_engine_player::composition_with(root, |_, systems| {
        systems.enable_system_access_checks();
        counter::install(systems)
    })
}

fn identity(root: &Path) -> Result<(), String> {
    let expected: Value = serde_json::from_str(SDK_PIN).map_err(|e| e.to_string())?;
    let actual: Value = serde_json::from_slice(
        &fs::read(root.join("application.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if actual != expected {
        return Err("Application project/SDK pin differs from this executable".into());
    }
    Ok(())
}

fn seal(root: &Path, red: u8) -> Result<(), String> {
    if root.exists() {
        return Err("Seal destination must not already exist".into());
    }
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let installed = composition(root)?;
    let mut doc = demo_document(WorldKind::Ecs);
    doc.name = "ModuleEngine / External Counter".into();
    doc.root
        .nodes
        .retain(|n| matches!(n.id.as_str(), "world" | "extract" | "renderer" | "viewport"));
    doc.root
        .edges
        .retain(|e| matches!(e.from_node.as_str(), "world" | "extract" | "renderer"));
    doc.custom_sources.clear();
    doc.engine.enabled_modules.insert("world.ecs".into());
    let mut game = GameProject::empty();
    game.scenes
        .get_mut("empty")
        .ok_or("No empty scene")?
        .objects
        .push(AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [red, 90, 40, 255],
        }));
    game.execution = ExecutionGraph {
        resources: vec![SystemResource {
            name: "world".into(),
            data_type: "GameWorld".into(),
            external: true,
            initial: Value::Null,
        }],
        stages: vec![SystemStage {
            name: "game".into(),
            nodes: vec![SystemNode {
                id: "counter".into(),
                module: counter::MODULE.into(),
                params: Value::Null,
                bindings: BTreeMap::from([("world".into(), "world".into())]),
                after: vec![],
            }],
        }],
    };
    doc.game = Some(game);
    let profile = EngineProfile::new(
        "sample.counter.profile",
        "1",
        EngineBlueprint {
            root: doc.root.clone(),
            engine: doc.engine.clone(),
            custom_sources: doc.custom_sources.clone(),
            shader_sources: doc.shader_sources.clone(),
            default_execution: doc.game.as_ref().ok_or("Missing game")?.execution.clone(),
            available_modules: installed
                .required_contracts(&doc)?
                .module_versions
                .into_keys()
                .collect(),
        },
    )?;
    doc.engine_profile = Some(profile.document_value()?);
    installed
        .capture_lock(&doc, profile.identity, Some(SdkIdentity::current()))?
        .apply_to(&mut doc);
    fs::write(
        root.join("project.json"),
        serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(root.join("application.json"), SDK_PIN).map_err(|e| e.to_string())?;
    let files = ["project.json", "application.json"]
        .into_iter()
        .map(|name| Ok((name.into(), hash_file(&root.join(name))?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let manifest = PlayerManifest {
        schema_version: 2,
        engine_version: SdkIdentity::current().version,
        project: "project.json".into(),
        files,
        native_features: module_engine_player::compiled_features()
            .into_iter()
            .collect(),
        sdk_data_api_fingerprint: SDK_DATA_API_FINGERPRINT.into(),
        native_platform: Some(package::native_platform()),
    };
    fs::write(
        root.join("player.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    package::validate_package_with_composition(root, &installed)?;
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = exe
        .parent()
        .ok_or("No executable directory")?
        .join("content");
    if args.len() == 2 && args[0] == "--seal" {
        return seal(Path::new(&args[1]), 220);
    }
    if args.len() == 4 && args[0] == "--seal" && args[2] == "--red" {
        let red = args[3]
            .parse::<u8>()
            .map_err(|_| "--red must be an integer from 0 to 255")?;
        return seal(Path::new(&args[1]), red);
    }
    let window = args.as_slice() == ["--window"];
    if !args.is_empty() && !window {
        return Err(
            "Usage: sample-counter-game [--window] | --seal <new content directory> [--red <0..255>]".into(),
        );
    }
    identity(&root)?;
    let host = || {
        package::build_package_host_with_composition(
            &root,
            !window,
            false,
            None,
            composition(&root)?,
            |_| Ok(()),
        )
    };
    if window {
        return module_engine_player::run_host(module_engine_player::ui::prepare_host(host)?);
    }
    let before = hash_file(&root.join("project.json"))?;
    let mut host = host()?;
    for _ in 0..120 {
        host.step(1. / 60., &GameInput::default())?;
    }
    let states = host.session.system_states();
    if states.get("counter") != Some(&json!({"ticks":120 * counter::STEP})) {
        return Err(format!("External rules did not execute: {states:?}"));
    }
    if hash_file(&root.join("project.json"))? != before {
        return Err("Runtime changed authored project".into());
    }
    println!(
        "{}",
        json!({"sdk":serde_json::from_str::<Value>(SDK_PIN).map_err(|e|e.to_string())?,"states":states,"ticks":host.session.state().tick,"world":host.session.state().world.objects_snapshot(),"module_version":counter::VERSION,"host_started":true})
    );
    Ok(())
}

fn main() {
    let result = run();
    let workers = module_engine_host::game_worker::finish_after_ui();
    let gpu = module_engine_player::gpu_presentation::finish_gpu_retirements()
        .map(|_| ())
        .map_err(|error| error.to_string());
    if let Err(error) = result.and(workers).and(gpu) {
        let identity = serde_json::from_str::<Value>(SDK_PIN).ok();
        let project = identity
            .as_ref()
            .and_then(|pin| pin["project_id"].as_str())
            .unwrap_or("sample-counter-game");
        eprintln!("{project}: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("external-counter-{}-{id}", std::process::id()));
            seal(&root, 220).unwrap();
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn catalog(
        root: &Path,
        version: &str,
        schema: &str,
        access: ResourceAccess,
    ) -> CompositionContext {
        module_engine_player::composition_with(root, |_, systems| {
            systems.enable_system_access_checks();
            counter::install_contract(systems, version, schema, access)
        })
        .unwrap()
    }
    #[test]
    fn missing_module_version_and_state_schema_reject_before_host_start() {
        let fixture = Fixture::new();
        let stock = module_engine_player::composition_at(&fixture.0).unwrap();
        assert!(stock.systems.descriptor(counter::MODULE).is_none());
        assert!(stock.module_version(counter::MODULE).is_none());
        assert!(package::validate_package(&fixture.0).is_err());
        for (version, schema, diagnostic) in [
            ("2.0.0", counter::SCHEMA, "sample.counter"),
            (counter::VERSION, "sample.counter/state/2", "state schema"),
        ] {
            let installed = catalog(&fixture.0, version, schema, ResourceAccess::ReadWrite);
            let error =
                package::validate_package_with_composition(&fixture.0, &installed).unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
        }
    }
    #[test]
    fn access_violation_rejects_tick_and_preserves_world_and_portable_state() {
        let fixture = Fixture::new();
        let installed = catalog(
            &fixture.0,
            counter::VERSION,
            counter::SCHEMA,
            ResourceAccess::Read,
        );
        let mut host = package::build_package_host_with_composition(
            &fixture.0,
            true,
            false,
            None,
            installed,
            |_| Ok(()),
        )
        .unwrap();
        let before = serde_json::to_value(host.session.state()).unwrap();
        let states = host.session.system_states();
        assert!(host.step(1. / 60., &GameInput::default()).is_err());
        assert_eq!(serde_json::to_value(host.session.state()).unwrap(), before);
        assert_eq!(host.session.system_states(), states);
    }
    #[test]
    fn sessions_are_independent_and_replay_is_exact() {
        let fixture = Fixture::new();
        let build = || {
            package::build_package_host_with_composition(
                &fixture.0,
                true,
                false,
                None,
                composition(&fixture.0).unwrap(),
                |_| Ok(()),
            )
            .unwrap()
        };
        let mut a = build();
        let mut b = build();
        for _ in 0..120 {
            a.step(1. / 60., &GameInput::default()).unwrap();
        }
        assert_ne!(a.session.system_states(), b.session.system_states());
        for _ in 0..120 {
            b.step(1. / 60., &GameInput::default()).unwrap();
        }
        assert_eq!(a.session.system_states(), b.session.system_states());
        assert_eq!(
            serde_json::to_value(a.session.state()).unwrap(),
            serde_json::to_value(b.session.state()).unwrap()
        );
    }
}
