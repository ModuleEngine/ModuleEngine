//! Offline authoring and publication. Do not ship this binary with the game.
use module_engine_core::*;
use module_engine_player::package::{self, PlayerManifest};
use module_engine_project::{ComponentSheet, EngineBlueprint, EngineProfile, hash_file};
use sample_counter_game::{SDK_PIN, composition, counter};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

// The SDK is fixed when the developer builds this tool. A later reissue must
// never change the notices copied by an existing packer.
const DOCUMENTS: &[(&str, &[u8])] = &[
    ("LICENSE-MIT", include_bytes!("../../../sdk/LICENSE-MIT")),
    ("LICENSE-APACHE", include_bytes!("../../../sdk/LICENSE-APACHE")),
    ("THIRD-PARTY-LICENSES.txt", include_bytes!("../../../sdk/THIRD-PARTY-LICENSES.txt")),
    ("README.txt", b"Run sample-counter-game --window from the delivery folder.\nSpace adds 60. R restarts.\nKeep the content directory beside the game.\nEngine licenses: LICENSE-MIT and LICENSE-APACHE.\nThird-party notices: THIRD-PARTY-LICENSES.txt.\n"),
];

fn main() {
    if let Err(error) = run() {
        eprintln!("sample-counter-pack: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.as_slice() == ["--motion-schema"] {
        let installed = composition(Path::new("."))?;
        let schema = motion_schema(&installed)?;
        println!(
            "{}",
            serde_json::json!({"schema": schema, "pin": SchemaPin::capture(schema)?})
        );
        return Ok(());
    }
    if let [mode, file] = args.as_slice()
        && mode == "--export-motion"
    {
        let installed = composition(Path::new("."))?;
        let schema = motion_schema(&installed)?;
        return ComponentSheet::capture(schema, &schema.defaults, &motion_target())?
            .write_new(Path::new(file));
    }
    if let [mode, path, option, file] = args.as_slice()
        && mode == "--seal"
        && option == "--proposal"
    {
        if path.trim().is_empty() {
            return Err("Empty content directory".into());
        }
        let proposal = ComponentSheet::open(Path::new(file))?;
        return seal_staged(Path::new(path), |stage| {
            write_with_motion(stage, 220, |schema| {
                proposal.apply_to(schema, &schema.defaults, &motion_target())
            })
        });
    }
    let (path, red, amplitude) = match args.as_slice() {
        [mode, path] if mode == "--seal" => (path, 220, None),
        [mode, path, option, value] if mode == "--seal" && option == "--red" => (
            path,
            value
                .parse::<u8>()
                .map_err(|_| "--red must be an integer from 0 to 255")?,
            None,
        ),
        [mode, path, option, value] if mode == "--seal" && option == "--amplitude" => {
            let amplitude = value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or("--amplitude must be a finite number")?;
            (path, 220, Some(amplitude))
        }
        _ => {
            return Err(
                "Usage: sample-counter-pack --motion-schema | --export-motion <new.json> | --seal <new content directory> [--red <0..255> | --amplitude <0..2> | --proposal <edit.json>]".into(),
            );
        }
    };
    if path.trim().is_empty() {
        return Err("Empty content directory".into());
    }
    seal(Path::new(path), red, amplitude)
}

// A different consumer, SDK release, game version or authoring target
// must not accept this proposal, even if the field's spelling still matches.
fn motion_target() -> (&'static str, &'static str, &'static str, u64) {
    (SDK_PIN, counter::VERSION, "empty", 1)
}

fn motion_schema(installed: &CompositionContext) -> Result<&ComponentSchema, String> {
    installed
        .systems
        .components()
        .schema(counter::MOTION)
        .ok_or_else(|| "Counter motion schema is missing".to_string())
}

fn seal(root: &Path, red: u8, amplitude: Option<f64>) -> Result<(), String> {
    seal_staged(root, |stage| write_seal(stage, red, amplitude))
}

fn seal_staged(
    root: &Path,
    prepare: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let absolute = std::path::absolute(root).map_err(|e| e.to_string())?;
    let parent = absolute.parent().ok_or("Seal destination has no parent")?;
    let name = absolute.file_name().ok_or("Seal destination has no name")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let parent = parent.canonicalize().map_err(|e| e.to_string())?;
    let destination = parent.join(name);
    match fs::symlink_metadata(&destination) {
        Ok(_) => return Err("Seal destination must not already exist".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let stage = parent.join(format!(
        ".external-counter-seal-{}-{nonce}-{serial}",
        std::process::id()
    ));
    fs::create_dir(&stage).map_err(|e| e.to_string())?;
    // Once publication succeeds the old name is no longer ours.
    let Err(failure) = prepare(&stage)
        .and_then(|_| module_engine_project::publish_new_directory(&stage, &destination))
    else {
        return Ok(());
    };
    let cleanup = fs::symlink_metadata(&stage).and_then(|metadata| {
        if metadata.file_type().is_symlink() || !metadata.is_dir() || stage.canonicalize()? != stage
        {
            return Err(std::io::Error::other("Seal stage ownership check failed"));
        }
        fs::remove_dir_all(&stage)
    });
    match cleanup {
        Ok(()) => Err(failure),
        Err(error) => Err(format!(
            "{failure}. Check temporary directory {}: {error}",
            stage.display()
        )),
    }
}

fn write_seal(root: &Path, red: u8, amplitude: Option<f64>) -> Result<(), String> {
    write_with_motion(root, red, |schema| {
        let mut motion = schema.defaults.clone();
        if let Some(value) = amplitude {
            set_component_field(&mut motion, "amplitude", Value::from(value))?;
        }
        Ok(motion)
    })
}

fn write_with_motion(
    root: &Path,
    red: u8,
    author: impl FnOnce(&ComponentSchema) -> Result<Value, String>,
) -> Result<(), String> {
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
    let mut object = AuthoredObject::new(WorldObject {
        id: 1,
        parent: None,
        transform: Transform::default(),
        color: [red, 90, 40, 255],
    });
    let schema = motion_schema(&installed)?;
    object.components.insert(schema.id.clone(), author(schema)?);
    game.scenes
        .get_mut("empty")
        .ok_or("No empty scene")?
        .objects
        .push(object);
    game.execution = ExecutionGraph {
        resources: vec![
            SystemResource {
                name: "world".into(),
                data_type: "GameWorld".into(),
                external: true,
                initial: Value::Null,
            },
            SystemResource {
                name: "input".into(),
                data_type: "GameInput".into(),
                external: true,
                initial: Value::Null,
            },
        ],
        stages: vec![SystemStage {
            name: "game".into(),
            nodes: vec![SystemNode {
                id: "counter".into(),
                module: counter::MODULE.into(),
                params: Value::Null,
                bindings: BTreeMap::from([
                    ("world".into(), "world".into()),
                    ("input".into(), "input".into()),
                ]),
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
    for &(name, bytes) in DOCUMENTS {
        if bytes.is_empty() {
            return Err(format!("Empty distribution document: {name}"));
        }
        fs::write(root.join(name), bytes).map_err(|e| e.to_string())?;
    }
    let files = ["project.json", "application.json"]
        .into_iter()
        .chain(DOCUMENTS.iter().map(|&(name, _)| name))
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
            seal(&root, 220, None).unwrap();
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
        module_engine_player::native_game_with(root, |_, systems| {
            systems.enable_system_access_checks();
            counter::install_contract(systems, version, schema, access)
        })
        .unwrap()
    }
    #[test]
    fn native_counter_excludes_stock_example_and_custom_systems() {
        let fixture = Fixture::new();
        let game = composition(&fixture.0).unwrap();
        let stock = module_engine_player::composition_at(&fixture.0).unwrap();
        assert!(game.systems.descriptor(counter::MODULE).is_some());
        assert!(game.module_version(counter::MODULE).is_some());
        for id in ["example.spin", "custom.rust.update"] {
            assert!(
                stock.systems.descriptor(id).is_some(),
                "stock catalog lost {id}"
            );
            assert!(game.systems.descriptor(id).is_none(), "unexpected {id}");
            assert!(game.module_version(id).is_none(), "unexpected pin for {id}");
        }
        assert!(stock.modules.script_mode("custom.rust").is_some());
        assert!(
            game.modules
                .descriptors()
                .iter()
                .all(|item| item.script_mode().is_none())
        );
        assert!(game.systems.components().schema("example.spin").is_none());
        let sealed = package::validate_package_with_composition(&fixture.0, &game).unwrap();
        assert!(sealed.custom_sources.is_empty());
        assert_eq!(
            module_engine_player::compiled_features(),
            std::collections::BTreeSet::from(["ui".to_owned()])
        );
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
    fn motion_uses_the_pinned_game_schema_and_rejects_invalid_edits() {
        let fixture = Fixture::new();
        let installed = composition(&fixture.0).unwrap();
        let schema = motion_schema(&installed).unwrap();
        let baseline = package::validate_package_with_composition(&fixture.0, &installed).unwrap();
        assert_eq!(
            baseline.engine_lock.unwrap().component_schemas[counter::MOTION],
            SchemaPin::capture(schema).unwrap()
        );
        assert_eq!(
            baseline.game.unwrap().scenes["empty"].objects[0].components[counter::MOTION],
            schema.defaults
        );
        let target = fixture.0.join("modified");
        for invalid in [-0.1, 2.1] {
            let error = seal(&target, 220, Some(invalid)).unwrap_err();
            assert!(error.contains("sample.counter.motion.amplitude"), "{error}");
            assert!(!target.exists());
            assert_no_seal_stage(&fixture.0);
        }
        seal(&target, 220, Some(0.5)).unwrap();
        let mut host = package::build_package_host_with_composition(
            &target,
            true,
            false,
            None,
            composition(&target).unwrap(),
            |_| Ok(()),
        )
        .unwrap();
        host.step(1. / 60., &GameInput::default()).unwrap();
        let world = &host.session.state().world;
        assert_eq!(
            world
                .typed_component::<counter::Motion>(1)
                .unwrap()
                .amplitude,
            0.5
        );
        assert_eq!(
            world.transform(1).unwrap().translation[0],
            0.5 * (counter::STEP as f32 / 60.).sin()
        );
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
    fn failed_seal_removes_only_its_partial_stage_and_allows_retry() {
        let fixture = Fixture::new();
        let destination = fixture.0.join("retry");
        let result = seal_staged(&destination, |stage| {
            // Fail the real final-manifest write after authored data was written.
            fs::create_dir(stage.join("player.json")).unwrap();
            write_seal(stage, 17, None)
        });
        assert!(result.is_err());
        assert_eq!(
            fs::symlink_metadata(&destination).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert_no_seal_stage(&fixture.0);
        seal(&destination, 17, None).unwrap();
        let document = package::validate_package_with_composition(
            &destination,
            &composition(&destination).unwrap(),
        )
        .unwrap();
        assert_eq!(
            document.game.unwrap().scenes["empty"].objects[0]
                .object
                .color,
            [17, 90, 40, 255]
        );
        assert_no_seal_stage(&fixture.0);
    }

    fn assert_no_seal_stage(parent: &Path) {
        assert!(fs::read_dir(parent).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".external-counter-seal-")
        }));
    }

    #[test]
    fn competing_seals_and_foreign_destinations_are_never_replaced() {
        let fixture = Fixture::new();
        let destination = fixture.0.join("winner");
        assert!(
            seal_staged(&destination, |stage| {
                write_seal(stage, 220, None)?;
                // Interleave a second complete seal before the first publishes.
                seal(&destination, 17, None)
            })
            .is_err()
        );
        let winner = fs::read(destination.join("project.json")).unwrap();
        assert!(seal(&destination, 220, None).is_err());
        assert_eq!(fs::read(destination.join("project.json")).unwrap(), winner);
        let document = package::validate_package_with_composition(
            &destination,
            &composition(&destination).unwrap(),
        )
        .unwrap();
        assert_eq!(
            document.game.unwrap().scenes["empty"].objects[0]
                .object
                .color,
            [17, 90, 40, 255]
        );
        for kind in ["file", "empty-directory"] {
            let destination = fixture.0.join(kind);
            assert!(
                seal_staged(&destination, |stage| {
                    write_seal(stage, 220, None)?;
                    if kind == "file" {
                        fs::write(&destination, b"foreign").unwrap();
                    } else {
                        fs::create_dir(&destination).unwrap();
                    }
                    Ok(())
                })
                .is_err()
            );
            if kind == "file" {
                assert_eq!(fs::read(&destination).unwrap(), b"foreign");
            } else {
                assert!(fs::read_dir(&destination).unwrap().next().is_none());
            }
        }
        #[cfg(unix)]
        {
            let link = fixture.0.join("dangling");
            let target = fixture.0.join("absent");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(seal(&link, 220, None).is_err());
            assert_eq!(fs::read_link(&link).unwrap(), target);
            assert!(!target.exists());
            let racing_link = fixture.0.join("racing-link");
            assert!(
                seal_staged(&racing_link, |stage| {
                    write_seal(stage, 220, None)?;
                    std::os::unix::fs::symlink(&target, &racing_link).unwrap();
                    Ok(())
                })
                .is_err()
            );
            assert_eq!(fs::read_link(&racing_link).unwrap(), target);
            assert!(!target.exists());
        }
        assert_no_seal_stage(&fixture.0);
    }

    #[test]
    fn external_controls_reject_wrong_owners_and_drive_the_counter_hud() {
        use module_engine_player::presentations::{InputCollection, WindowUi, egui};
        use sample_counter_game::presentation;

        let fixture = Fixture::new();
        let mut host = package::build_package_host_with_composition(
            &fixture.0,
            true,
            false,
            None,
            composition(&fixture.0).unwrap(),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(host.presentation_id(), Some(counter::PRESENTATION));
        let mut wrong = presentation();
        wrong.id = "other.game.ui";
        assert!(WindowUi::bind(&host, wrong).is_err());
        let callbacks = WindowUi::bind(&host, presentation()).unwrap();
        let frame = |ctx: &egui::Context,
                     controls: &WindowUi,
                     host: &module_engine_host::GameHost,
                     key,
                     focused,
                     pressed| {
            let mut input = GameInput::default();
            let output = ctx.run_ui(
                egui::RawInput {
                    focused,
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ui| {
                    let (rect, response) =
                        ui.allocate_exact_size(egui::vec2(640., 480.), egui::Sense::click());
                    input = controls
                        .collect_input_with_status(
                            ui,
                            &response,
                            InputCollection {
                                id: host.presentation_id(),
                                rect,
                                state: host.session.state(),
                                camera: host.camera,
                                aim: None,
                                respect_editor_focus: false,
                                world_enabled: true,
                            },
                            &GameUiStatus::default(),
                        )
                        .input;
                },
            );
            let labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            output.drop_without_applying_deltas();
            (input, labels)
        };
        let (anonymous, labels) = frame(
            &egui::Context::default(),
            &WindowUi::default(),
            &host,
            egui::Key::Space,
            true,
            true,
        );
        assert!(!anonymous.pressed(counter::BOOST));
        assert!(labels.is_empty());
        let (unfocused, _) = frame(
            &egui::Context::default(),
            &callbacks,
            &host,
            egui::Key::Space,
            false,
            true,
        );
        assert!(!unfocused.pressed(counter::BOOST));
        let ctx = egui::Context::default();
        let (boost, labels) = frame(&ctx, &callbacks, &host, egui::Key::Space, true, true);
        assert!(boost.pressed(counter::BOOST));
        assert!(labels.iter().any(|s| s == "Counter 0"));
        assert_eq!(host.step(1. / 60., &boost).unwrap(), 1);
        let value = 60 + counter::STEP;
        assert_eq!(host.session.system_states()["counter"]["ticks"], value);
        // The same context tracks the held key across frames. Repeated
        // key-down and key-up events must not generate a second action.
        let (held, labels) = frame(&ctx, &callbacks, &host, egui::Key::Space, true, true);
        assert!(!held.pressed(counter::BOOST));
        assert!(labels.contains(&format!("Counter {value}")));
        let (released, _) = frame(&ctx, &callbacks, &host, egui::Key::Space, true, false);
        assert!(!released.pressed(counter::BOOST));
        let (restart, labels) = frame(&ctx, &callbacks, &host, egui::Key::R, true, true);
        assert!(labels.contains(&format!("Counter {value}")));
        assert!(restart.restart);
        host.step(1. / 60., &restart).unwrap();
        assert_eq!(host.session.state().tick, 0);
        assert!(
            !host
                .session
                .state()
                .module_data
                .contains_key(counter::PRESENTATION)
        );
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
