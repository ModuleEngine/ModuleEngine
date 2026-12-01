# MF-3b.1 — JSON access in animated S2

[English](README.md) | [Русский](../../ru/evidence/mf-3b.1/README.md) | [Documentation](../../README.md)

## Workload

The idle arm uses the [MF-0.3 animated S2 generator](../../../crates/editor/src/animation_bench.rs).
The archived queue run 143 recorded 20 Fox rigs from Two Arenas, one 60 Hz tick
per offscreen 960 × 540 frame, and stock idle input. This probe uses the same
generator, including the player's 5,000 health. The combat load applies the
[RV-C replay input](../rv-c-arpg/probe.patch) and gives both sides 10,000 health
to keep all 20 enemies alive. Each mode uses the same inputs within its load.
The two loads are diagnostic workloads. The paired native S2/S3 acceptance
remains a separate check.

The authored schedule runs eight native ARPG systems, the Rapier wall step,
and the stock Custom controller. The arena has six static wall colliders
and no rigid-body or joint rows. Rapier still syncs its shape rows and
offers obstacle queries. This does not reproduce the
[R6.1 continuous CCD projectile load](../../../crates/physics-rapier/src/acceptance.rs).
The Fox meshes use the default glTF provider with no authored animation
selection or parameters. Pose tracks, the sampled transforms, and skin
vertices are already native values.

## Reproduce

Submit `mf-hot-path` on the Windows queue from a committed snapshot. The route
builds the Editor with `--offline --locked --release --features mf-hot-path-probe`
and retains that executable, its SHA-256, the generated fixtures, and every
scored `probe.json`. From the repository root, the direct reproduction uses
the same input assets and toolchain as the route:

```powershell
cargo build --locked --release -p module-engine-editor --features mf-hot-path-probe
New-Item -ItemType Directory outputs/mf-hot-path
python -B scripts/mf_hot_path.py --editor target/release/module-engine-editor.exe --output outputs/mf-hot-path
```

Each mode starts a fresh process, discards 150 warm-up frames and scores 240.
Run three rounds per load and rotate `off`, `tare`, and `timed` so each mode
runs once in each position. Audio still consumes cues with zero master gain
inside the test process. The queue reserves the heavy slot. The runner
requires equal fixture, adapter, event trace, gameplay state, and work counts
between modes.

The raw records give counts and accumulated nanoseconds per site for every
scored tick or frame. ARPG distinguishes lookup attempts from calls that
reached Serde. `tare` records the time between adjacent clock reads and
performs the same operations immediately afterward. `timed` moves the
second clock read after the operation. Per round, subtract the mean tare
from the mean timed section and divide by the matching `off` phase mean.
The fixed-tick timing comes from GameSession. Host work outside that scope
uses the whole GameHost step as its denominator. Animation reads during
presentation use the offscreen render call. The whole MF-0.3 loop includes
the step as well.

The report keeps signed differences and both raw clock measurements. A
section clears the empirical noise floor when its smallest adjusted round
exceeds the larger of the adjusted range and the tare range across rounds.
This test flags unresolved estimates and is not a confidence interval.
Whole-phase `off`/instrumented differences show the residual observer effect.
No site timing is an estimate of end-to-end savings.

## Access paths

- ARPG calls Core's borrowed JSON decoder for `actor`, `health`, `ai`,
  `melee`, `obstacle` and `portal`. The collision branch directly reads
  `physics.collider.sensor`. Combat and health check component presence,
  read the death-path `boss.victory_on_death` flag and encode changed health.
  Membership queries can use the component index without a JSON field read.
  [ARPG queries](../../../crates/gameplay-arpg/src/queries.rs) ·
  [Native systems](../../../crates/gameplay-arpg/src/systems.rs)
- Native systems reuse a typed `ArpgFrame` while they share a tick-data
  contribution. Rapier and Custom can split that run, causing portable
  encode/decode at boundaries. Final validation and presentation can read
  the portable value too. The trial reports its JSON clone, decode and encode
  separately from the ECS component measurements. Input, swing state and
  death state use their own JSON paths and are outside the component table.
  [Tick data](../../../crates/engine-core/src/tick_data.rs) ·
  [Frame](../../../crates/gameplay-arpg/src/state.rs)
- Rapier directly looks up and deserializes `physics.rigid_body`,
  `physics.collider` and `physics.joint` rows. Its query predicate only
  checks collider presence. The solver's accepted `Space` copy is timed
  separately. Its row iteration, map construction and solve are outside the
  per-row lookup/decode clocks.
  [Simulation](../../../crates/physics-rapier/src/simulation.rs) ·
  [Queries](../../../crates/physics-rapier/src/queries.rs)
- The Custom controller projects active component objects into its JSON
  IPC packet every tick. Its clocks cover ECS lookup and field-map clone by
  component, excluding packet assembly and IPC. Core also snapshots entities
  and validates active schema fields before accepting a tick. The probe
  times those two boundaries separately from gameplay component decoding.
  [Projection and validation](../../../crates/engine-core/src/component_schema.rs)
- GameHost reads `mesh.path` and `mesh.animation` by field during model
  enrichment. Solver selection and glTF's `clip`/ `speed` reads traverse
  `Value`; they do not deserialize an ECS row. The Player prewarm call to
  `asset_bindings` is outside this Editor workload. Authored exact-version
  settings and nondefault solvers need a separate load.
  [Enrichment](../../../crates/game-host/src/game_host.rs) ·
  [Selection](../../../crates/engine-core/src/animation_pose.rs) ·
  [glTF playback](../../../crates/animation-gltf/src/lib.rs)
