# Rust prototype P0: reference journals

[English](rust-prototype-p0.md) | [Русский](ru/rust-prototype-p0.md) | [Documentation](README.md)

P0 validates native game and isolated P2 journals. A pass covers only the declared capabilities and input. Evaluate architecture and performance separately.

## Journal v1

`scripts/rust_prototypes/p0_journal.py` reads UTF-8 JSONL: one header, followed by nonempty step records. The schema is `moduleengine.rust-prototype.journal.v1`. Duplicate JSON keys, non-finite numbers, unknown fields, missing steps and unsupported schema versions fail closed. JSON object key order is irrelevant; array order, null, unknown nested payloads and integer/float representations are preserved. The checker never rounds physics values or sorts commands/events.

The semantic header requires `domain`, `fixture_id`, nonnegative integer `seed` and `initial_tick`, positive integer `fixed_dt_ns`, nonempty unique `capabilities`, `initial` and `expected_outcomes`. Capabilities select the claimed scope from `world`, `state`, `commands`, `events`, `outputs`, `files`. `initial` contains `world`, `state`, `files`; files are a map of stable fixture-relative names to exact content representations. Do not put personal absolute paths into semantic payloads. `expected_outcomes` has one declared outcome per attempted step and must be established before the candidate runs.

The required `provenance` object records full lowercase `source_sha` and `source_digest`, `variant`, `profile`, `optimization` and `observer_mode`. Operational PIDs, timing, environment and physical paths belong in `observations`. They remain in the original journal but are not compared as game state. Optimization and environment compatibility still require a separate performance preflight; semantic equivalence does not certify it.

Every step requires `seq`, `tick`, `input`, `outcome`, `before`, `after`, `commands`, `events`, `outputs`, `files`. `seq` counts every attempt from zero. `tick` advances by exactly one on acceptance and remains unchanged on rejection. `before` and `after` each contain `world` and `state`; the state chain must join the previous step. `outputs` is an object, commands/events are ordered arrays. An accepted outcome is exactly `{"kind":"accepted","code":"ok"}`. Rejected codes are `late_failure`, `stale_inputs`, `artifact_changed`, `unverifiable`, `compile_failed`, `timeout`, `size_limit`, `cancelled`, `permission_denied`, `invalid_command`, `worker_crash`; an unclassified failure stops the comparison rather than becoming success.

Rejection must match the declared expected outcome, retain world/state/files, and publish no commands, events or outputs. This includes a late failure after speculative work. Files must be represented with enough data to check the claimed property; a placeholder is not evidence of exact bytes. Callers retain actual reports, files and raw error diagnostics separately.

Archived P1 traces can use `domain="preparation"` and `capabilities=["outputs"]` for a scalar result such as `outputs.speed`, with empty world/state when the actual API has none. It must not invent a script counter to represent a measurement counter. Independent fresh-state cases use separate journals. P2 uses the same fields for stable object/instance IDs and its actual committed world, state and effects. Any quantization must be part of the declared fixture, not silently added by the checker.

## Commands and gates

```sh
python -B scripts/rust_prototypes/p0_journal.py validate journal.jsonl
python -B scripts/rust_prototypes/p0_journal.py compare reference.jsonl candidate.jsonl
python -B -m unittest discover -s scripts/rust_prototypes -p p0_test_journal.py -v
```

CLI exit zero means the stated validation or exact semantic comparison succeeded. Nonzero and an error object mean stop; missing data, unmatched input or a mismatch never become an inconclusive success. The negative controls cover omitted steps, duplicate sequence/wrong tick, false acceptance, rejected effects/files/state, changed input, lost events, number coercion, mismatched fixtures, duplicate JSON keys and NaN. They test the checker, not the runtime; real short journals and deliberately invalid candidates must also precede timing series.

## Timing evidence boundary

The [archived preparation experiment](https://github.com/ModuleEngine/ModuleEngine/blob/6fee91cbedd31c6d5246a7831f1122aed7d4c484/docs/rust-prototype-p0.md) describes earlier builds. The current [gameplay run](rust-prototypes.md) compares input and observable results by tick. The old startup route is retired. Launch time, presentation and step duration need separate measurements.
