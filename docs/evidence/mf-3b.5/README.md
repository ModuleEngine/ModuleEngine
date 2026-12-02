# MF-3b acceptance

[English](README.md) | [Русский](../../ru/evidence/mf-3b.5/README.md) | [Documentation](../../README.md)

The integrated MF-3b runtime passed the paired S2, S3, and headless
`perf-cpu` gates. Whole-tick changes stayed within the measured variation.
The separate Rapier and `ArpgFrame` measurements establish the costs of
their hot-path operations.

## Comparable runs

The baseline is [main after PR #89](https://github.com/ModuleEngine/ModuleEngine/commit/70bc0eeeb42a94070b9b194044aa6013b27231fd).
The integrated runtime is [main after PR #92](https://github.com/ModuleEngine/ModuleEngine/commit/29810cb4815f5789f526a3c6e1caf7f5a8055923).
Pueue used tooling `c3076a2409c1947741b95868a33ccc7e06c052d3` and source digest
`c0fe9edd32881fe93b96203ff1730c02e8418ccb8f7e11dfaa2c0272036997fb` for the series.
The stand ran Windows 11 build 26300, Ryzen 9 3900X and native x86_64 MSVC
Release. The CPU emitters use the same patch on both runtime trees
(SHA-256 `37bcd87d93306c886a89e181075fa8816bcd2d2a5fb1eaa57c1cbb5b0070e40c`).
The three probe inputs match, and the emitters run after the timed work.
The window comparisons use the same test-only master mute on both sides.
The CPU probes are headless and open no output device. See the
[CPU profile](../../verification.md#perf-cpu) and [paired rule](../../bench.md#not-worse).

- **Pueue 170, A/A.** The standard `perf-cpu` profile ran all three probes.
  Both A/A labels used the same three EXE hashes as that profile. Five
  interleaved pairs reported 46 metrics. All 32 blocking metrics were
  `same`. Their tolerances ranged from 17.76% to 167.86%.
- **Pueue 171, CPU A/B.** Five pairs, all 32 blocking metrics `same`.
  Blocking tolerances ranged from 10.03% to 143.75%. One of 14 tracked
  diagnostics, the R1.9 isolated `json_number_and_payload_key` mean, rose
  from 75.07 to 88.56 µs (+17.96%, 10.62% tolerance). Its candidate
  runs ranged from 102.05 µs at the start to 76.67 µs at the end.
  The mixed R1.9 fixture and individual-motion gates passed.

| CPU mean | Baseline → candidate | Tolerance |
| --- | ---: | ---: |
| R1.4 fixed tick, 10,000 objects and two writes | 36.891 → 36.453 µs | 23.37% |
| R1.9 fixture tick | 178.760 → 176.971 µs | 26.68% |
| G1 moves | 4.377 → 4.174 ms | 33.24% |
| G1 idle after 1,000 moves | 2.605 → 2.322 ms | 64.62% |

- **Pueue 172, windowed A/B.** Five pairs at 1920 × 1080 on the reference
  RTX 4080 SUPER, Vulkan/Ash, Immediate, vsync and frame profiling off.
  Fixtures, workload counts, device and presentation signatures matched.
  S2 had 20 living enemies. S3 exercised 2,000 ECS entities with 1,000
  moving objects. All five S2 and seven S3 blocking metrics were `same`.
  Timing tolerances were 5.00–25.60% for S2 and 63.18–117.81% for S3.
  Peak working set passed within 4.11% and 1.00%, respectively. The
  benchmark recorded S2 game-step p99 as unavailable and tracked the
  other reported p99 values.

| Native timing | Baseline → candidate mean | Baseline → candidate p95 |
| --- | ---: | ---: |
| S2 frame interval | 8.505 → 8.473 ms | 9.629 → 9.427 ms |
| S2 GameHost step | 3.271 → 3.212 ms | 3.712 → 3.556 ms |
| S3 frame interval | 1.264 → 1.305 ms | 1.763 → 1.872 ms |
| S3 ECS tick | 0.298 → 0.269 ms | 0.505 → 0.492 ms |

All three current runs passed without a borderline repeat or a blocking
failure. The observed variation limits sensitivity to small changes.
The measurements apply to these fixtures on the Windows reference stand.

Use the queue IDs above with the [named routes](../../local-queue.md).
The local `outputs/mf-3b.5/queue/` archive preserves source receipts, raw
logs, all per-run metrics, both builds, and SHA-256 inventories. The
measured inputs and instrumentation are recorded separately from the PR.

## Evidence from the four accepted changes

- **MF-3b.1** located JSON access on the actual animated S2 idle and combat paths. ARPG `actor` had the highest measured component-read cost, about 0.014–0.015 ms/tick. Portable `ArpgFrame` operations took about 0.154–0.206 ms/tick. The fixture used six static Rapier colliders and default animation settings. [Probe and raw measurement index](../mf-3b.1/README.md).
- **MF-3b.2** registered a native `actor` read column. The accepted save tests preserved exact keys, nulls, unknown fields, numeric JSON form, schema and `engine_lock`. The current split example retained its original bytes. Twelve older graph-only examples round-tripped byte for byte after normal migration of copies. The fixture corpus also covered the G1 and Two Arenas scenes and the migrated root game project. The next system saw a live `actor` edit, and rollback restored the accepted value. [Accepted PR #90](https://github.com/ModuleEngine/ModuleEngine/pull/90).
- **MF-3b.3** measured about 0.04324 ms/tick for the accepted Rapier `Space` copy and 0.02116 ms/tick for body/collider lookup and decode in the moving CCD fixture. Native body and collider projections and checkpoints every eight accepted inputs preserve late rollback and identical replay, with up to seven steps replayed. The ordinary Release physics gate passed 360/360 steps within 1 ms, with a 0.6091 ms maximum. The fixture had zero joint rows. A joint-heavy performance claim still needs its own fixture. [Physics receipt](../mf-3b.3/README.md), [accepted PR #91](https://github.com/ModuleEngine/ModuleEngine/pull/91).
- The authored `animation.pose@1` control proved that the saved glTF clip `Run` at 1.35 speed reached the solver and changed the pose. Binding, selection and settings cost about 0.00725 ms/render, while pose and CPU skinning cost about 0.775 ms/render. The current parameter path remains appropriate for the measured glTF solver. [Authored animation measurement](../mf-3b.3/README.md#explicit-gltf-parameters-on-the-accepted-runtime).
- **MF-3b.4** retained the typed `ArpgFrame` across stock Rapier and Custom Rust. Clone/decode/encode counts changed from 3/3/2 to 0/1/1 per tick. The adjusted section went from 0.147 to 0.039 ms in idle and from 0.205 to 0.051 ms in combat. Full-tick timings remained within noise. The animated replays matched state and event hashes. A separate test with a real Custom worker and a Rapier query matched the portable control after four late rejections and retries. [Frame method](../mf-3b.4/README.md), [accepted PR #92](https://github.com/ModuleEngine/ModuleEngine/pull/92).
