# MF-3b.3 — CCD physics and authored glTF baseline

[English](README.md) | [Русский](../../ru/evidence/mf-3b.3/README.md) | [Documentation](../../README.md)

## CCD physics on the accepted runtime

Pueue 151 ran the existing R6.1 Release acceptance scene without a
renderer or audio services, with the Two Arenas Custom controller,
20 living enemies and 32 active CCD projectiles. On every scored tick
31 projectiles already present before the tick changed position and
one slot was replaced. Each of nine runs warmed 15 ticks, scored 120
one-step calls at 60 Hz and observed 200 projectile collision starts.
The final world and event snapshot matched across all modes.

| Site | Calls per fixed tick | Adjusted median (ms) | Adjusted run range (ms) | Empirical floor (ms) |
| --- | ---: | ---: | ---: | ---: |
| Copy accepted `Space` | 1 | 0.04324 | 0.04073–0.06102 | 0.02029 |
| Rigid body JSON lookup | 53 | 0.00323 | 0.00315–0.00409 | 0.00094 |
| Rigid body JSON decode | 53 | 0.00757 | 0.00573–0.01239 | 0.00666 |
| Collider JSON lookup | 60 | 0.00317 | 0.00314–0.00488 | 0.00174 |
| Collider JSON decode | 60 | 0.00726 | 0.00671–0.01385 | 0.00713 |
| Joint JSON lookup or decode | 0 | — | — | — |

Combined lookup and decode cost 0.02116 ms per tick (0.01881–0.03521 ms).
The individual decode timings have a lower endpoint below the corresponding
empirical floor. Copying `Space` is above its floor and accounts for about
8.2% of the median whole Rapier step and 0.64% of the whole fixed tick.
In `off`, per-run means ranged from 0.372 to 0.537 ms for `RapierStep::step`
and from 6.795 to 7.953 ms for the full fixed tick. The highest `off`
Rapier sample was 0.818 ms. The elapsed differences between modes are
larger than the sections being measured. Instrumented timing peaks are
diagnostics. The budget is scored in the ordinary Release acceptance route.

The [runtime base](https://github.com/ModuleEngine/ModuleEngine/commit/4621ee3c5faed0a293a69b1dc75bd0327f9c1737)
runs with the opt-in [probe source](https://github.com/ModuleEngine/ModuleEngine/commit/c19e75366fc44200eaa271ef2998d51c82d89d62).
Queue source SHA-256 is `d03373f3325f7aab5cfa1906a66e56029fba4267763a16179b727d8837f30f2a`.
The serialized fixture hash is `e3204bb8dda7311a43a0a3fef60a32c10c3b1a0bd9ab38f3795c29034730b6cc`
and the Release test executable hash is `cad24669baa46d172785b75b319d84e674bef84386c248db748d237586e5032d`.

## Explicit glTF parameters on the accepted runtime

Pueue 152 ran the animated Two Arenas S2 through the Vulkan GameHost on
the RTX 4080 SUPER, offscreen at 960 × 540. The saved and reloaded project
uses `animation.gltf@1` with clip 2 (`Run`) and speed 1.35 on all 20 Fox
models. Each run warms 150 frames and measures 240, with one fixed tick per
frame. On the control frame at 0.516667 s, the host vertex data for owner 10
matches the direct evaluation at the authored clip and speed byte for byte.
It differs from both the default clip (`Survey`) at 1.35 and `Run` at 1.0.
The timed and tare counters confirm this glTF path in every measured frame.

| Site | Calls per frame | Adjusted median (ms) | Adjusted run range (ms) |
| --- | ---: | ---: | ---: |
| Mesh and optional animation binding | 20.96 | 0.00236 | 0.00208–0.00249 |
| Solver selection and parameter validation | 20.96 | 0.00433 | 0.00380–0.00435 |
| Provider settings lookup | 20.96 | 0.00036 | 0.00035–0.00038 |
| Clip JSON field | 20 | 0.00009 | 0.00006–0.00011 |
| Speed JSON field | 20 | below the empirical floor | 0.00006–0.00011 |
| glTF pose evaluation | 20 | 0.06523 | 0.06370–0.06639 |
| CPU deformation and skinning | 20 | 0.70935 | 0.68044–0.71827 |

The combined binding, selection and parameter reads cost 0.00725 ms
per render (0.00642–0.00733 ms), about 0.11% of render time and
0.88% of animation enrichment. The average render in `off` ranged
from 6.26 to 7.44 ms between runs. Pose evaluation and skinning together
cost about 0.775 ms. This measurement covers a glTF solver that reads
scalar values from JSON and already evaluates native pose tracks. It
supports keeping its current parameter path. Other solvers and separate
Custom Rust reads of the whole mesh component need their own evidence.

The fixture hash is `9887416630e89232ee7099ce04fa7feb5e8cc2c876af46e1a854b4fdb6fbe5bf`,
the Fox GLB hash is `d97044e701822bac5a62696459b27d7b375aada5de8574ed4362edbba94771f7`,
and the Editor executable hash is `bdc47335c3cdace2ac5226c0a7ae1008b48ac9cba67fffa3dde68f7cd7744c17`.
The queue source digest matches 151.

## Reproduction and implementation choice

Submit `mf-physics-probe` and `mf-authored-pose-probe` from the immutable
probe commit above. Both rotate the order of `off`, `tare` and `timed`
over three rounds. `tare` visits the same probe sites and subtracts the
empty timing boundary at each site. Each reported median uses three
adjusted run means. The empirical floor is the larger of the across-run
adjusted range and the tare range. Whole-phase averages and maxima use
the separate `off` samples of the instrumented binary. The ordinary
Release physics gate uses `mf-rapier-acceptance` and requires every scored
Rapier step to stay within 1 ms. The two queues retain the raw JSON, test
inputs, executables and checksums. The animation run mutes the test
process's audio output, and the headless physics run has no output services.

The CCD data support replacing per-tick full copies with periodic
checkpoints and moving the measured rigid body and collider decoding to
native projections. Each checkpoint retains exact Rapier state. A late
rejection restores it and replays only accepted physics inputs. The
measured scene exercises no joint decode. Its joint column and the
measured animation parameters retain their current JSON paths.
