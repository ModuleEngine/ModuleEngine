# Native game checks and Rust experiments

[English](rust-prototypes.md) | [Русский](ru/rust-prototypes.md) | [Documentation](README.md)

Use [native projects](native-game.md) for gameplay checks. Their [P0 journals](rust-prototype-p0.md) compare two executions. The P0 startup and P1 preparation experiments for the earlier runtime are [archived](rust-prototype-p1.md). [P2](rust-prototype-p2.md) compares synthetic execution models in its own Cargo workspace. The shipped applications do not include it.

## Gameplay controls

On Windows, submit `native-game-routes` through the [local queue](local-queue.md). The [registry](../scripts/queue/checks.json) selects a Release Player integration test with ARPG, G1, persistence and Rapier. It runs without a window or audio device. The [test](../crates/player/tests/native_game_routes.rs) requires a fresh queue snapshot. Its [comparison](../scripts/rust_prototypes/routes.py) checks actual tick numbers, ordered events, state transitions and route-specific outputs in P0 journals.

* **Crate Garden** uses its native rules and the actual persistence request. Two private slots on separate roots exercise a move, victory, Undo, reopening and continuing. A handle allows reading while denying replacement on the next move. A committed move can coexist with a failed save. The last published bytes must survive, and reopening must restore the saved profile. A separate damaged copy must remain protected. Compare the two executions at each session boundary, including failed storage operations.
* **Two Arenas** uses a headless GameHost and the native interaction system with one additional read-only Rapier ray query. Run the authored configuration for 60 ticks and repeat after serializing and reopening it. Each host starts in a fresh process of the same executable, since entity lifetime IDs come from a process-wide counter. Compare all fields, including those IDs. Require movement, a real player Hit, controller counters, a changed player color, the hit cue and a ray hit on the expected wall. The controls record game events and the resulting world. They do not intercept the engine's private command stream.

Look under `artifacts/rust-routes` for the raw JSON, private slot copies, journals and `summary.json`. An injected event in memory must fail each comparison. A successful Rust test alone cannot establish replay equality. The queue report and complete log bind the controls to a snapshot. These short runs check actual game semantics. Only P2 times the synthetic execution models. A simulated frame boundary does not measure display latency, and a sound event does not verify audible output.

## Reading results

Before comparing time, check the expected workload and a deliberately wrong result. Keep the source, toolchain, optimization, workload, cache state and process definitions with each run. Compare like-for-like pairs under the [Bench rule](bench.md#not-worse-than-the-baseline). Keep cold starts, warm starts, edits, instrumentation and failures separate. Record gaps explicitly. Do not add nested intervals, count requested bytes as physical disk traffic or interpret noisy data as a confirmed improvement.

Reject a variant that accepts stale input, confuses instances, publishes partial state or silently loses work. A recommendation also needs the cost of migration, the extent of a crash, author workflow and evidence on the intended game. No production topology is selected by these checks.
