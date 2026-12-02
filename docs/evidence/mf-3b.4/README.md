# MF-3b.4 — ARPG frame conversion

[English](README.md) | [Русский](../../ru/evidence/mf-3b.4/README.md) | [Documentation](../../README.md)

Pueue 161 measured the accepted [base source](https://github.com/ModuleEngine/ModuleEngine/commit/6f111a86f9faf9274f55818e1d8b1094c8276e1e) before the runtime change.
The Windows Release Editor ran animated Two Arenas offscreen at 960 × 540
on a Vulkan RTX 4080 SUPER. Two workloads use 20 living Fox-rigged enemies
and one fixed 60 Hz tick per frame. Each process warms 150 frames and
measures 240. The idle player takes no action, while the enemies stay active.
The idle and combat sequences emitted 48 and 163 hit events, respectively,
in each measured run.

| Fixed-tick operation | Calls per tick on both workloads | Idle adjusted median, ms | Combat adjusted median, ms |
| --- | ---: | ---: | ---: |
| Clone portable frame for reading | 3 | 0.06177 | 0.08619 |
| Deserialize frame | 3 | 0.04184 | 0.05448 |
| Serialize frame | 2 | 0.04504 | 0.06546 |
| Combined by round | 8 | 0.14865 | 0.20459 |

The three adjusted round totals span 0.14194–0.15538 ms in idle and
0.20420–0.21226 ms in combat. Whole fixed-tick means from the `off`
runs span 3.338–3.573 ms and 3.659–3.967 ms. The queue source digest is
`5698f0b8c46bca57ca119fe91394df659b08ecac3ccbb922411bcf45a939e2c3`,
and the Editor SHA-256 is
`70ea6bee456254f5bd6d334c879c8f2d1a8d6a63ad38948e4f2c94bd1c3591f8`.
The largest measured cost among the other ARPG component reads, `melee`,
was about 0.008 ms/tick. This stage selects the frame conversions.

## What crosses each boundary

| Boundary on the base | Purpose |
| --- | --- |
| Start of fixed tick | Prepare the accepted frame for the new tick. The Core rollback checkpoint also clones the whole portable module-data map, which is outside the frame clone probe. |
| Movement → Rapier → collision | The generic boundary publishes before Rapier and reloads when collision resumes. Rapier operates on ECS and physics queries. |
| Audio events → stock Custom Rust | The generic boundary publishes again. The worker consumes ECS, input, events and its own script data. It does not receive the ARPG frame. |
| Final validation and commit | Core rereads the published frame because no typed owner remains active. The accepted GameState and any portable observers need the published value. |
| Host appearance and render enrichment | Each measured phase reads the accepted frame once. Game diagnostics also reads it outside the measured phase. |

The implementation retains the frame across Rapier and Custom Rust and
validates it at both old boundaries. It publishes at the end of an ordinary
S2 tick. Unknown portable systems and replacement initialization still receive
current JSON, and subsequent native systems reread it after possible edits.
Deserialization borrows the accepted JSON in both simulation and presentation.
The rollback checkpoint's separate map clone and presentation's accepted
frame decode remain. See the [contract](../../shared-game-host.md#native-module-data).

## Reproduction

Run `mf-hot-path` on the base. Its three rounds rotate `off`, `tare`, and
`timed`. Address totals subtract the matching empty timer sections and take
the median of per-run adjusted means. Run `mf-arpg-frame-ab` to rebuild the
fixed base and candidate separately with the same probe feature and compare
the same workloads. Custom workers use each side's own sources and target
directory. Both sides use the normal audio processing with the test output
muted. `off` disables collection in the probe build. Mean and p95 timings
use the [paired tolerances](../../bench.md#not-worse). Event,
final state and system state digests, the fixture and the actual adapter
must agree. `mf-arpg-frame-contracts` exercises a real prepared Custom Rust
worker, Rapier queries, downstream ARPG combat and retries after late rejection,
against a reference that forces a portable boundary.

Run `mf-arpg-frame-s2` for the standard windowed S2 gate, including the
frame interval, GameHost step, peak working set and effective present mode.
The native comparison builds both commits in disposable worktrees with an
identical one-line audio master mute. The cue processing and device remain
active. Each side records the clean source digest, mute change, measured
source digest and executable hash. Both audio changes disappear with their
verification worktrees.
