# Voluntary batch verification

[English](batch-verification.md) | [Русский](ru/batch-verification.md) | [CI](ci.md)

This opt-in controller handles two independent Ready PRs from the same repository and exact current main. It adds a combined-tree check; both individual reviews, targeted checks, required CI and the ordinary merge queue remain mandatory. A verified receipt never authorizes merge. It changes no repository settings, active queue release or existing CI workflow.

Run the unchanged controller and helpers from trusted main. An unmerged controller PR cannot bootstrap its own trust. Forks, dependent heads, verifier/workflow changes, unresolved findings, skipped required tests, changed evidence and order-dependent integration are refused. Source integration uses the existing [private-index helper](workflow-integration.md), checking both Full inventories and external declarations. Verification changes return to the ordinary PR process.

## Evidence and commands

The operator spec contains schema_version=1, repository=ModuleEngine/ModuleEngine, full base SHA and exactly two prs. Each entry gives number, full head, individual_ci, review and targeted. File references are objects with relative path and sha256 inside the operator input directory. Escaping/nonregular/changed files are rejected.

A review receipt contains exact head/tree/source_digest, verdict=accepted, open_findings=0, distinct nonempty author/reviewer and pinned report/snapshot references. The [review snapshot](review.md) digest is recomputed. A targeted receipt contains exact head/tree, clean=true, status=passed, failed=0, nonempty required_tests, unique executed_tests containing every required ID, pinned original logs, timezone-aware started/finished and measured executor_seconds. Skips are not execution. These are coordinator-controlled attestations: hashes establish integrity, not whether a person actually read a report. Do not trust receipts supplied by candidate code.

```sh
python scripts/batch_verification.py prepare --spec work/input/spec.json --output work/plan
python scripts/batch_verification.py dispatch --plan work/plan/plan.json --commit FULL_SHA --branch TechArt/batch-verification-UNIQUE123 --joint-review work/joint-reference.json --output work/dispatch.json --confirm
python scripts/batch_verification.py assess --plan work/plan/plan.json --commit FULL_SHA --run RUN_ID --dispatch work/dispatch.json --output work/result.json
```

Preparation grants no admission. Before dispatch, independently review the exact joint source and normally publish that exact tree on a new owned ref using the integration report's private object store. No force push or shared branch update. The joint-reference file has the pinned reference shape and points into the operator input directory. Dispatch invokes unchanged ci.yml only; all 19 full-matrix jobs must succeed on the exact commit/tree, first attempt.

A pending receipt precedes the request. Investigate network ambiguity by existing run IDs; never automatically redispatch. Input/ref checks occur before and after dispatch and before admission. GitHub has no atomic multi-ref compare-and-dispatch: obsolete work can start during a race, but observed drift blocks its receipt. On refusal/regression return to ordinary review and individual CI, then make a fresh plan if useful. Nothing cancels or substitutes merge-queue checks. Heavy local executions still use the [local queue](local-queue.md).

## Costs and historical replay

readiness_seconds measures latest targeted completion to full result, including observed scheduling/dispatch gaps. full_executor_seconds and targeted_executor_seconds sum measured executor intervals; added_batch_executor_seconds adds them. This is additional work. mandatory_individual_executor_seconds stays separate; lifecycle_executor_seconds includes those mandatory CI costs. Review/authoring time is not silently zero. These observations establish no universal saving.

replay --spec ... --archive ... --output ... uses a SHA-pinned frozen API archive. Historical selection, recorded review claims, original logs and a real full matrix reproduce only the recorded tree. Later rebased PR metadata is preserved, not rewritten. Historical repeated CI retains its original failed attempt. Replay always has current_admission=false, cannot dispatch, and is not today's CI/review. Injected real regressions remain failures. Live historical-base requests refuse as stale; live/archive modes cannot mix.

All changes under `scripts/` conservatively return to the ordinary process, including transitive verification helpers. Live dispatch and assessment are tested against an isolated API mock; these tests do not grant live admission or authorize dispatch before this controller is trusted on main.

The historical #186/#188 replay includes changes under `scripts/` and is not eligible under this live policy. It demonstrates archive reconstruction and measured historical costs only. Live eligibility and dispatch stopping rules are checked on independent isolated inputs with a mock API; the ordinary CI workflow is unchanged.
