// Opt-in native P0 tests. The ordinary control and Editor path are unchanged.
fn p0_output() -> PathBuf {
    let path = PathBuf::from(
        std::env::var_os("MODULE_ENGINE_P0_OUTPUT").expect("Use the reviewed rust-p0 queue route"),
    );
    assert!(path.is_absolute());
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn p0_observed() -> bool {
    match std::env::var("MODULE_ENGINE_P0_OBSERVER").as_deref() {
        Ok("clean") => false,
        Ok("observed") => true,
        _ => panic!("Set P0 process role through the reviewed queue route"),
    }
}

#[test]
#[ignore = "P0 Release control: use rust-p0 queue, equal warmup and ABBA protocol"]
fn p0_native_control() {
    p0_measure_control(p0_observed());
}

#[test]
#[ignore = "P0 clean Core SDK compilation: use reviewed rust-p0 queue route"]
fn p0_core_sdk_preflight() {
    module_engine_script::requires_offline_sdk!();
    let fixture =
        module_engine_script::TestArtifactGuard::new(&std::env::temp_dir(), "p0sdk").unwrap();
    crate::project::create_custom_sdk(&crate::project::source_root(), fixture.path()).unwrap();
    let sdk = fixture.path().join(".sdk");
    assert!(!sdk.join("crates/runtime-script").exists());
    assert!(
        !sdk.join("crates/engine-core/src/p0_observation.rs")
            .exists()
    );
    let compiler = ScriptCompiler::new(sdk, fixture.path().join("w"));
    let script = compiler.compile("fn speed(_:f64,_:f64)->f64{7.0}").unwrap();
    let tick = script
        .tick(
            &ScriptContext::new(0., 1. / 60., vec![]),
            Duration::from_millis(150),
        )
        .unwrap();
    assert_eq!(tick.speed, Some(7.0));
}

fn p0_session_state(host: &GameHost) -> Value {
    let scripts = host
        .slots
        .iter()
        .map(|(id, slot)| (id.clone(), slot.lock().unwrap().state().unwrap()))
        .collect::<std::collections::BTreeMap<_, _>>();
    json!({"world":host.session.state(),"state":{"systems":host.session.system_states(),"scripts":scripts}})
}

fn p0_write_journal(name: &str, records: &[Value]) {
    use std::io::Write;
    let mut file = std::fs::File::create(p0_output().join(name)).unwrap();
    for row in records {
        serde_json::to_writer(&mut file, row).unwrap();
        file.write_all(b"\n").unwrap();
    }
}

#[test]
#[ignore = "P0 fixed-tick real worker journal gate; use reviewed rust-p0 queue route"]
fn p0_fixed_tick_journal_preflight() {
    module_engine_script::requires_offline_sdk!();
    crate::requires_editor_vulkan!();
    let root = crate::project::source_root();
    let mut document = native_test_document();
    document.game.as_mut().unwrap().audio_cues.clear();
    let game = document.game.as_ref().unwrap();
    let player = game.scenes[&game.entry_scene]
        .objects
        .iter()
        .find(|entity| entity.components.contains_key("player"))
        .unwrap()
        .object
        .id;
    let bad = u64::MAX;
    document.custom_sources.insert(
        "game-controller".into(),
        format!(
            r#"// module-engine-inputs: {{"resources":[]}}
// module-engine-state: {{"schema":"p0.fixed.v1","initial":{{"handled":false,"must_not_commit":false}}}}
fn update(ctx: &mut ScriptContext) {{
    if ctx.input["interact"].as_bool() == Some(true) {{
        ctx.state["handled"] = serde_json::json!(true);
        ctx.set_color({player}, [230, 60, 180, 255]);
    }}
    if ctx.input["aim_world"][0].as_f64() == Some(4242.0) {{
        ctx.state["must_not_commit"] = serde_json::json!(true);
        ctx.emit_event(serde_json::json!({{"p0":"must_not_commit"}}));
        ctx.set_color({bad}u64, [1, 2, 3, 255]);
    }}
}}
"#
        ),
    );
    // Reproduce the old fixture's early schema refusal with the real validator;
    // the late-command probe must instead return a valid candidate ScriptTick.
    let old = module_engine_script::StateDeclaration::from_source(
        "// module-engine-state: {\"schema\":\"p0.fixed.v1\",\"initial\":{\"handled\":false}}",
    )
    .unwrap();
    assert!(matches!(
        old.validate(&json!({"handled":true,"must_not_commit":true})),
        Err(module_engine_script::ScriptError::Packet(message))
            if message == "state does not match declared schema p0.fixed.v1"
    ));
    let declaration = module_engine_script::StateDeclaration::from_source(
        &document.custom_sources["game-controller"],
    )
    .unwrap();
    declaration.validate(&declaration.initial).unwrap();
    declaration
        .validate(&json!({"handled":true,"must_not_commit":true}))
        .unwrap();
    assert!(
        declaration
            .validate(&json!({"handled":false,"must_not_commit":false,"undeclared":true}))
            .is_err()
    );
    let authored = serde_json::to_vec(&document).unwrap();
    let observed = p0_observed();
    {
        let recorder = module_engine_script::p0_observation::Recorder::semantic(
            std::time::Instant::now(),
            observed,
        );
        let mut workbench = GameWorkbench::default();
        if observed {
            Arc::get_mut(&mut workbench.programs)
                .unwrap()
                .enable_p0_observation(recorder.clone());
        }
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        let host = workbench.host.as_mut().expect("synchronous P0 host");
        host.services.set_enabled(false);
        let initial = p0_session_state(host);
        let expected = (0..13)
            .map(|seq| {
                if seq == 12 {
                    json!({"kind":"rejected","code":"late_failure"})
                } else {
                    json!({"kind":"accepted","code":"ok"})
                }
            })
            .collect::<Vec<_>>();
        let mut records = vec![json!({"schema":"moduleengine.rust-prototype.journal.v1",
            "domain":"execution","fixture_id":"p0-interact-rollback-v1","seed":0,"fixed_dt_ns":16_666_667,
            "initial_tick":host.session.state().tick,"capabilities":["world","state","commands","events","outputs"],
            "initial":{"world":initial["world"],"state":initial["state"],"files":{}},"expected_outcomes":expected,
            "provenance":{"source_sha":std::env::var("MODULE_ENGINE_P0_SOURCE_SHA").unwrap(),
                "source_digest":std::env::var("MODULE_ENGINE_P0_SOURCE_DIGEST").unwrap(),
                "variant":if observed {"observed"} else {"clean"},"profile":"p0-preflight",
                "optimization":"release","observer_mode":if observed {"on"} else {"off"}}})];
        recorder.take();
        for seq in 0..13 {
            let before = p0_session_state(host);
            let events_before = serde_json::to_value(host.session.events()).unwrap();
            let input: GameInput = ArpgInput {
                interact: seq == 0,
                aim_world: if seq == 12 {
                    [4242., 0., 0.]
                } else {
                    [0., 0., 0.]
                },
                ..Default::default()
            }
            .into();
            let result = recorder.capture(|| host.step(1. / 60., &input));
            let capture = recorder.take();
            assert_eq!(capture.dropped, 0);
            let candidates = capture
                .values
                .iter()
                .filter(|row| row["label"] == "script_candidate")
                .map(|row| row["value"].clone())
                .collect::<Vec<_>>();
            assert!(
                !candidates.is_empty(),
                "real script response was not observed at seq={seq}, result={result:?}"
            );
            let after = p0_session_state(host);
            let (outcome, commands, events, outputs) = if seq == 12 {
                let error = result.unwrap_err();
                assert!(
                    error.contains(&format!("Object {bad} does not exist")),
                    "unexpected refusal: {error}"
                );
                assert!(
                    serde_json::to_string(&candidates)
                        .unwrap()
                        .contains(&bad.to_string()),
                    "missing late-failure stimulus"
                );
                assert_eq!(before, after);
                // This API clears its per-call event window before attempting a
                // tick; refusal must publish none of the speculative events.
                assert!(host.session.events().is_empty());
                (
                    json!({"kind":"rejected","code":"late_failure"}),
                    json!([]),
                    json!([]),
                    json!({}),
                )
            } else {
                assert_eq!(result.unwrap(), 1);
                let commands = candidates
                    .iter()
                    .flat_map(|v| v["commands"].as_array().unwrap().clone())
                    .collect::<Vec<_>>();
                (
                    json!({"kind":"accepted","code":"ok"}),
                    json!(commands),
                    json!(host.session.events()),
                    json!({"script_results":candidates}),
                )
            };
            records.push(json!({"seq":seq,"tick":host.session.state().tick,"input":input,"outcome":outcome,
                "before":before,"after":after,"commands":commands,"events":events,"outputs":outputs,"files":{},
                "observations":{"candidate_responses":capture.values,"previous_call_event_window":events_before}}));
        }
        assert_eq!(serde_json::to_vec(&document).unwrap(), authored);
        p0_write_journal(
            if observed {
                "preflight-observed.jsonl"
            } else {
                "preflight-clean.jsonl"
            },
            &records,
        );
        workbench.stop();
    }
}

fn p0_measure_control(observed: bool) {
    module_engine_script::requires_offline_sdk!();
    crate::requires_editor_vulkan!();
    let origin = std::time::Instant::now();
    let recorder = observed.then(|| module_engine_script::p0_observation::Recorder::shared(origin));
    let root = crate::project::source_root();
    let mut document = native_test_document();
    document.game.as_mut().unwrap().audio_cues.clear();
    let game = document.game.as_ref().unwrap();
    let player = game.scenes[&game.entry_scene]
        .objects
        .iter()
        .find(|entity| entity.components.contains_key("player"))
        .unwrap()
        .object
        .id;
    document.custom_sources.insert(
        "game-controller".into(),
        format!(
            r#"// module-engine-inputs: {{"resources":[]}}
// module-engine-state: {{"schema":"control.latency.v1","initial":{{"handled":false}}}}
fn update(ctx: &mut ScriptContext) {{
    if ctx.input["interact"].as_bool() == Some(true) {{
        ctx.state["handled"] = serde_json::json!(true);
        ctx.set_color({player}, [230, 60, 180, 255]);
    }}
}}
"#
        ),
    );
    let authored = serde_json::to_vec(&document).unwrap();
    let context = egui::Context::default();
    let mut workbench = GameWorkbench::default();
    if let Some(recorder) = &recorder {
        let store = Arc::get_mut(&mut workbench.programs).unwrap();
        store.enable_reuse_diagnostics();
        store.enable_p0_observation(recorder.clone());
    }
    workbench.set_background_game(true, Some(&context));
    let mut samples = Vec::new();
    for phase in 0..2 {
        let before = workbench.program_store_stats();
        let start = std::time::Instant::now();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        let mut callback_max = Duration::ZERO;
        let mut interval_max = Duration::ZERO;
        let mut previous_callback = start;
        let mut submitted = false;
        let mut request_tick = None;
        let mut ready_ns = None;
        let mut ack_ns = None;
        let frame_tick;
        let mut controlled_tick = None;
        let mut callbacks = 0_u64;
        loop {
            let callback = std::time::Instant::now();
            interval_max = interval_max.max(callback.duration_since(previous_callback));
            previous_callback = callback;
            workbench.poll_preparation(&document).unwrap();
            if !submitted && workbench.game_snapshot().is_some() {
                request_tick = workbench
                    .game_snapshot()
                    .map(|snapshot| snapshot.state.tick);
                ready_ns = Some(origin.elapsed().as_nanos() as u64);
                workbench.input = ArpgInput {
                    interact: true,
                    ..Default::default()
                }
                .into();
                submitted = true;
            }
            workbench.tick(1. / 60., true).unwrap();
            let mut playing = true;
            workbench.begin_ui_frame();
            context
                .run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(640., 480.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        workbench.scene_ui(
                            ui,
                            &mut document,
                            &root,
                            Some(&root),
                            WorldKind::Ecs,
                            &mut playing,
                        );
                    },
                )
                .drop_without_applying_deltas();
            workbench.finish_ui_frame();
            if let Some(recorder) = &recorder {
                recorder.record_interval("editor.callback", callback, std::time::Instant::now());
            }
            callback_max = callback_max.max(callback.elapsed());
            callbacks += 1;
            if let Some(snapshot) = workbench.game_snapshot() {
                assert!(snapshot.fault.is_none(), "{:?}", snapshot.fault);
                if controlled_tick.is_none()
                    && snapshot.input_ack > 0
                    && snapshot
                        .custom
                        .iter()
                        .any(|instance| instance.state["handled"] == true)
                {
                    controlled_tick = Some(snapshot.state.tick);
                    ack_ns = Some(origin.elapsed().as_nanos() as u64);
                }
                if controlled_tick.is_some_and(|tick| {
                    snapshot
                        .frame_tick
                        .is_some_and(|frame_tick| frame_tick >= tick)
                }) && snapshot.frame.is_some()
                {
                    frame_tick = snapshot.frame_tick;
                    break;
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(180),
                "measurement watchdog: no accepted control frame"
            );
            let sleep = std::time::Instant::now();
            std::thread::sleep(Duration::from_millis(1));
            if let Some(recorder) = &recorder {
                recorder.record_interval(
                    "editor.requested_sleep",
                    sleep,
                    std::time::Instant::now(),
                );
            }
        }
        let after = workbench.program_store_stats();
        let snapshot = workbench.game_snapshot().unwrap();
        let sample = json!({"phase":phase,"observed":observed,"origin_start_ns":start.duration_since(origin).as_nanos() as u64,"origin_end_ns":origin.elapsed().as_nanos() as u64,
                "ready_ns":ready_ns,"ack_ns":ack_ns,"request_tick":request_tick,"frame_tick":frame_tick,"player":player,
                "device":snapshot.device,"frame_completed_ns":snapshot.frame_completed_at.map(|time|time.saturating_duration_since(origin).as_nanos() as u64),
                "proof_us":after.proof_micros-before.proof_micros,"cargo_us":after.build_micros-before.build_micros,"cold":phase==0,"play_to_control_frame_ms":start.elapsed().as_secs_f64()*1000.,
                "max_ui_callback_ms":callback_max.as_secs_f64()*1000.,"max_callback_interval_ms":interval_max.as_secs_f64()*1000.,"callbacks":callbacks,
                "root_built":after.root_artifacts_built-before.root_artifacts_built,"root_fresh":after.root_artifacts_fresh-before.root_artifacts_fresh,
                "hits":after.program_hits-before.program_hits,"input_acknowledged":submitted,"controlled_tick":controlled_tick});
        eprintln!("p0-control sample: {sample}");
        samples.push(sample);
        workbench.stop();
        assert_eq!(serde_json::to_vec(&document).unwrap(), authored);
    }
    let trace = recorder.as_ref().map(|r| r.snapshot());
    assert!(
        trace.as_ref().is_none_or(|trace| trace.dropped == 0),
        "P0 trace incomplete"
    );
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[1]["root_built"], 0);
    assert_eq!(samples[1]["root_fresh"], 1);
    assert_eq!(samples[1]["hits"], 1);
    let result = json!({"schema":"moduleengine.rust-prototype.p0.control.v1", "samples":samples,"trace":trace,
            "scope":"real asynchronous workbench/actor/IPC and first completed acknowledged control frame; no OS input or scanout"});
    std::fs::write(
        p0_output().join("control.json"),
        serde_json::to_vec(&result).unwrap(),
    )
    .unwrap();
    eprintln!(
        "p0-control complete: {}",
        json!({"observed":observed,"samples":2,"warm_hits":1})
    );
}
