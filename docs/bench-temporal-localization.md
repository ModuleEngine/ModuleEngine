# Temporal image localization

[English](bench-temporal-localization.md) | [Русский](ru/bench-temporal-localization.md) | [Documentation](README.md)

This diagnostic separates repeatability within one executable from differences
between two source revisions. It does not change TAA, its shaders, or the exact
image criterion. A successful evidence collection does not establish a speed
improvement, window presentation quality, or acceptance of a renderer change.

The driver loads a sealed 50-character Fox Player package and executes the native interaction system.
It validates every sealed input, the selected clips and speed,
all 50 actually evaluated poses, game state, ordered events, and the physical GPU.
The assignment file identifies each owner, clip and phase. Supply the same scene,
native system configuration and resource bytes to both sides. Differences in a package seal alone are
not evidence that the executed inputs differ.

## Sequence and outputs

The first 450 accepted fixed steps preserve the original static camera and eleven
capture ticks: `60,240,315,328,329,330,331,360,390,419,450`. Each step renders once
and waits for the diagnostic readback. These are **not** measurements of real-time
simulation or uncapped window performance. The extra motion and reset sequence
starts after tick 450 and does not replace the original strict comparison.

The fixed order is A, B, B, A without capture, followed by A, B, B, A with capture.
Each side uses the same executable throughout. Compare A/A, B/B, A/B and capture
disabled/enabled separately. A difference in the last comparison is an observed
instrumentation effect; it cannot be silently attributed to the proposed change.

With capture enabled, the diagnostic copies each graph output at its last use,
before aliased storage can be reused. It records SHA-256 for every accepted step.
The additional completed GPU transfer captures only current posed vertex ranges,
their bounds, and the current RGBA32F TAA history. It excludes unused buffer
capacity and alignment padding. Buffer bounds, transfer usage, history format and
extent are checked before submission. The source owners remain retained if the
new transfer's completion is unknown.

The temporal trace also records exact CPU motion rows, camera, models, jitter,
sequence and history validity. The history written by step N is the history read
by step N+1 unless the trace records a reset. The probe does not create a separate
motion-vector render attachment: motion is calculated inside the stock TAA shader.
If all inputs match but resolve differs, that internal calculation remains a
further localization boundary.

`--dump-serial N` retains raw planes only for N, compressing them after the process
exits. Logs and per-step hashes remain available for the whole sequence. Keep
all differing resources on the first differing step; a lexically first resource
name does not establish causal order within that step.

## Running through the queue

Install a separate immutable queue release. Its `inputs/temporal-replay.json`
provides full `baseline` and `candidate` commit IDs, absolute `baseline_package`,
`candidate_package`, `dxc`, `assignments`, `work` and `evidence` paths. These are
machine inputs, not source defaults. Set `build_only` for the first compilation.
An explicit `resume` reuses the owned targets; `rebuild` first verifies the old
source proof and preserves the previous executable and proof. No shared cache is
removed. Submit the `graphics-temporal-capture` route to the GPU queue.

The underlying CLI is `scripts/queue/temporal_replay/run.py --help`. Heavy builds
and GPU executions belong in the shared queue. Before building, reserve sufficient
space on the isolated work volume. The default resource check requires 16 GiB
free for the two Release builds; it is not a performance threshold.

Missing, duplicate or inconsistent evidence is an error. Any failed exact
comparison remains a failed criterion and produces a nonzero exit after retaining
the comparison report. Diagnose the first differing step before deciding whether
a change caused it. If the candidate includes another pending change, isolate that
change or explicitly retain the attribution limitation. No tolerance is inferred
from the size or visibility of an error.

## Opt-in rigid-object history fixture

The separate `graphics-temporal-occlusion` route uses box ID `9001`, an opaque
screen and a floor. Its 64-step root trajectory moves left, fully behind the
screen, right, then back behind it. The camera is fixed. This is a 640x360
correctness fixture, not skeletal animation, GameHost gameplay or performance.
AO is disabled identically on both sides to isolate this history control from
known AO variation. The original Fox inputs and eleven checkpoints are unchanged.

Each render path has four persistent sequences: temporal with/without the selected
object, and fresh spatial with/without it. Removing only that object preserves the
other IDs and conditions. A projected rectangle bounds the fresh counterfactual
difference. Visible phases must contribute pixels; the fully hidden phase must
have zero fresh footprint. Accepted root matrices and renderer-received matrices
establish movement independently of the camera.

Differences in previously occupied pixels outside the current fresh footprint
are diagnostic trace metrics, not an automatic ghost defect or new tolerance.
Strict D/B equality uses the same path, sequence and step. Fresh/spatial and
temporal have different histories/jitter and are not one equality criterion.
Step 48 bypasses TAA through the existing graph; actual state must report fresh
on step 49 and reuse afterwards.

Install `inputs/temporal-occlusion.json` with `baseline`, `candidate`, `work`,
`dxc`, per-side `targets` (`D`/`B`) and agreed `minimum_free_bytes`. Paths and
revisions are explicit machine inputs. Preserve sources, EXE, every PNG, accepted
matrices, physical adapter, actual culling work, scoped history events and hashes.
Compilation or applicability failures remain open checks.

Resume with a reused candidate requires the original external proof path and exact proof bytes, source tree, executable and package. The local binding records the proof SHA-256 and is not overwritten on resume. Changing either proof path, executable, source or package is rejected before protocol updates. Existing owned temporary files are retained; symlink temporary paths are rejected. Work paths must be absolute before normalization.
