//! Headless, functional controls for the native game contract checks. No benchmark
//! and no use of an installed player's user profile.
#![cfg(all(
    windows,
    feature = "g1",
    feature = "arpg",
    feature = "persistence",
    feature = "rapier-physics"
))]
use module_engine_core::{
    GameInput, GameSession, ProfileIdentity, SdkIdentity, WorldKind, demo_document,
};
use module_engine_g1 as g1;
use module_engine_host::{GameHost, HostOptions, RenderMode};
use module_engine_host_services::{
    HostServiceContext, HostServiceRegistry, HostServices, install_persistence_at,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const DT: f64 = 1. / 60.;
const SERVICE: &str = "persistence.json";

fn open_garden(dir: &Path) -> (GameSession, HostServices) {
    let game = g1::project();
    let registry = g1::registry();
    let contribution = registry
        .game_contributions()
        .find(|c| c.id == g1::MANIFEST.contribution)
        .unwrap();
    let requests = (contribution.service_requests)(&game).unwrap();
    let save = requests.into_iter().find(|r| r.id == SERVICE).unwrap();
    let mut providers = HostServiceRegistry::new();
    install_persistence_at(&mut providers, dir.into()).unwrap();
    let services = providers
        .build(
            &[save],
            &HostServiceContext {
                asset_root: dir,
                asset_paths: &Default::default(),
                resolve_relative: |_, _| Err("No asset access in persistence probe".into()),
                retired: Default::default(),
            },
            true,
        )
        .unwrap();
    let mut session = GameSession::new_with_registry(
        game.prepare_runtime(&registry).unwrap(),
        WorldKind::Ecs,
        registry,
    )
    .unwrap();
    session
        .seed_module_data(services.initial_module_data().unwrap())
        .unwrap();
    (session, services)
}

fn slot_file(dir: &Path) -> PathBuf {
    let ns = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    let slots: Vec<_> = fs::read_dir(ns)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    assert_eq!(slots.len(), 1);
    slots[0].clone()
}

fn before_step(session: &GameSession) -> Value {
    json!({"world":session.state(),"state":session.system_states()})
}

fn frame(session: &GameSession, input: &GameInput) -> Value {
    json!({"input":input, "world":session.state(), "state":session.system_states(),
           "events":session.events()})
}

fn garden_step(
    game: &mut (GameSession, HostServices),
    input: GameInput,
    expected_error: Option<&str>,
    dir: &Path,
) -> Value {
    let (session, services) = game;
    let before = before_step(session);
    assert_eq!(session.step(DT, &input).unwrap(), 1);
    let result = services.consume(session.events());
    if let Some(code) = expected_error {
        assert!(session.events().iter().any(|event| event.name == "g1.save"));
        let message = result.unwrap_err();
        assert_eq!(
            services.diagnostics()[SERVICE]["error_kind"],
            code,
            "{message}"
        );
        println!("Expected storage error {code}: {message}");
    } else {
        result.unwrap();
    }
    let mut row = frame(session, &input);
    row["before"] = before;
    row["storage"] =
        json!({"error_kind":expected_error, "writes":services.diagnostics()[SERVICE]["writes"]});
    if services.diagnostics()[SERVICE]["loaded"] == true
        || services.diagnostics()[SERVICE]["write_blocked"] == true
        || expected_error.is_some()
    {
        // Keep the exact published bytes, including on a failed write.
        row["files"] = json!({"slot":fs::read_to_string(slot_file(dir)).unwrap()});
    }
    row
}

fn garden(dir: &Path) -> Vec<Value> {
    fs::create_dir(dir).unwrap();
    let mut game = open_garden(dir);
    let north = || g1::direction_input(g1::Direction::North);
    let mut rows = vec![];
    for input in [GameInput::default(), g1::action_input("g1.play"), north()] {
        rows.push(garden_step(&mut game, input, None, dir));
    }
    assert_eq!(g1::view(game.0.state()).unwrap().phase, g1::Phase::Victory);
    assert!(game.0.events().iter().any(|e| e.name == "g1.audio"));
    rows.push(garden_step(
        &mut game,
        g1::action_input("g1.undo"),
        None,
        dir,
    ));
    let profile = g1::profile(game.0.state()).unwrap();
    assert_eq!(g1::view(game.0.state()).unwrap().moves, 0);
    let path = slot_file(dir);
    let good = fs::read(&path).unwrap();
    drop(game);

    let mut resumed = open_garden(dir);
    rows.push(garden_step(&mut resumed, GameInput::default(), None, dir));
    assert!(g1::view(resumed.0.state()).unwrap().can_continue);
    assert_eq!(g1::profile(resumed.0.state()).unwrap(), profile);
    rows.push(garden_step(
        &mut resumed,
        g1::action_input("g1.continue"),
        None,
        dir,
    ));
    assert_eq!(
        g1::view(resumed.0.state()).unwrap().phase,
        g1::Phase::Playing
    );
    // Keep reads available. Deny replacement only on this private profile.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)
        .unwrap();
    rows.push(garden_step(&mut resumed, north(), Some("write"), dir));
    assert_eq!(
        g1::view(resumed.0.state()).unwrap().phase,
        g1::Phase::Victory
    );
    assert_eq!(fs::read(&path).unwrap(), good);
    drop(held);
    drop(resumed);
    let mut reopened = open_garden(dir);
    rows.push(garden_step(&mut reopened, GameInput::default(), None, dir));
    assert_eq!(g1::profile(reopened.0.state()).unwrap(), profile);
    drop(reopened);

    let bad = dir.join("corrupt");
    let copy = bad.join(path.strip_prefix(dir).unwrap());
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::write(&copy, b"{bad").unwrap();
    let mut blocked = open_garden(&bad);
    assert_eq!(blocked.1.diagnostics()[SERVICE]["write_blocked"], true);
    rows.push(garden_step(&mut blocked, GameInput::default(), None, &bad));
    rows.push(garden_step(
        &mut blocked,
        g1::action_input("g1.play"),
        Some("invalid_save"),
        &bad,
    ));
    assert_eq!(fs::read(copy).unwrap(), b"{bad");
    rows
}

const CONTROLLER: &str = "game-controller";

struct RayProbe;
impl module_engine_core::ExecutableSystem for RayProbe {
    fn step(
        &mut self,
        ctx: &mut module_engine_core::SystemContext<'_>,
        _: &mut Value,
    ) -> Result<(), String> {
        use module_engine_core::{PhysicsQuery, PhysicsQueryFilter, PhysicsQueryResult};
        let query = PhysicsQuery::Ray {
            origin: [0., 0.75, 0.],
            direction: [1., 0., 0.],
            max_distance: 10.,
            filter: PhysicsQueryFilter::default(),
        };
        let PhysicsQueryResult::Hit(Some(hit)) = ctx
            .query_physics(&query)
            .map_err(|error| error.to_string())?
        else {
            return Err("Expected a live Rapier hit".into());
        };
        ctx.events.push(module_engine_core::GameEvent::new(
            "native.ray",
            json!({"object":hit.object}),
        ));
        Ok(())
    }
}

fn arena(root: &Path, package: &Path, reopened: bool) -> GameHost {
    let mut document = if reopened {
        let bytes = fs::read(package.join("native-project.json")).unwrap();
        let document: module_engine_core::GraphDocument = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            serde_json::to_vec(&document).unwrap(),
            bytes,
            "Typed native project and exact pins must round-trip"
        );
        document
    } else {
        let mut document =
            module_engine_two_arenas::document_with_rapier(demo_document(WorldKind::Ecs));
        document.root.nodes.retain(|node| node.id == "world");
        document.root.edges.clear();
        document.engine.enabled_modules.insert("world.ecs".into());
        document
    };
    let composition = module_engine_player::composition_with(root, |_, systems| {
        systems.register(
            module_engine_core::SystemDescriptor {
                id: "fixture.native_ray".into(),
                state_schema: "fixture.native_ray/1".into(),
                ports: vec![],
                components: vec![],
                requires: vec![],
            },
            |_| Ok(Box::new(RayProbe)),
        )
    })
    .unwrap();
    if !reopened {
        document
            .game
            .as_mut()
            .unwrap()
            .execution
            .stages
            .push(module_engine_core::SystemStage {
                name: "Native physics query".into(),
                nodes: vec![module_engine_core::SystemNode {
                    id: "native-ray".into(),
                    module: "fixture.native_ray".into(),
                    params: json!({}),
                    bindings: Default::default(),
                    after: vec![],
                }],
            });
        composition
            .capture_lock(
                &document,
                ProfileIdentity::from_payload("prototype.arena", "1", &json!({"headless":true}))
                    .unwrap(),
                Some(SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        fs::write(
            package.join("native-project.json"),
            serde_json::to_vec(&document).unwrap(),
        )
        .unwrap();
    }
    composition
        .validate_lock(&document, Some(&SdkIdentity::current()))
        .unwrap();
    GameHost::build(
        document,
        composition,
        HostOptions {
            asset_root: package.into(),
            backend_root: None,
            render: RenderMode::Headless {
                world_node: "world".into(),
            },
            services: Default::default(),
            services_enabled: false,
        },
        None,
    )
    .unwrap()
}

fn combat(mut host: GameHost) -> Vec<Value> {
    let mut rows = vec![];
    let mut hits = 0;
    let mut struck = false;
    let origin = host
        .session
        .state()
        .world
        .object(1)
        .unwrap()
        .transform
        .translation;
    for tick in 0..60 {
        let interact = tick == 0;
        let input = module_engine_arpg::ArpgInput {
            movement: if tick < 33 { [0., -1.] } else { [0., 0.] },
            attack: matches!(tick, 33 | 56),
            aim_world: [-0.2, 0., -0.2],
            interact,
            ..Default::default()
        }
        .into_input();
        let before = before_step(&host.session);
        assert_eq!(host.step(DT, &input).unwrap(), 1);
        assert_eq!(host.session.state().tick, tick + 1);
        let events = host.session.events();
        for event in events.iter().filter(|e| e.name == "Hit") {
            hits += 1;
            struck |= event.payload["attacker"] == 1;
        }
        let controller = host.session.system_states()[CONTROLLER].clone();
        assert_eq!(controller, json!({"ticks":tick+1,"hits":hits}));
        assert_eq!(
            events
                .iter()
                .filter(|e| e.name == "native.ray" && e.payload["object"] == 1002)
                .count(),
            1
        );
        let actor = host.session.state().world.object(1).unwrap();
        let mut row = frame(&host.session, &input);
        row["before"] = before;
        row["controller"] = controller;
        row["player"] = json!(actor);
        if interact {
            assert!(
                events
                    .iter()
                    .any(|e| e.name == "Sound" && e.payload == json!({"object":1,"cue":"hit"}))
            );
            assert_eq!(actor.color, [250, 180, 75, 255]);
        }
        rows.push(row);
    }
    assert!(struck, "no real player Hit");
    assert_ne!(
        origin,
        host.session
            .state()
            .world
            .object(1)
            .unwrap()
            .transform
            .translation
    );
    rows
}

fn save_rows(out: &Path, name: &str, rows: &[Value]) {
    fs::write(out.join(name), serde_json::to_vec(rows).unwrap()).unwrap();
    println!("{name}: {} committed steps", rows.len());
}

#[test]
#[ignore = "Queue only: isolated profiles and native game/physics execution"]
fn native_game_routes() {
    assert!(env::var_os("MODULE_ENGINE_QUEUE_SOURCE").is_some());
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let parent = root.join("outputs");
    fs::create_dir_all(&parent).unwrap();
    assert_eq!(parent.canonicalize().unwrap(), parent);
    let output = parent.join("rust-routes");
    let package = output.join("package");
    // Separate test processes retain the actual entity-lifetime tokens rather
    // than normalizing them away for a replay comparison.
    const REPLAY: &str = "MODULE_ENGINE_NATIVE_ROUTES_REPLAY";
    if let Some(value) = env::var_os(REPLAY) {
        assert_eq!(value, env::var_os("MODULE_ENGINE_QUEUE_SOURCE").unwrap());
        assert_eq!(package.canonicalize().unwrap(), package);
        assert!(!output.join("arena-reopened.json").exists());
        save_rows(
            &output,
            "arena-reopened.json",
            &combat(arena(&root, &package, true)),
        );
        return;
    }
    fs::create_dir(&output).unwrap();
    fs::create_dir(&package).unwrap();
    save_rows(
        &output,
        "arena-native.json",
        &combat(arena(&root, &package, false)),
    );
    let result = std::process::Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "native_game_routes",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(REPLAY, env::var_os("MODULE_ENGINE_QUEUE_SOURCE").unwrap())
        .status()
        .unwrap();
    assert!(result.success() && output.join("arena-reopened.json").is_file());
    assert_eq!(
        fs::read(output.join("arena-native.json")).unwrap(),
        fs::read(output.join("arena-reopened.json")).unwrap()
    );
    save_rows(&output, "garden-a.json", &garden(&output.join("g1-a")));
    save_rows(&output, "garden-b.json", &garden(&output.join("g1-b")));
}
