# Rust prototype P0: reference journals

[English](rust-prototype-p0.md) | [Русский](ru/rust-prototype-p0.md) | [Documentation](README.md)

P0 supplies the shared evidence checker for the isolated preparation (P1) and execution (P2) experiments. It changes no gameplay budget, export policy or normal Editor diagnostics. A validated journal is evidence for its declared capabilities and input only; it is not approval of an architecture or a performance result.

## Journal v1

`scripts/rust_prototypes/p0_journal.py` reads UTF-8 JSONL: one header, followed by nonempty step records. The schema is `moduleengine.rust-prototype.journal.v1`. Duplicate JSON keys, non-finite numbers, unknown fields, missing steps and unsupported schema versions fail closed. JSON object key order is irrelevant; array order, null, unknown nested payloads and integer/float representations are preserved. The checker never rounds physics values or sorts commands/events.

The semantic header requires `domain`, `fixture_id`, nonnegative integer `seed` and `initial_tick`, positive integer `fixed_dt_ns`, nonempty unique `capabilities`, `initial` and `expected_outcomes`. Capabilities select the claimed scope from `world`, `state`, `commands`, `events`, `outputs`, `files`. `initial` contains `world`, `state`, `files`; files are a map of stable fixture-relative names to exact content representations. Do not put personal absolute paths into semantic payloads. `expected_outcomes` has one declared outcome per attempted step and must be established before the candidate runs.

The required `provenance` object records full lowercase `source_sha` and `source_digest`, `variant`, `profile`, `optimization` and `observer_mode`. Operational PIDs, timing, environment and physical paths belong in `observations`. They remain in the original journal but are not compared as game state. Optimization and environment compatibility still require a separate performance preflight; semantic equivalence does not certify it.

Every step requires `seq`, `tick`, `input`, `outcome`, `before`, `after`, `commands`, `events`, `outputs`, `files`. `seq` counts every attempt from zero. `tick` advances by exactly one on acceptance and remains unchanged on rejection. `before` and `after` each contain `world` and `state`; the state chain must join the previous step. `outputs` is an object, commands/events are ordered arrays. An accepted outcome is exactly `{"kind":"accepted","code":"ok"}`. Rejected codes are `late_failure`, `stale_inputs`, `artifact_changed`, `unverifiable`, `compile_failed`, `timeout`, `size_limit`, `cancelled`, `permission_denied`, `invalid_command`, `worker_crash`; an unclassified failure stops the comparison rather than becoming success.

Rejection must match the declared expected outcome, retain world/state/files, and publish no commands, events or outputs. This includes a late failure after speculative work. Files must be represented with enough data to check the claimed property; a placeholder is not evidence of exact bytes. Callers retain actual reports, files and raw error diagnostics separately.

P1 may use `domain="preparation"` and `capabilities=["outputs"]` for a scalar result such as `outputs.speed`, with empty world/state when the actual API has none. It must not invent a script counter to represent a measurement counter. Independent fresh-state cases use separate journals. P2 uses the same fields for stable object/instance IDs and its actual committed world, state and effects. Any quantization must be part of the declared fixture, not silently added by the checker.

## Commands and gates

```sh
python -B scripts/rust_prototypes/p0_journal.py validate journal.jsonl
python -B scripts/rust_prototypes/p0_journal.py compare reference.jsonl candidate.jsonl
python -B -m unittest discover -s scripts/rust_prototypes -p p0_test_journal.py -v
```

CLI exit zero means the stated validation or exact semantic comparison succeeded. Nonzero and an error object mean stop; missing data, unmatched input or a mismatch never become an inconclusive success. The negative controls cover omitted steps, duplicate sequence/wrong tick, false acceptance, rejected effects/files/state, changed input, lost events, number coercion, mismatched fixtures, duplicate JSON keys and NaN. They test the checker, not the runtime; real short journals and deliberately invalid candidates must also precede timing series.

## Timing evidence boundary

The P0 native control uses the existing `interact` fixture and finds its player by the actual authored component. It records request, acknowledgment and first displayed control-frame ticks separately. Asynchronous readiness may be observed on ticks 1–3; this is not deterministic fixed-tick image equivalence. A separate fixed-tick preflight supplies the semantic journal.

Observation on/off must run on the same Release EXE with equal warmup and matched cache state. The predeclared order is ABBA repeated three times. Fixed-tick functional rejection is a gate before the series. No new latency threshold is introduced; preparation and first-control-frame comparisons use the existing Bench methodology. Wall-time nested intervals must be accounted as a union or exclusive children, never added again to their parents. Unattributed wall time is not proof of CPU idleness, disk waiting or slow gameplay. The second `freshness::prepare` inside `seal_from_build` is a distinct source path; its duration must be measured rather than assigned the price of the earlier SDK receipt check.

The native timing instrumentation and its queue route are subject to separate review before execution. The journal checker alone does not establish observer cost, a new cold-start baseline or the cause of historical 150 ms worker failures. P0 does not authorize P3–P5 or changing working timeouts.
