use crate::*;
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

thread_local! {
    static CODECS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static WORLD_ONLY_STEPS: Cell<usize> = const { Cell::new(0) };
}

struct Counter(Vec<u64>);
fn read(game: &GameState) -> Result<Counter, String> {
    CODECS.update(|(reads, writes)| (reads + 1, writes));
    serde_json::from_value(
        game.module_data
            .get("counter")
            .cloned()
            .unwrap_or(json!([])),
    )
    .map(Counter)
    .map_err(|error| error.to_string())
}
fn validate(counter: &Counter) -> Result<(), String> {
    if counter.0.contains(&u64::MAX) {
        return Err("fixture invalid native counter".into());
    }
    Ok(())
}

fn write(counter: Counter, game: &mut GameState) -> Result<(), String> {
    validate(&counter)?;
    CODECS.update(|(reads, writes)| (reads, writes + 1));
    game.module_data.insert("counter".into(), json!(counter.0));
    Ok(())
}

struct NativeCounter(bool);
impl ExecutableSystem for NativeCounter {
    fn tick_data_contribution(&self) -> Option<&str> {
        Some("fixture.native")
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        self.0 = ctx.input.pressed("reject");
        ctx.with_tick_data::<Counter, _>(|ctx, counter| {
            let next = if ctx.input.pressed("invalid_native") {
                u64::MAX
            } else {
                counter.0.len() as u64
            };
            counter.0.push(next);
            *state = json!(counter.0.len());
            ctx.events.push(GameEvent::new("count", state.clone()));
            Ok(())
        })
        .expect("Running native data contract")
    }
    fn commit_tick(&mut self) -> Result<(), String> {
        if self.0 {
            Err("late rejection".into())
        } else {
            Ok(())
        }
    }
}

struct PortableCounter;
impl ExecutableSystem for PortableCounter {
    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        let current = ctx.game.module_data.get_mut("counter").unwrap();
        assert_eq!(current, &json!([0, 1]));
        if ctx.input.pressed("corrupt") {
            *current = json!("invalid");
        } else {
            current.as_array_mut().unwrap().push(json!(2));
        }
        Ok(())
    }
}

struct WorldOnlyCounter;
impl ExecutableSystem for WorldOnlyCounter {
    fn accesses_module_data(&self) -> bool {
        false
    }

    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        assert!(ctx.with_tick_data::<Counter, _>(|_, _| Ok(())).is_none());
        WORLD_ONLY_STEPS.update(|steps| steps + 1);
        ctx.events.push(GameEvent::new("world_only", Value::Null));
        Ok(())
    }
}

fn fixture(modules: &[&str]) -> (SystemExecutor, GameState) {
    fixture_with_validation(modules, false)
}

fn fixture_with_validation(modules: &[&str], validators: bool) -> (SystemExecutor, GameState) {
    let mut registry = SystemRegistry::default();
    for module in ["native", "portable", "world_only"] {
        registry
            .register(
                SystemDescriptor {
                    id: module.into(),
                    state_schema: "1".into(),
                    components: vec![],
                    ports: vec![],
                    requires: vec![],
                },
                move |_| {
                    Ok(match module {
                        "native" => Box::new(NativeCounter(false)) as Box<dyn ExecutableSystem>,
                        "portable" => Box::new(PortableCounter),
                        _ => Box::new(WorldOnlyCounter),
                    })
                },
            )
            .unwrap();
    }
    registry
        .register_game_contribution(GameContribution {
            id: "fixture.native".into(),
            activation_modules: BTreeSet::from(["native".into()]),
            begin_tick: |_| Err("portable begin must be replaced".into()),
            initial_camera: |_| Camera::default(),
            follow_target: |_| None,
            decorate_snapshot: |_, _| {},
            script_input: |_| Value::Null,
            validate_event: |_| Ok(()),
            validate_state: |game| {
                serde_json::from_value::<Vec<u64>>(
                    game.module_data
                        .get("counter")
                        .cloned()
                        .unwrap_or(json!([])),
                )
                .map(|_| ())
                .map_err(|error| error.to_string())
            },
            service_requests: |_| Ok(vec![]),
            diagnostics: |_| Value::Null,
        })
        .unwrap();
    if validators {
        registry
            .register_tick_data_with_validation("fixture.native", read, write, validate)
            .unwrap();
    } else {
        registry
            .register_tick_data("fixture.native", read, write)
            .unwrap();
    }
    assert!(
        registry
            .register_tick_data("fixture.native", read, write)
            .is_err()
    );
    let graph = ExecutionGraph {
        resources: vec![],
        stages: vec![SystemStage {
            name: "Test".into(),
            nodes: modules
                .iter()
                .enumerate()
                .map(|(index, module)| SystemNode {
                    id: index.to_string(),
                    module: (*module).into(),
                    params: Value::Null,
                    bindings: BTreeMap::new(),
                    after: vec![],
                })
                .collect(),
        }],
    };
    let game = GameState {
        scene: "empty".into(),
        tick: 0,
        time: 0.,
        world: EcsWorld::from_entities(vec![]).unwrap(),
        module_data: Default::default(),
        control: SessionControl::default(),
    };
    (SystemExecutor::new(&graph, &registry).unwrap(), game)
}

#[test]
fn contiguous_native_nodes_decode_and_encode_once_per_tick_with_session_isolation() {
    CODECS.set((0, 0));
    let (mut first, mut game) = fixture(&["native", "native", "native"]);
    let (mut second, mut other) = fixture(&["native"]);
    first
        .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    assert_eq!(CODECS.get(), (1, 1));
    second
        .step(&mut other, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    assert_eq!(other.module_data["counter"], json!([0]));
    first
        .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    assert_eq!(game.module_data["counter"], json!([0, 1, 2, 3, 4, 5]));
    assert_eq!(CODECS.get(), (3, 3));
}

#[test]
fn portable_interleaving_sees_native_edits_and_native_reload_sees_portable_edits() {
    CODECS.set((0, 0));
    let (mut executor, mut game) = fixture(&["native", "native", "portable", "native"]);
    executor
        .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    assert_eq!(game.module_data["counter"], json!([0, 1, 2, 3]));
    assert_eq!(CODECS.get(), (2, 2));
}

#[test]
fn world_only_interleaves_keep_validated_native_values_private_until_publication() {
    let modules = ["native", "world_only", "native", "world_only"];
    for (validators, expected) in [(true, (1, 1)), (false, (2, 2))] {
        CODECS.set((0, 0));
        WORLD_ONLY_STEPS.set(0);
        let (mut executor, mut game) = fixture_with_validation(&modules, validators);
        let mut events = vec![];
        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
            .unwrap();
        assert_eq!(game.module_data["counter"], json!([0, 1]));
        assert_eq!(CODECS.get(), expected);
        assert_eq!(WORLD_ONLY_STEPS.get(), 2);
        assert!(events.iter().map(|event| event.name.as_str()).eq([
            "count",
            "world_only",
            "count",
            "world_only"
        ]));
    }
}

#[test]
fn invalid_native_value_rejects_before_a_world_only_system_and_can_retry() {
    WORLD_ONLY_STEPS.set(0);
    let (mut executor, mut game) = fixture_with_validation(&["native", "world_only"], true);
    let before = game.clone();
    let mut events = vec![];
    let invalid = GameInput {
        actions: BTreeSet::from(["invalid_native".into()]),
        ..Default::default()
    };
    let error = executor
        .step(&mut game, &invalid, 1. / 60., &mut events)
        .unwrap_err();
    assert!(error.contains("fixture invalid native counter"));
    assert_eq!(WORLD_ONLY_STEPS.get(), 0);
    assert_eq!(game, before);
    assert!(events.is_empty());
    executor
        .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
        .unwrap();
    assert_eq!(game.module_data["counter"], json!([0]));
    assert_eq!(WORLD_ONLY_STEPS.get(), 1);
}

#[test]
fn corrupt_portable_edits_reject_at_reentry_and_at_final_validation() {
    for modules in [
        vec!["native", "native", "portable", "native"],
        vec!["native", "native", "portable"],
    ] {
        let (mut executor, mut game) = fixture(&modules);
        let before = game.clone();
        let mut events = vec![];
        let input = GameInput {
            actions: BTreeSet::from(["corrupt".into()]),
            ..Default::default()
        };
        assert!(
            executor
                .step(&mut game, &input, 1. / 60., &mut events)
                .is_err()
        );
        assert_eq!(game, before);
        assert!(events.is_empty());
        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
            .unwrap();
    }
}

#[test]
fn native_late_rejection_discards_typed_data_and_retry_matches_fresh_replay() {
    let (mut executor, mut game) = fixture(&["native", "native"]);
    let before = game.clone();
    let states = executor.states();
    let mut events = vec![];
    let input = GameInput {
        actions: BTreeSet::from(["reject".into()]),
        ..Default::default()
    };
    assert!(
        executor
            .step(&mut game, &input, 1. / 60., &mut events)
            .unwrap_err()
            .contains("late rejection")
    );
    assert_eq!(game, before);
    assert_eq!(executor.states(), states);
    assert!(events.is_empty());
    executor
        .step(&mut game, &GameInput::default(), 1. / 60., &mut events)
        .unwrap();
    let (mut oracle, mut expected) = fixture(&["native", "native"]);
    let mut expected_events = vec![];
    oracle
        .step(
            &mut expected,
            &GameInput::default(),
            1. / 60.,
            &mut expected_events,
        )
        .unwrap();
    assert_eq!(game, expected);
    assert_eq!(events, expected_events);
    assert_eq!(executor.states(), oracle.states());
}

struct PortableReplacement;
impl ExecutableSystem for PortableReplacement {
    fn initialize(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        assert_eq!(ctx.game.module_data["counter"], json!([0, 1, 2, 3]));
        assert!(ctx.with_tick_data::<Counter, _>(|_, _| Ok(())).is_none());
        ctx.game
            .module_data
            .get_mut("counter")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(json!(4));
        Ok(())
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        assert_eq!(ctx.game.module_data["counter"], json!([0, 1, 2, 3, 4]));
        Ok(())
    }
}

#[test]
fn replacement_initialization_sees_prior_native_flush_and_following_native_sees_its_edits() {
    let (mut executor, mut game) = fixture(&["native", "native", "native"]);
    executor
        .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    let mut replacement = SystemRegistry::default();
    replacement
        .register(
            SystemDescriptor {
                id: "native".into(),
                state_schema: "1".into(),
                components: vec![],
                ports: vec![],
                requires: vec![],
            },
            |_| Ok(Box::new(PortableReplacement)),
        )
        .unwrap();
    executor.replace("1", &replacement, None, false).unwrap();
    executor
        .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
        .unwrap();
    assert_eq!(game.module_data["counter"], json!([0, 1, 2, 3, 4, 5]));
}

#[cfg(not(debug_assertions))]
mod module_boundary_bench {
    //! Paired executor measurements of portable and typed module data.

    use crate::{
        Camera, EcsWorld, ExecutableSystem, ExecutionGraph, GameContribution, GameEvent, GameInput,
        GameState, SessionControl, SystemContext, SystemDescriptor, SystemExecutor, SystemNode,
        SystemRegistry, SystemStage,
    };
    use serde::{Deserialize, Serialize};
    use serde_json::Value;
    use std::{collections::BTreeMap, time::Instant};

    const MODULE: &str = "benchmark.counter";
    const DATA: &str = "counters";
    const LANES: usize = 8;
    const WARMUP_TICKS: usize = 64;
    const TICKS_PER_SAMPLE: usize = 128;
    const SAMPLES: usize = 10;
    const DT: f32 = 1. / 60.;

    #[derive(Serialize, Deserialize)]
    struct Counters([u64; LANES]);

    impl Counters {
        fn advance(&mut self) {
            for value in &mut self.0 {
                *value += 1;
            }
        }
    }

    fn read_counters(game: &GameState) -> Result<Counters, String> {
        serde_json::from_value(game.module_data[DATA].clone()).map_err(|error| error.to_string())
    }

    fn write_counters(counters: Counters, game: &mut GameState) -> Result<(), String> {
        let envelope = serde_json::to_value(counters).map_err(|error| error.to_string())?;
        game.module_data.insert(DATA.into(), envelope);
        Ok(())
    }

    struct JsonCounter;

    impl ExecutableSystem for JsonCounter {
        fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
            let mut counters = read_counters(ctx.game_state())?;
            counters.advance();
            write_counters(counters, std::ops::DerefMut::deref_mut(&mut ctx.game))
        }
    }

    struct TypedCounter;

    impl ExecutableSystem for TypedCounter {
        fn tick_data_contribution(&self) -> Option<&str> {
            Some(MODULE)
        }

        fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
            ctx.with_tick_data::<Counters, _>(|_, counters| {
                counters.advance();
                Ok(())
            })
            .expect("registered counter tick data")
        }
    }

    struct Probe {
        executor: SystemExecutor,
        game: GameState,
        events: Vec<GameEvent>,
    }

    impl Probe {
        fn new(graph: &ExecutionGraph, typed: bool) -> Self {
            let mut registry = SystemRegistry::default();
            registry
                .register(
                    SystemDescriptor {
                        id: MODULE.into(),
                        state_schema: "1".into(),
                        components: vec![],
                        ports: vec![],
                        requires: vec![],
                    },
                    move |_| -> Result<Box<dyn ExecutableSystem>, String> {
                        if typed {
                            Ok(Box::new(TypedCounter))
                        } else {
                            Ok(Box::new(JsonCounter))
                        }
                    },
                )
                .unwrap();
            registry
                .register_game_contribution(GameContribution {
                    id: MODULE.into(),
                    activation_modules: [MODULE.into()].into(),
                    begin_tick: |_| Ok(()),
                    initial_camera: |_| Camera::default(),
                    follow_target: |_| None,
                    decorate_snapshot: |_, _| {},
                    script_input: |_| Value::Null,
                    validate_event: |_| Ok(()),
                    validate_state: |_| Ok(()),
                    service_requests: |_| Ok(vec![]),
                    diagnostics: |_| Value::Null,
                })
                .unwrap();
            if typed {
                registry
                    .register_tick_data(MODULE, read_counters, write_counters)
                    .unwrap();
            }
            let mut game = GameState {
                scene: "counter".into(),
                tick: 0,
                time: 0.,
                world: EcsWorld::from_entities(vec![]).unwrap(),
                module_data: Default::default(),
                control: SessionControl::default(),
            };
            write_counters(Counters([0; LANES]), &mut game).unwrap();
            Self {
                executor: SystemExecutor::new(graph, &registry).unwrap(),
                game,
                events: vec![],
            }
        }

        fn run(&mut self, input: &GameInput, ticks: usize) {
            for _ in 0..ticks {
                self.executor
                    .step(&mut self.game, input, DT, &mut self.events)
                    .unwrap();
            }
        }

        fn sample(&mut self, input: &GameInput) -> f64 {
            let start = Instant::now();
            self.run(input, TICKS_PER_SAMPLE);
            start.elapsed().as_secs_f64() * 1e6 / TICKS_PER_SAMPLE as f64
        }

        fn assert_counters(&self, expected: u64) {
            assert_eq!(read_counters(&self.game).unwrap().0, [expected; LANES]);
            assert!(self.events.is_empty());
        }
    }

    fn report(nodes: usize, path: &str, mut samples: [f64; SAMPLES]) {
        samples.sort_by(f64::total_cmp);
        let middle = SAMPLES / 2;
        let median = (samples[middle - 1] + samples[middle]) * 0.5;
        let [min, max] = [samples[0], samples[SAMPLES - 1]];
        for (metric, value) in [("min", min), ("median", median), ("max", max)] {
            println!(
                "MODULEENGINE_PERF\tmodule-boundary-tick-cost\t{nodes}n/{path}/{metric}_us\t{value:.6}"
            );
        }
    }

    #[test]
    #[ignore = "Release timing on an uncontended stand; use perf-cpu-module-boundary"]
    fn module_boundary_tick_cost() {
        let input = GameInput::default();
        for nodes in [8, 64, 512] {
            let graph = ExecutionGraph {
                resources: vec![],
                stages: vec![SystemStage {
                    name: "Counters".into(),
                    nodes: (0..nodes)
                        .map(|index| SystemNode {
                            id: format!("counter-{index}"),
                            module: MODULE.into(),
                            params: Value::Null,
                            bindings: BTreeMap::new(),
                            after: vec![],
                        })
                        .collect(),
                }],
            };
            let mut json = Probe::new(&graph, false);
            let mut typed = Probe::new(&graph, true);
            json.run(&input, WARMUP_TICKS);
            typed.run(&input, WARMUP_TICKS);
            json.assert_counters((nodes * WARMUP_TICKS) as u64);
            typed.assert_counters((nodes * WARMUP_TICKS) as u64);
            let mut json_samples = [0.; SAMPLES];
            let mut typed_samples = [0.; SAMPLES];
            for round in 0..SAMPLES {
                let (json_us, typed_us) = if round % 2 == 0 {
                    let json_us = json.sample(&input);
                    (json_us, typed.sample(&input))
                } else {
                    let typed_us = typed.sample(&input);
                    (json.sample(&input), typed_us)
                };
                let expected = (nodes * (WARMUP_TICKS + (round + 1) * TICKS_PER_SAMPLE)) as u64;
                json.assert_counters(expected);
                typed.assert_counters(expected);
                assert_eq!(json.game.module_data, typed.game.module_data);
                json_samples[round] = json_us;
                typed_samples[round] = typed_us;
                println!(
                    "boundary sample: nodes={nodes} round={} json_us={json_us:.6} typed_us={typed_us:.6}",
                    round + 1
                );
            }
            report(nodes, "json", json_samples);
            report(nodes, "typed", typed_samples);
        }
    }
}
