# P1 Rust preparation prototype

[English](rust-prototype-p1.md) | [Русский](ru/rust-prototype-p1.md)

## Question and workload

How much preparation does reusing a verified executable save for a fixed input generation? A uses the current strict Custom compiler and program store. B exports a prepared copy of the same worker and starts it from a held manifest and image. Each observation starts a fresh worker. The native comparison uses Cargo for A and a sealed copy for B. Both solve the same scalar task. These observations cover preparation through the accepted result and worker stop. They do not measure Editor interaction, game frames or the cost of a complete Player. Product permissions, deadlines, freshness rules and defaults stay unchanged.

## Reproduction

Use an isolated Windows verification job on E. The optional `rust-p1-prepare` route resolves offline Cargo metadata from the repository lock seed in private storage. Registry names, versions, sources and checksums must remain a subset of the seed. `rust-p1-build` builds the research launcher with `--offline --locked`. `rust-p1-preflight` checks real execution and refusal. `rust-p1-series` includes its own preflight on the same launcher and SDK, with a private SDK copied from the job's Git blobs. All temporary and nested targets belong to the job. Keep optional `P1_DIAGNOSTICS` runs separate.

Record cold builds, publication and receipt generation, a new Custom owner retaining disk products, and warm pairs separately. After warmup, run five pairs `AB BA AB BA AB` for each of Custom dev opt-level 1, native dev opt-level 1 and native Release. Read the actual Cargo profiles. The launcher profile does not determine worker optimization. Only a [Bench](bench.md) `borderline` full-admission verdict permits one reverse series `BA AB BA AB BA`. Retain both and the combined result. An `inconclusive` result stays unresolved. Only `better` supports a measured reuse break-even. Other positive estimates are projections.

## Admission and controls

Read the fixture, dependencies, SDK, tools, environment, runtime data, receipts and images at the required boundaries. Include verification before preparation, before execution and before accepting results in elapsed time. Check bytes and membership even if notifications were lost or metadata did not change. Hold Windows handles that deny writes and deletion during use. Refuse stale, missing or unverifiable inputs before publishing effects. Check changed in-memory source, replacement during handoff, corrupt images, and writes and renames against held files. Interrupt the launcher after preparation and before the tick. Interruption during compilation is outside this test.

Use the union of registry packages observed in launcher, worker and native Cargo artifacts. Check each cached archive against its lock checksum and unpacked file contents and membership against the archive. List unobserved lock entries. Fingerprint selected tool binaries, version output and known configuration paths, including absence. This fixed host and feature set cannot prove freshness for arbitrary build generators, unobserved tool inputs or changes reverted between inspections. The harness leaves shared caches and tools intact.

Change runtime data, a function, a dependency, a private SDK comment and compiler flags in separate functional trials. Compare the accepted P0 scalar journals and record refusals. Observe actual dependency reuse for `include!`. Native edits use Release only. Restore original inputs and verify the baseline scalar after native code changes outside the timed pairs.

## Evidence and limits

Keep `series.json`, `observed-inputs.json`, `sdk-copy.json`, semantic JSONL, source binding and original Cargo logs. Separate the gate from preparation and execution. Logical read counts include the harness's repeated scans and image hashes. Windows process IO counters for the launcher include IPC and exclude children and the Python gate. Non-fresh root artifacts give a lower bound on observed build outcomes. Linker invocations, child IO and unobserved product file reads remain unknown.
