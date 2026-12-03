# MF-3b.1 — JSON access in animated S2

[English](README.md) | [Русский](../../ru/evidence/mf-3b.1/README.md) | [Documentation](../../README.md)

## Result

Use `actor` for the first typed column in MF-3b.2. It had the highest read
count and largest measured lookup-and-decode cost of the six ARPG components
in both loads. The estimate is about **0.014–0.015 ms per tick (0.38%)**.
This is a candidate for the lossless codec check. The measured section is
smaller than the variation of the complete tick across modes.

| Fixed-tick operation | Idle calls / ms / share | Combat calls / ms / share |
| --- | ---: | ---: |
| ARPG `actor` | 145.89 / 0.01403 / 0.379% | 153.32 / 0.01461 / 0.380% |
| ARPG `health` | 103.19 / 0.00529 / 0.143% | 110.75 / 0.00573 / 0.153% |
| ARPG `melee` | 41 / 0.00721 / 0.195% | 41 / 0.00740 / 0.192% |
| ARPG `ai` | 20 / 0.00383 / 0.102% | 20 / 0.00393 / 0.101% |
| ARPG `obstacle` | 6 / 0.00161 / 0.043% | 6 / 0.00143 / 0.038% |
| ARPG `portal` | 1 / 0.00081 / 0.022% | 1 / 0.00073 / 0.019% |
| ARPG direct `physics.collider.sensor` read | 6 / 0.00077 / 0.021% | 6 / 0.00080 / 0.020% |
| `ArpgFrame` clone, deserialize and serialize | 8 / 0.15358 / 4.153% | 8 / 0.20574 / 5.397% |
| ARPG `previous` resource lookup, clone and deserialize | 1 / 0.02574 / 0.696% | 1 / 0.02576 / 0.683% |
| Rapier collider ECS lookup | 6 / 0.00043 / 0.012% | 6 / 0.00046 / 0.012% |
| Rapier collider deserialization | 6 / 0.00325 / 0.088% | 6 / 0.00313 / 0.084% |
| Rapier accepted `Space` copy | 1 / 0.01224 / 0.331% | 1 / 0.01310 / 0.336% |
| Custom component lookup and field-map copy | 119 / 0.04088 / 1.105% | 119 / 0.04326 / 1.115% |
| Entity snapshot for schema validation | 1 / 0.06118 / 1.654% | 1 / 0.06213 / 1.660% |
| Active schema checks | 1 / 0.10366 / 2.790% | 1 / 0.10322 / 2.671% |

Calls are means per tick. Time and share are medians of three round
estimates. Every measured call of the six ARPG component helpers reached
Serde. The remaining direct reads and the `health` encoder are in the
machine-readable table. `boss` and the health-presence branch for tracked
deaths had zero calls. The frame crossed the portable boundary with
three clones, three deserializations and two serializations per tick.
`ArpgFrame` is already typed across adjacent native systems. In MF-3b.4
prioritize the remaining portable conversions while keeping its publication
and validation guarantees.

| Animation in offscreen render | Idle calls / ms / share | Combat calls / ms / share |
| --- | ---: | ---: |
| Mesh path and binding lookup | 20.96 / 0.00230 / 0.035% | 20.93 / 0.00227 / 0.040% |
| Pose provider selection | 20.96 / 0.00073 / 0.011% | 20.93 / 0.00076 / 0.013% |
| Parameter-value lookup | 20.96 / 0.00012 / 0.002% | 20.93 / below precision |
| glTF `clip` lookup | 20 / 0.00011 / 0.002% | 20 / below precision |
| glTF `speed` lookup | 20 / below precision | 20 / below precision |

The helper counts include attempts. Each scored frame samples 20 Fox rigs.
Offscreen animation enrichment averaged about 0.77 ms per render in both
loads. In these fixtures the glTF options take the default path. Moving
per-row ECS deserialization out of animation would remove zero such calls
here. For MF-3b.3, propose holding the animation storage change until a
fixture with explicitly authored options shows a material cost. In Rapier,
the accepted state copy cost about four times the collider deserialization
cost. Prioritize MF-X.1 and measure the CCD fixture with bodies before
deciding how much physics storage to migrate. The exercised workload had
zero reads of body and joint rows.

The clock-off tick averaged 3.56–3.74 ms across idle rounds and 3.74–3.90 ms
across combat rounds. The adjusted `actor` range was 0.01354–0.01638 ms and
0.01457–0.01474 ms, respectively. The timed whole-tick mean relative to
`off` varied from −2.95% to +19.61% on idle and from −4.06% to +2.15% on
combat. Those whole-tick differences include run variation and observer
effects. Neither load establishes the end-to-end gain from a typed column.

Queue run **145** passed on Windows 11 build 26300, Ryzen 9 3900X and
Vulkan on RTX 4080 SUPER with Rust 1.99.0, MSVC x64, Release `opt-level=2`.
All 18 processes kept identical accepted state, system-state and event
hashes within each load. Each scored run produced 48 idle hits or 163
combat hits and rendered 240 expanded frames. The idle fixture hash
matches run 143 byte-for-byte. Run 144 served as a smoke test and was
stopped after both workloads completed their first triplets.

The [measurement record](measurements.json) gives all round values,
content identities and SHA-256 hashes for the binary and original data.
The full per-tick samples, fixtures and process logs are retained in the
queue result 145 under `artifacts`. The queue and author snapshots used
the same commit. The 22 files with different hashes differ only in CRLF/LF
line endings. The Full source inventory now includes both probe modules so
isolated source copies can build them. The measured paths and runner are
unchanged. The final native S2/S3 comparison and `perf-cpu` remain MF-3b.5
checks. The measured revision exposes no `perf-cpu` profile.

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
[R6.1 continuous CCD projectile load](https://github.com/ModuleEngine/ModuleEngine/blob/33920d8be77a339c7fb4ea9e85de3e1cda0b9afc/crates/physics-rapier/src/acceptance.rs#L414).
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
