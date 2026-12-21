# P2: execution-boundary prototype

[Русский](ru/rust-prototype-p2.md) | [Documentation](README.md)

This isolated prototype is not Editor, Player or a replacement Custom runtime.
It changes no production permissions, budgets, protocol or game. Real G1 and ARPG
routes require their own functional reference before any architecture inference.

`scripts/rust_prototypes/p2` is a separate Rust workspace. All variants link the
same `Scenario` implementation and two genuinely distinct source modules. The
synthetic world has stable body IDs, integer millimetre coordinates, instance-local
counters, an ordered read-after-write dependency, Parry ground-ray queries and
events. Distances are explicitly represented in integer micrometres. No comparison
tool silently rounds them.

The physical boundaries are:

- `separate`: one child process per script instance, with host-owned world and
  real pipe round trips for physics queries;
- `shared`: one script child containing independent states, with individual calls;
- `native-process`: one game child owning its world and calling the same logic and
  physics locally; only whole ticks cross the pipe;
- `standalone`: the native driver owns its world and runs without per-tick IPC or
  Editor. It remains a prototype executable, not an exported Player;
- `array-worker`: one script call processes the logical owner array; this is an
  additional control, not a claim that states became shared.

All script processes stage drafts between `begin` and `commit`/`abort`. Native
ticks operate on a candidate world. Late rejection leaves the committed world,
states and published effects unchanged. Child exit, invalid sequence, foreign
instance and a real delayed reply are negative controls. Pipe writes and replies
share a 150 ms **prototype call** deadline; this is neither a frame target nor a
change to the production worker policy. The prototype transport's diagnostic
64 MiB bound is distinct from the historical production 1 MiB packet bound.
Crossing the latter is reported as input applicability evidence, not silently
made compatible with the old worker.

That deadline ends one RPC, including its query responses and decoding. A group
transaction uses multiple `begin`, `step` and `commit` calls; its total duration
is measured separately and is not constrained to 150 ms. The production Custom
execution contract is unchanged. A late `Result` rejection before commit is
tested as rollback. A crash during partial distributed commit is a failed case,
not a demonstrated recovery mechanism; this prototype supplies no durable
two-phase commit or reconstruction of crashed worker objects.

## Checks and measurements

Only the coordinator-approved Pueue routes may build or execute this workspace on
the dedicated stand. Targets, TEMP and nested builds stay on E. `p2_run.py`
preserves source, resolved lock, executable, commands and raw results. The resolved
dependency identities must be a subset of the root lock plus this prototype.

The short matrix covers 0/1/8/32 instances, fixed total versus per-instance work,
identical versus distinct sources, and empty/compact/dynamic additional reads.
Zero and equivalent one-instance cases are not counted repeatedly. Separate
catalog probes vary only irrelevant resource count around the old packet boundary.
The emitted bytes, not the chosen entry count alone, establish that boundary.

Correctness is checked before timing: exact snapshots and the P0 semantic journal,
including an injected wrong candidate that must fail. The measured tick ends when
the canonical new snapshot is available; this is not GPU or window presentation.
Cold build, process startup, IPC waits/bytes and whole-tick time are separate.
Working-set samples sum the live driver and its actual child tree; a synchronized
start ensures even the zero-system control has a live-tree sample. Sampled peak
is not an OS-certified exact peak. Clean and observed runs are separate.

After a 600-step pilot estimates duration, long comparison series require five
AB/BA pairs of 600 measured steps after warmup for each approved configuration.
Whole-tick mean/p95 and process-tree memory are blocking metrics evaluated using
the existing Bench method. No result or acceptance is implied by this document;
the long-series driver and evidence must be reviewed before execution.

## Adapter API

An adapter links the crate and calls `runner::dispatch(&scenario)` from its own
executable. `Scenario` supplies `world`, instance `state`, explicit read `view`,
speculative `step`, command `apply`, physics `query`, commit-boundary `finish`,
and `frame`. `Effect` contains typed JSON state, ordered commands/events and query
outputs. The child roles relaunch the same adapter executable. Native ownership
is therefore physical, rather than a loop pretending to be a process.

The caller must establish equivalent semantics and external-effect ownership for
an actual game; the interface does not make an arbitrary game transactional or
permit invoking audio/storage before commit. P2 does not port either game.

## Fixed series profiles

`boundary64` preserves 64 total bodies or 64 per instance (64/512/2048). Its
observed 150 ms timeout in job 883, configuration 022 `array-worker`, remains a
failure and is excluded from repetition and long timing. The separate `actor32`
profile uses 32 total bodies or one per instance, without changing the function
or deadline. Profiles are never pooled. At one instance, 32-body and one-body
actor cases are distinct workloads.

Five shared-baseline blocks use `ABCDE EDCBA ABCDE EDCBA ABCDE`, A = separate
workers. Every comparison has AB/BA/AB/BA/AB order. A is reused within each block,
so these comparisons are correlated. The equivalent one-instance shared process
is retained as a signed control, not presented as a distinct extra boundary.
Every measured configuration needs full functional admission.
The observed subset is 1/8/32 instances, identical sources, compact reads and 32
total bodies. Six hundred accepted ticks are timed; the single late rejection is
separate raw evidence. Complete canonical input/results are hashed outside the
clean timer. Full short traces and bounded warmup/failure/intermediate/final
checkpoints remain available; no 600-snapshot array is retained. OS CPU accounting
includes driver/children and proof work outside the tick timer; it is not game CPU
alone. `rust-p2-series` is self-contained: one build, full same-EXE functional
admission, then both phases. It accepts no external executable or receipt; source,
lock, inputs and executable hashes are retained. Partial results are saved after
each case, and runtime failure disqualifies that configuration while independent
ones continue. Before build the actual volume must have 8 GiB free, and 2 GiB is
reserved before each result case. For a blocking borderline comparison in clean,
exactly one extra candidate-first five-pair series runs in reverse initial order.
Original and extra rows remain separate and are combined once; there is no retry
loop and failed rows are never accepted. Observed diagnostics do not repeat.

Use `rust-p2-controls` to repeat just the idle and fixed single-owner clean
controls (32 bodies, no extra read for one owner). It builds a fresh executable,
performs its own admission and uses the same ordering, tick count and borderline
rule. It writes `phase=control-pairs`. Report it separately and keep any affected
originals. This result covers two configurations out of 31.
