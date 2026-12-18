# Isolated workspace CI pilot

[English](workspace-ci-pilot.md) | [Русский](ru/workspace-ci-pilot.md)

This experiment does not change `ci.yml`, branch protection, required checks,
acceptance criteria, or individual PR review. Its branch-only workflow has read
permissions and uses separate hosted machines. It does not grant acceptance.

The fixed historical package is stabilization PRs
[167](https://github.com/ModuleEngine/ModuleEngine/pull/167),
[168](https://github.com/ModuleEngine/ModuleEngine/pull/168), and
[169](https://github.com/ModuleEngine/ModuleEngine/pull/169).
Their exact reviewed heads are measured with addressable package scopes.
The combined tree at `27d8137e5e6b07682e333211aab6f5e3f659e0ef` is
measured once in full and independently as Editor and remaining-package shards.
Both Windows MSVC and Linux Mesa use pinned toolchains, one test thread,
zero retries, the existing feature set, and the existing skip audits.
This single pilot is not a statistical estimate of long-term CI speed.

Before any timing comparison, full and disjoint shard inventories must match,
including ignored tests; actual JUnit identities must match the planned inventory.
Compilation always uses the complete workspace and identical features. Nextest
filters only execution by package, including Two Arenas' motion regressions.
Each executor runs all doc-tests; this deliberately duplicated work is included
in its cost and must not be represented as a disjoint doc-test partition.
Doc-tests remain included. Missing offline SDKs and required Linux regressions
remain failures. Test failures are preserved and never silently retried.
Compilation/listing, regular tests and doc-tests have raw logs and timestamps.
The unmodified full runner retains its production capability checks.

Report runner setup, time to result, and total executor minutes separately.
Parallel speed is a measured reduction only for independent hosted executors;
duplicated compilation and runner queue delay can erase it. Targeted historical
checks do not replace a full final-tree check. Current CI, native, packaging,
release, Clippy and feature matrices remain required and outside this pilot's
comparison of workspace execution.

The [measuring workflow](../.github/workflows/workspace-pilot.yml) fixes the
historical sources and executor scopes. [PR 186](https://github.com/ModuleEngine/ModuleEngine/pull/186)
and its [measurement run](https://github.com/ModuleEngine/ModuleEngine/actions/runs/50166424397)
record numerical results, failures, omissions, reproducibility and the scope
decision. This contract defines evidence admission, independently of the result.
No deployment of a replacement CI design is authorized by this experiment.

Recalculate downloaded artifacts with
`python scripts/ci_workspace_pilot_report.py <artifact-directory> --jobs <jobs.json> --output <summary.json>`.
The report checks the exact historical head and tree for every scope on both
platforms, and compares reported counts with JUnit and raw Nextest verdicts.
Actual executed cases, ignored cases, capability-skip IDs and exact reasons
must match between full and the union of shards. A failed measurement step,
regular test or doc-test blocks the comparison even if a summary claims success.
A missing or failed scope blocks the comparison; completed job costs remain
reportable. Identical execution bounds and steps returned under different job
IDs count once. Actual reruns remain separate costs. The critical path computed
from command durations is a model; observed matrix scheduling is reported
separately. Native slow-UI instability is outside the workspace experiment.
