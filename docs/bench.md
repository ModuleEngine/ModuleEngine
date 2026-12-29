# R0.2 native benchmarks

[English](bench.md) | [Русский](ru/bench.md) | [Documentation](README.md)

The methods and limits below govern their stated checks. Historical series numbers retain their exact source revisions and conditions. Player preset headroom is measured uncapped with actual Immediate presentation. A report-correctness check does not establish a new speed baseline. The [roadmap](product-roadmap.md#map) owns acceptance status.

<a id="future-graphics-acceptance"></a>

## Future graphics image acceptance

This procedure applies to newly specified comparisons. It does not relax existing
routes, accepted references, historical decisions or performance thresholds.

Before comparing versions, fix the GPU/driver and executable/shader hashes, input
buffers, tick, camera, simulation/pose state and history-reset sequence. Repeat
each version on those same inputs. Same-version repeatability is strict. Record
baseline instability separately from candidate regression; two observed baseline
outputs are not an exhaustive set of possible outcomes. Missing matching evidence
means incomparable, not success. A changed hash locates a difference; only actual
buffers or decoded images measure its size.

For cross-version color changes, agree and justify small limits **before** the
comparison: maximum absolute change for each channel, changed pixel count and
fraction **on each frame**, and local spatial concentrations. Record approval,
scope, image format, dimensions and relevant sequence. A blanket ±1 over the screen
is not an acceptance rule. A small total fraction cannot excuse a local hole.
Missing geometry, wrong visibility, ghost trails and flicker are separate failures;
color limits cannot approve them. Inspect motion, disocclusion and history resets
in the affected sequence and record these outcomes explicitly. Unchecked temporal
effects stay open, even if selected still frames match.

The CPU-only [frame evidence tool](../scripts/graphics_acceptance.py) compares raw
RGBA8 frames. In `differences`, each baseline capture is compared to the first
candidate. For each version, `repeat_differences` compares the second and later
captures to the first capture of that version, in file order. Each comparison
reports channel maxima, changed pixel count and fraction, the bounding rectangle
and the largest four-connected pixel cluster.
It has no default numerical tolerance and does not detect semantic or temporal
artifacts. The caller supplies recorded context, not a claim that the tool verified
the GPU inputs. Its manifest describes **one matched frame**, with at least two
distinct recorded repeat files per version:

```json
{
  "frame_id": "tick60", "width": 1920, "height": 1080,
  "baseline": ["baseline-repeat1.rgba", "baseline-repeat2.rgba"],
  "candidate": ["candidate-repeat1.rgba", "candidate-repeat2.rgba"],
  "contexts": {
    "baseline": {"stand": "GPU/driver evidence", "tick": 60, "camera": "hash", "state": "hash", "history_reset": "sequence hash", "inputs_sha256": "digest of named input hashes"},
    "candidate": {"stand": "GPU/driver evidence", "tick": 60, "camera": "hash", "state": "hash", "history_reset": "sequence hash", "inputs_sha256": "digest of named input hashes"}
  },
  "input_files": {"baseline": {"replay": "baseline-replay.json"}, "candidate": {"replay": "candidate-replay.json"}},
  "artifact_review": {"visibility": "passed", "ghosting": "passed", "flicker": "passed"}
}
```

```sh
python scripts/graphics_acceptance.py frame.json --output frame-result.json
python -B -m unittest discover -s scripts -p test_graphics_acceptance.py -v
```

Paths are relative to the manifest. Run for every captured frame; aggregate neither
away an outlier nor across different ticks. Optional `limits` requires an `approval`
reference, four `max_channel_delta` integers, `changed_pixels`, `changed_fraction`
and `largest_cluster_pixels`; these are previously approved per-frame bounds,
not proposed defaults. To apply them, also set `risk` to `bounded_color_change` and
`context_sha256` to the SHA-256 of `approval_scope`, encoded by Python
`json.dumps(approval_scope, sort_keys=True).encode()`. This report object contains
`frame_id`, `width`, `height`, fixed `format: RGBA8`,
`layout: top_left_row_major_tightly_packed`, and the shared input `context`.
Changing dimensions, frame identity or format cannot reuse that approval.
The tool supports only that fixed format/layout. The named input files are read and
hashed: `inputs_sha256` is the SHA-256 of their logical-name-to-SHA-256 map encoded
the same way. Include every input relevant to the claim, including recorded play
and reset history. This checks saved bytes, not whether the GPU actually used them.
Each repeat needs its own regular file, including across versions. Hard links
and symbolic links to a previously used capture refer to the same file. File
identity cannot establish that separate copies came from independent renders.
Use a nonnegative integer for the tick and a nonblank string, nonempty array or
nonempty object for each stand, camera, state and reset record. The tool compares
the sorted JSON encodings of both contexts, including value types. In particular,
`true` cannot stand in for `1`. Duplicate JSON keys invalidate the manifest.

Exit 0 means `exact`, or `within_approved_scope` after strict repeats, matching
context and actual input hashes, applicable prior approval and all recorded artifact
checks passed. This is a frame-level outcome; finish with a short reviewer record
under those already approved conditions, without a new user decision. Exit 1 means
not accepted, including missing scope/limits or inspection (`review_required` or
`artifact_review_required`), explicit artifact failure (`artifact_failure`),
instability or exceeded bounds. A changed whole frame is rejected even with wide
declared bounds. Exit 2 means invalid/missing data. Inspect local holes and temporal
risks separately: the tool cannot detect them from a pixel count. No outcome
overrides an existing strict route or accepts an entire sequence on one frame.

Stop once the scoped criteria, repeatability and relevant artifact checks are met:
retain a short conclusion, hashes, raw evidence and its scope, then finish acceptance.
If a bound or assumption fails, retain the failure and investigate only the affected
risk. Do not repeatedly extend unrelated series or replace uncertain evidence with
success. This image check does not replace separate clean-window performance checks.

Run from a full source checkout with Python 3.9+, the native Rust toolchain,
DXC, and an interactive 1920×1080-capable desktop with a Vulkan 1.3 adapter
supported by the [Player presentation bridge](player.md). On Windows,
`python` must resolve to an installed interpreter. Use `python3` on Linux
when that is the system command.

```sh
python scripts/bench.py
```

Leave the benchmark window unobstructed and idle. Pause other GPU workloads
and Cargo builds for the series. Keep driver, power profile, display mode, and
monitor fixed. Use `--diagnostic` if competing work is known to be running.
S5 needs about 14 GB of available system memory on a 64-bit build, and the
renderer probes its actual Vulkan buffer and heap limits before expansion.
Allow space for the normal Release build and roughly 40 MB of evidence per
series, including the executable. The scene generator uses memory for dense
geometry and does not generate large source files.

## Fixture inputs

| Scene | Input and verified load |
| --- | --- |
| S1 | Existing Crate Garden source template and level-one Play action with a fresh profile. The native Player report must show Playing at physical 1920×1080. |
| S2 | Existing Two Arenas source template with the game controller and ordinary idle input. The native Player report must show Playing, 20 living enemies, and physical 1920×1080. |
| S3 | 11,000 draw items, of which 1,000 move at fixed 60 Hz fixture time. The loader checks 200 distinct mesh payloads, 500 distinct 8×8 textures, and 2,000 Core ECS entities with eight dynamic components each. The entities correspond to a subset of the render scene, and all moving items are in that subset. Each tick queries the eight columns and updates motion data and transforms. The benchmark then extracts those transforms into its neutral scene. |
| S4 | The Khronos Sponza interior (262,267 triangles, 103 primitives) plus the two pinned Khronos models, loaded through the stock glTF importer. The view looks west along the nave from inside its east end. The scene inventory contains all 256 point-light records and the directional sun used by the current Forward shader. Legacy Forward draws the interior and sun. Point-light evaluation needs R5, so the current timing covers the geometry and existing shader only. |
| S5 | Forty indexed patches with a combined 20,000,000 original triangles and 10,040,040 vertices before expansion. The legacy renderer writes a 4.32 GB expanded vertex stream per frame and requests one 8.64 GB host-visible Vulkan buffer. An allocation or memory-headroom limit retains the loaded counts and reason in JSON. |

S3–S5 compile from [fixed Rust fixtures](../crates/editor/src/bench/fixtures.rs)
with no random inputs. The app checks submitted triangle and object counts on every
completed frame. S4's `Avocado.glb` and `BoxVertexColors.glb` are unmodified
CC0-1.0 models from [Khronos glTF Sample Assets at e124e8d](https://github.com/KhronosGroup/glTF-Sample-Assets/tree/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models).
The [model files and license notices](../examples/bench/khronos/) are about
8.1 MB together. The current static importer applies base color and does not
import vertex colors or every PBR channel.

Sponza is not redistributed: its model files are under the
[CRYENGINE Limited License Agreement](https://github.com/KhronosGroup/glTF-Sample-Assets/blob/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models/Sponza/LICENSE.md).
[`examples/bench/sponza/manifest.json`](../examples/bench/sponza/manifest.json)
pins all 71 files (about 53 MB) by SHA-256 at the same Khronos commit.
`scripts/bench.py` downloads missing files into the Git-ignored
`.tools/bench-assets/sponza/`, and the fixture checks every hash again before
loading. The S4 fixture preserves the opaque leaves, chains and plant used for
the original baseline. It draws them from a derived `Sponza.bench.gltf`
beside the download. S4 uses original base-color dimensions on the
[indexed path](hardware-tiers.md#r22-materials). On the compatibility path
the fixture box-filters them to at most 256 px per edge to fit the atlas.
Geometry is unchanged. `cargo test -p module-engine-editor --features bench bench::`
checks the S3–S5 fixture contracts without a GPU; the S4 test skips with a
message when Sponza has not been downloaded.

<a id="mf-animation-load"></a>

## MF-0.3 animated S2

Submit the Windows `render` route for a committed snapshot and use the `mf-animation-load` step. The Release Editor loads Two Arenas with twenty enemy rigs from the pinned [Khronos Fox](../assets/models/Fox-LICENSE.md) fixture. The idle player has 5000 health to sustain the workload. Each run warms 150 frames and measures 240. A frame advances one 60 Hz tick and renders 960 × 540 offscreen. The check records the inputs, adapter, frame and enrichment times, full snapshot renders and renderer upload counters.

Only the test GameHost's external service output is disabled before the first tick. Match the audio output conditions on both sides of a timing comparison.

Compare three runs on the original path against three on the candidate with `python scripts/compare_animation_load.py <baseline-load.json> <candidate-load.json>`. Match the fixture, adapter and frame schedule. Use the median of each run and the median across runs. Frame-time spread between run medians must be at most 5% in each series. The allowed increase is the larger of 5% and twice the baseline spread. Retained upload bytes sum mesh, instance and material-row uploads on the retained branch. Separate counters also report those values for expanded frames where supported.

The MF-3b.1 probe reuses this fixture and separates fixed-tick JSON access
from presentation. Its receipt records the timing calibration and the case
with deterministic combat input. [MF-3b.1 measurements](evidence/mf-3b.1/README.md)

### MF-3.5 paired animation load

Submit `mf35-animation-load` through the Windows queue from the measurement
commit and the candidate. The Release route uses the same pinned Fox scenes
with 20 and 50 live enemies. It retains the original offscreen schedule and
measures three native Player-window runs per size separately. The native runs
require Immediate, uncapped presentation and new game frames drawn to the
window while simulation advances. The test audio service runs with zero master
gain. Both sides use the same profiling settings.

Keep `build.json`, `load.json`, `native-frame-report.json` and the fixed-time
offscreen PNGs. Compare frame intervals only within the same route. Report CPU
extraction, recording and submission separately from the GPU graph and from
the interval between distinct game frames at `queue_present`. The CPU
microbenchmark compares the batched content path with separately sampling the
same clip for each object and checks the resulting drawables. It excludes
rendering and simulation.

<a id="r22-material-checks"></a>

## R2.2 material checks

Build the Editor with `cargo build --release --features bench -p module-engine-editor`.
Run it with the following options, supplying a new output directory for each.
These commands use the stock Vulkan renderer with explicit PNG readback.

- `--bench-scene R2-textures <output>` renders a grid of 1,000 unique 16×16
  source images. It checks every tile center against a linear material color
  control and records image, upload and pixel counts in `materials.json`.
- `--bench-scene S4-floor <output>` captures a 32-frame floor-level camera
  path on S4. `--bench-scene S4-floor-atlas <other-output>` replays that path
  using the original 256 px atlas fixture and the original Custom HLSL
  material ABI. Both directories contain the exact camera parameters and PNGs.

The [S4 baseline for R2.5](evidence/r25-s4/README.md) records the Forward and
Deferred images and the corresponding graph image memory measured at 1080p.

<a id="gpu-binding-evidence"></a>

The Player example `gpu_presentation_check` compares two in-flight material
versions with their individual reference pixels. The second submission reuses
the unchanged texture. The resident scene check uses the renderer's packed
vertex stride and requires exact byte counts for the changed mesh, indices,
instance and material row.

`gpu-transfer-evidence` runs this check offscreen with Vulkan. The report
separates the producer's frame and readback deltas from the explicit pixel
capture. A new image must advance the bridge and display binding counts once.
Submitting the same image again must keep both counts stable. A weak reference
to a particular GPU image verifies retention while the pane is live and
release after descriptor collection. This does not time an OS display event
or measure a separate consumer copy queue.

**0.x report and source change.** `GpuPresentationCounters` exposes only
`gpu_presentations`, the number of successful native texture bindings.
`GpuRetirementReport` exposes only `producer` on Vulkan and is empty without
it. Stop reading the old default counters for transfer bytes, skips, pending
copies and top-level job totals. In archived reports those zeros have no
measurement behind them. Use the renderer's counters, explicit captures and
producer completion records for their respective scopes. Treat other fields
as unavailable. The Editor scene benchmark requires all its submissions to
complete, an empty producer queue and one binding per completed frame.

<a id="r25-checks"></a>

## R2.5 S4 comparison

Run both stock graphs using the [published 1080p capture conditions](evidence/r25-s4/README.md).
The decoded RGBA8 comparison uses the recorded Forward frame 000 and Deferred
frame 031. `image_quality_check --compare` writes the changed pixel count and
maximum channel delta to a new JSON report. The comparison on the reference
adapter requires exact pixels.

```text
cargo run --locked --release -p module-engine-vulkan --example image_quality_check -- --compare docs/evidence/r25-s4/forward-000.png <forward-capture>/frame-000.png <new-forward-report.json>
cargo run --locked --release -p module-engine-vulkan --example image_quality_check -- --compare docs/evidence/r25-s4/deferred-031.png <deferred-capture>/frame-031.png <new-deferred-report.json>
python -B scripts/s4_graph_memory.py <forward-capture>/graph-memory.json --reference docs/evidence/r25-s4/forward-memory.json --minimum-reduction 30
python -B scripts/s4_graph_memory.py <deferred-capture>/graph-memory.json --reference docs/evidence/r25-s4/deferred-memory.json --minimum-reduction 30
```

The memory check requires the same named images and formats. It unions
their bound ranges within the completed slot, including hardware depth and
the encoded output. Keep the capture manifests, raw ranges, image reports,
validation logs and executable hashes. `asynchronous_compute` in each
candidate range report records the route actually used. Repeat with
`MODULE_ENGINE_GRAPH_COMPUTE=graphics` for the single-queue control.
The [R2.5 receipt](evidence/r25-s4/receipt.md) records the verified results.

<a id="r23-scene-checks"></a>

## R2.3 scene uploads and timing

Use a Release Editor built with `bench`. Run native S3 with 11,000 drawables
and 1,000 moving instances, then repeat in a new output directory with
`MODULE_ENGINE_BENCHMARK_S3_STATIC=1` to hold every model fixed. Use the same
viewport, profiling and vsync configuration as the baseline and keep other
GPU work out of the measurement. Native runs should admit two tickets and
transfer no CPU pixel bytes. An optimized build with the Vulkan package's
debug assertions and the Khronos layer verifies synchronization separately
from performance runs.

`first_completed_frame_work` and every sample record bytes for vertices,
mesh indices, instances, material rows, draw commands, texture images and
the atlas. The moving series should write only changed instance rows in
steady state. The fixed series should write zero scene bytes after the first
submission. The counters exclude on-device copies for mesh pool growth.

`cpu_scene_frame_ms` measures construction and application of the standalone
scene delta plus the CPU elapsed time for the successful `render_scene_presented`
call, through queue submission. The per-submission work reports renderer
preparation, command recording, queue submit, and any blocking diagnostic
GPU wait. The native producer polls asynchronously. Its observed ticket
latency and the window-observed interval are separate measurements.
`cpu_fixture_frame_ms` also includes the Core ECS fixture tick and
standalone transform extraction. The roadmap's **S3 CPU frame** uses this
full measured boundary. The S3 report also breaks down the same ECS tick
into its eight-column query and motion writes. The render-call boundary is the one
reported in the baseline `cpu_submit_ms`. The benchmark emits its own deltas,
so the [GameHost acceptance fixture](shared-game-host.md#r16-scene-updates)
separately checks the production path and its upload counters.

Run `--bench-scene R23-structure <new output folder>` for the offscreen
structural comparison. It applies one insertion, removal or triangle-count
change at the start, middle and end of scenes with 1,000 and 11,000
drawables. Each case warms both mesh/material states, records 24 edit
samples with an unchanged control, and checks exact RGBA and render stats
against the expanded snapshot. Compare delta application, Vulkan
preparation, recording and queue submit as CPU work. Diagnostic GPU wait
is recorded separately. The benchmark does not exercise ECS changes or
the native window.

<a id="r24-culling-checks"></a>

## R2.4 culling checks

Build the Editor with `cargo build --release --features bench -p module-engine-editor`.
Use a new output folder for each run.

- `--bench-scene R24-visibility <output>` checks Forward and Deferred at
  641×361 with 8, 257 and 4,099 drawables. It compares both GPU culling modes
  with the R2.3 retained renderer using exact RGBA and render stats. The
  fixture covers an offscreen object, partial visibility at the frame edge,
  equal-depth order after insertion into a fragmented draw list, and an
  occluded target revealed by both camera orbit and an occluder edit. It
  saves paired PNGs and per-frame counters, including an offscreen
  reference comparison for one 1080p S3-100k frame.
- `--bench-scene S3-100k <output>` runs the native S3 workload at 1920×1080
  with 100,000 unique positions at the original grid spacing. The camera
  backs out by `sqrt(100000 / 11000)` to frame the larger field. The
  original 11,000 items, 1,000 moving entities, 2,000 ECS entities, 200 meshes
  and 500 distinct textures are retained.
  `--bench-scene S3 <output>` keeps the original 11,000-item workload.

S3 and S3-100k report the requested mode. Set
`MODULE_ENGINE_BENCHMARK_S3_CULLING` to `hiz` (default), `frustum`, or
`off` (R2.3 submission) to select the control. `culling_mode` in each
sample reports the actual path. `scene_draw_calls` and `occluder_draw_calls`
count Vulkan commands. `culling_stats` gives the number of frustum
candidates, seed commands and compacted scene commands. The stats field
`visible_objects` counts objects owning final pixels in a detailed readback.
`culling_input_write_bytes` counts CPU writes for the mesh bounds and the
ordered run table. The one-time corner index upload is included in
`mesh_index_write_bytes`.

Measure on the [reference GPU](hardware-tiers.md#reference-gpu) with
`MODULE_ENGINE_GUI_VSYNC=off` and record `effective_present_mode`. Native S3
reports 30 warmup frames and 240 measured frames plus the CPU and producer
timings. Evaluate the 60 FPS requirement from the window-observed mean
interval and report its p95. For GPU timings, set
`MODULE_ENGINE_BENCHMARK_PROFILING=on`. The internal `Scene culling` sample
includes the seed, pyramid and compaction. Run validation with the Khronos
layer and synchronization validation in a separate session.

The [R2.4 receipt](evidence/r24/README.md) records the historical pass on the
mean interval. S3-100k averaged 1.764 ms with Hi-Z and 1.733 ms with culling
off. Each Hi-Z run had one interval over 1000/60 ms (20.6348, 20.8540 and
20.6695 ms). On the occlusion fixture, the current-frame depth seed reduced
the indirect list from 2,052 to 4 with exact reference pixels. That fixture
has no on/off pair of frame-time measurements.

For a **new** 60 FPS gate, any interval above 1000/60 ms fails unless the
criterion states an allowance before measurement, with a maximum count or
rate and a worst-interval limit. Report the count and worst interval along
with the mean and p95. The original R2.4 mean-based verdict still applies to
the historical runs.

## Measurement and repeatability

The Editor scenario registry supplies the names shown by `--bench-scene`
and dispatches the existing fixtures and controls. Native Editor and Player
read status, opponent count and health through the active game's registered
diagnostic keys. Games can omit fields they do not publish. The legacy Player
reference workload flag still requires the ARPG game's declared twenty-opponent
load, Playing status and the existing rendering checks.

The R5.2, R5.3 and R5.5 controls read the adapter name substring from
[`examples/bench/reference-gpu.json`](../examples/bench/reference-gpu.json).
The file sets the expected adapter and leaves device selection to Vulkan.
Reports retain `adapter` for the selected device and add `reference_adapter`
for the expected name. Each control also checks its original renderer capability.

The launcher builds the Editor once in Release with the source-only `bench`
feature. It records the source inventory and compilers, copies the built binary
into the series directory, and runs one unscored S1–S5 pass to prewarm shader
and Custom caches. It then runs three sequential S1–S5 passes in fresh
processes with identical inputs and fresh game profiles. Each process discards
30 warmup frames and measures 240 frames, except S5, which discards five and
measures 30. No authored project or installed Editor or Player is used.

| Scene | Per-run arithmetic means compared |
| --- | --- |
| S1 | Native Player UI-observed unique-frame interval |
| S2 | Native Player UI-observed unique-frame interval and reported GameHost step time |
| S3 | Window-observed frame interval, CPU render/submission time, and Core ECS fixture tick |
| S4, S5 | Window-observed frame interval and CPU render/submission time |

S3–S5 exercise the current Vulkan graph, GPU completion and the Player's
native GPU texture bridge in a real window. S3 can pipeline two producer
requests on [R2.1-capable devices](hardware-tiers.md#r21-device). S4 and S5
use one request at a time. The window thread observes at most one completion
per UI callback and refills available requests in that callback. The timing
includes window scheduling. S3 records the producer slot count, observed
maximum pending tickets and allocator totals in the raw scene report.
The launcher requests `MODULE_ENGINE_GUI_VSYNC=off` for every scene.
The native Vulkan shell can fall back to display pacing when an unsynchronized mode is unavailable.
`--vsync` explicitly requests the display-paced mode. Each scene records the
request separately from `effective_present_mode`, the concrete mode selected by
the native Vulkan shell when configuring the benchmark window. If the selection is unavailable
or changes during the run, the effective mode is null and the report gives a
reason. This reports swapchain configuration. It does not measure compositor
behavior, scanout, or time spent waiting for presentation. `comparison.json` also lists
FPS derived from each run's mean frame interval. The per-scene S1/S2 reports
include the Player's render time and the existing cadence observed from its
normal worker. Cadence measures application observations. The CPU submit
interval includes vertex expansion and recording.
S2 step time is the existing UI-weighted step metric. Atlases and vertex-buffer
writes are reported separately, as are actual Vulkan draw commands. Peak working
set is the OS high-water mark observed while the process was alive.

For each declared mean, calculate
`100 × (maximum − minimum) / arithmetic mean of the three run means`.
The limit is inclusive at 5%. p95 uses nearest rank and is reported separately.
A measurement error, missing mean, incompatible fixture or adapter, change of
sources or binary, or diagnostic run prevents a pass. The S1/S2 60 FPS targets
and S1's 1 GiB working-set target are recorded independently. Reference-image
difference and meshlet counts remain null with reasons when unavailable.

Each invocation creates a unique `outputs/bench/<local date>/<series>/` with
`manifest.json`, per-scene JSON and logs, three `run.json` files,
`comparison.json`, and NVIDIA GPU telemetry when `nvidia-smi` is available.
The manifest declares the conditions before measurement. `source.json`
binds tracked and untracked source files, including fixture assets, to HEAD.
The binary hash and each run's input inventory are retained. An unsuccessful
series exits nonzero and its reports remain available. If conditions change,
start a new complete series. R0.3–R0.6 have separate acceptance criteria.
`python scripts/bench.py --once` runs one diagnostic S1–S5 pass with per-scene
warmup and returns success when all scenes complete. It does not evaluate the
three-run repeatability gate.

<a id="not-worse"></a>

## Not worse than the baseline

Every later acceptance criterion that says "not worse than R0.6" (or than
any other baseline) is decided by this rule, and `scripts/bench.py --compare`
applies it and returns the verdict. Archived numbers are not reused: drivers,
Windows and background load drift, so the baseline commit is rebuilt and
measured again in the same session as the candidate. The R0.6 baseline
commit is the source revision recorded in the
[R0.6 report](product-roadmap.md#rebuild-r0).

```sh
python scripts/bench.py --no-profiling --compare <baseline commit>
python scripts/bench.py --no-profiling --compare <baseline commit> --scenes S2,S3
```

1. **Paired session.** Both sides are built in Release from their own
   sources: the baseline in a temporary Git worktree, the candidate from the
   current checkout including uncommitted changes, or from `--candidate <commit>`.
   Each side has a separate Cargo target directory inside its series build
   directory. The launcher only accepts the Editor artifact from that side's target.
   After one unscored prewarm pass per side, full passes alternate baseline,
   candidate, baseline, … until each side has five (`--rounds`, at least 3).
   Machine drift then affects both sides equally.
2. **Median verdict.** Each metric is reduced to one value per run. The verdict
   compares the median of the candidate's runs with the median of the
   baseline's runs: `change = 100 × (candidate − baseline) / baseline`.
   Positive means slower or larger.
3. **Per-metric tolerance from measured noise.**
   `tolerance = max(floor, 2 × spread)`, where `spread = 100 × (max − min) /
   median` of the baseline's runs in this session. The floor is 5 % for
   timings and 1 % for peak working set, so memory is compared almost
   strictly. A change above `+tolerance` is **worse**, below `−tolerance` is
   **better**. A positive change above the existing floor but within the noise
   tolerance is **inconclusive**. Otherwise the verdict is **same**. The noise
   tolerance remains recorded in full. An inconclusive blocking metric prevents
   automatic acceptance without asserting a regression. A tracked metric keeps
   its diagnostic role.
4. **One automatic rerun on the border.** If a blocking metric's change is
   within 25 % of its tolerance on either side of the line
   (`|change − tolerance| ≤ 0.25 × tolerance`), the affected scenes are
   measured once more, starting with the candidate. The verdict is then taken
   from both sessions together, with no further reruns.

| Metric | Role |
| --- | --- |
| Mean and p95 of each declared metric (see the table above: frame interval, S2 GameHost step, CPU submit, S3 ECS tick) | Blocking |
| Peak working set of each scene process | Blocking, 1 % floor |
| p99 of each declared metric | Tracked: reported, never blocks. S2 step time has no raw samples, so its p99 is reported as missing. |

A scene passes when every run on both sides completed, every run reports
its vsync request, frame profiling setting and a known effective present mode,
the scene signature (adapter, driver, present mode, profiling, resolution,
workload counts) and fixture inventory match across all runs, and no blocking
metric is worse, inconclusive or missing. A null present mode means the mode was unknown or
changed during that run, so the scene is incomparable even when both sides
report it. A changed fixture is not comparable: record a new baseline instead.
The series passes, and the command exits 0, only when every requested scene
passes and neither side's sources or binary changed during the series. A
rejected comparison exits 1, an error 2. A comparison of a commit against
itself (A/A) shows the machine's current noise.

**25 November 2026 — keep the current tolerance (RV-D.4).** For each blocking
metric, we recalculated the cutoff as `max(floor, 2 × 1.4826 × relative MAD)`.
Relative MAD is the median absolute deviation from the baseline median divided
by that median, expressed as a percentage. The scale factor estimates standard
deviation under normal noise. The input was six comparable Windows series from
22–23 November, including one A/A rerun with ten runs on each side. The MAD
cutoff was tighter for 38 of 58 comparisons. For the five-run series it was
tighter for 24 of 37 comparisons and changed none of their worse/pass decisions.

Two metrics crossed the cutoff across all series. One three-run S3 series moved
from `same` to `worse` for mean ECS tick (+5.28%, 11.47% range cutoff and 5.00%
MAD cutoff). The ten-run A/A series for `077371c464d2c124288c858e10950f212a76c93e`
also moved to `worse` for peak working set (+4.19%, 17.97% range cutoff and 1.00%
MAD cutoff). That A/A run had two working-set bands on the same code. This is
evidence of a false regression signal under the proposed cutoff, so the present
rule and borderline rerun stay in force. The [recorded samples and calculation](evidence/rv-d-bench.json)
identify each input report, its hash, the measured arrays and the excluded runs.

**15 December 2026 — uncertain comparisons (stabilization item 12).** The owner
approved `inconclusive` using the existing 5% timing and 1% memory floors.
The range formula, worse/better cutoffs and single borderline rerun remain in
force. This clarification applies to new comparisons. Archived arrays and
published decisions retain their original interpretation. In particular, noisy
A/A runs can be inconclusive when the positive median shift exceeds the floor.
This outcome calls for adequate evidence before acceptance and does not identify
a product regression. The same rule feeds the window, CPU, startup and typed
column comparators through `judge_metric`; blocking consumers accept only
`same` and `better` (the CPU A/A route accepts only `same`). A non-passing
comparison retains its arrays and verdicts and exits 1.

**Declared presentation change.** When the presentation path itself is the
change under test (R2.6: the R0.6 WGPU path against the direct Vulkan
swapchain), declare each field that may differ between the sides:
`--declare-change gui_graphics.backend` (also `gui_graphics.renderer`,
`gui_graphics.requested_renderer`, `gui_graphics.requested_gpu_backend`; the
option repeats). Only these fields can be declared. A declared field must be
reported (non-null) in every run on both sides and identical across all runs of one side, both values are written to
`compare.json` and `compare.md`, and every other field stays strict: a
different adapter, resolution, workload or effective present mode is still
incomparable. Without the option the comparison is fully strict.

Use the following pair for R2.6. The blocking frame interval remains
UI-observed. The candidate's `window_swapchain` report includes the measured
calls and intervals on the actual window surface.

For the R0.6 pair, extract the two exact source documents from the
[R2.6 fixture archive](evidence/r26-player/r06-game-fixtures.zip). It contains
`S1.json` and `S2.json`. Set `MODULE_ENGINE_BENCHMARK_R06_GAME_FIXTURES` to
their absolute directory before invoking the command below.
The old executable generates those documents itself. The candidate checks the
input bytes against the R0.6 digests, attaches its current profile and SDK pins
in memory, and requires the resulting bytes to match its stock scene document.
It records the input and accepted host hashes in `r06-game-fixture.json`.
Both sides report the same full input hash in `fixture.json`, and the normal
signature and timing checks still apply. A difference in the scene, schedule, or
document-owned shader or Custom source fails the replay before the window opens.

| Input | R0.6 document SHA-256 |
| --- | --- |
| S1 | `71d44139df5d3c7eb42e5b1974bec80b37d4e3b496d0e9da77135d7c98ad73c8` |
| S2 | `cd71b49d91a25c174016e47b17ce09d0f00aebba26ea527d03ce1e8ee1a77439` |

```sh
python -m zipfile -e docs/evidence/r26-player/r06-game-fixtures.zip work/r06-game-fixtures
python scripts/bench.py --no-profiling --compare 731661c47e181847450e00480e60c0645abd4753 --scenes S1,S2 --declare-change gui_graphics.backend --declare-change gui_graphics.renderer --declare-change gui_graphics.requested_renderer --declare-change gui_graphics.requested_gpu_backend
```

[Measured R2.6 result](evidence/r26-player/README.md).

The series directory `outputs/bench/<date>/<time>-compare/` contains both
build logs and binaries, `compare-manifest.json` with the commits and rule,
per-run scene JSON in `session-1/` (and `session-2/` after a rerun),
`compare.json` with every value and verdict, and `compare.md` with the table
that is also printed. A full S1–S5 comparison runs 12 passes and takes much
longer than the repeatability series; limit `--scenes` to what the criterion
names when appropriate.

<a id="editor-first-frame"></a>

### First visible Editor frame (R3.5)

Use [the paired Windows startup benchmark](../scripts/bench_editor_start.py)
with Release executables built from the candidate and the R0.6 source
`731661c47e181847450e00480e60c0645abd4753`. Use `bench` on R0.6 and
`bench,verification` on the current sources to enable isolated personal
settings. Retain the build commands, feature
sets, source revisions and binary hashes. Use each binary's own Full source
directory and the same disposable project with its scene files. Run on one
unlocked 100% DPI desktop with room for the default 1580×940 client.

```powershell
python scripts/bench_editor_start.py `
  --baseline-editor $baselineEditor --baseline-root $baselineSources `
  --candidate-editor $candidateEditor --candidate-root $candidateSources `
  --project $isolatedProject --out outputs/bench/editor-start
```

Each sample starts just before launching the ordinary Editor process. The
probe raises only its own root window without activating it and samples the
desktop until the client displays the File, Edit, Tools and Windows menu
labels. It retains the first matching toolbar image, the interval from the
last negative observation to the first positive observation, and the actual
graphics backend and adapter. The Editor's UI capture route takes a later
snapshot and closes the process normally. This later readback is outside
the timed interval. A launch without a valid readback or a clean shutdown
invalidates the series. Keep the desktop unobstructed and avoid input.

After one unscored launch per side, the probe alternates five fresh processes
per side and submits the first positive observations to the timing rule above,
including its single borderline repeat. The report verifies the common
adapter, monitor, DPI and client size, along with unchanged fixture and
binary bytes. It measures the first Editor UI on a prewarmed desktop, before
Scene or Game needs to finish loading. It provides no cold-cache or physical
scanout result. The R0.6 S1–S5 report has no startup number.

<a id="vulkan-validation"></a>

## Debug Vulkan validation (R0.5)

A debug build requests `VK_LAYER_KHRONOS_validation` when the loader exposes
it. The startup log reports layer and debug-utils availability. Debug utils
names the producer device, queue, commands, pipelines, and frame resources.
Keep stderr through process exit to capture validation messages and per-instance
counts. The S1 command exits with an error if a validation error was recorded,
including during retirement. Use this run for functional diagnostics.

```powershell
cargo build --offline --locked -p module-engine-editor --features bench
$env:VK_LAYER_PATH = 'C:\path\to\explicit-layer-manifests'
.\target\debug\module-engine-editor.exe --bench-scene S1 outputs/s1-debug
```

<a id="frame-timings"></a>

## Frame timings (R0.3)

In the Editor's **Game** area, enable **Frame timings** to see the CPU and
GPU timings for the most recently displayed frame. Timing is off by default.
The switch belongs to the editor session and does not change project data.
The panel scrolls when the pass list exceeds the available height.
[See the native Game capture on Windows](media/game-frame-timings-r03.png).

Vulkan records a timestamp pair around each graph pass and around the graph
as a whole. Pass times include that pass's resource transitions and scheduled
resource operations. A bypass row measures its copy route. Pipeline overlap
can make pass intervals overlap. Atlas upload and output transfer commands
are recorded outside the graph markers. Window presentation is outside the
producer command buffer. The renderer reads the query results after completion
of the same frame, without waiting on the queries.
An unsupported queue or unavailable result carries a reason instead of a
numeric sample. Software rendering can still report the host CPU intervals.

The CPU tick row sums the time of fixed ticks committed since the previous
admitted render request. A rejected or busy request leaves that time queued.
Frames without a new tick have no tick sample. Extraction covers
preparing the render-scene input, including interpolation and content
enrichment as applicable. Command recording starts after geometry preparation
and uploads to mapped memory. Queue submission covers the CPU call to Vulkan.
S3 supplies its own fixture tick and extraction. S4/S5 render static inputs
and have no gameplay tick or per-frame extraction sample.

The benchmark launcher enables capture for all five scenes by default.
`--no-profiling` disables the added CPU spans and GPU timestamp queries. The
manifest and every scene record the setting in `frame_profiling`. In the raw JSON,
S1/S2 associate `timings` with observed `presentation_samples`; S3–S5 store it
in `samples`. Per-scene summaries expose sample counts and timings under
`metrics.profiling`, including `gpu_graph_ms`, `gpu_pass_ms` and unavailable
reasons. The R0.2 gate still uses the metrics declared above. The
[accepted R0.2 series](archive/bench-r02-20261121.md) predates this instrumentation.
Use `--no-profiling` for the R0.6 baseline when comparing against R0.2, and
record the profiling setting and effective present modes in the R0.6 report.

<a id="mf06-vulkan-baseline"></a>

## MF-0.6 evidence for MF-5.9

| Accepted record | Reuse |
| --- | --- |
| [Short P0, PR #87](https://github.com/ModuleEngine/ModuleEngine/pull/87), queue 124 at `ae12a8d71c4ac315c751e0c76738dc337bcc70dd` | The held-tick cube and Wave / Right arm at tick 3 (0.05 s) supply the 960×540 Game/Player pixel references. Both PNG pairs had equal SHA-256. The receipt stores the original projects, pinned assets, camera, tolerance and three series of 30 wall-clock samples per scene. The run medians were 5.700–5.707 ms and 5.767–5.877 ms. |
| [R0.6 S1–S5](archive/bench-r06-20261122.md), `731661c47e181847450e00480e60c0645abd4753` | Preserve the five fixture definitions and the 15-run reference (largest declared spread 2.39%). [R2.5](evidence/r25-s4/README.md) adds S4 Forward/Deferred pixel and allocation references. [R8.1](r81-s5-meshlets.md#r81-result) adds a separate S5 meshlet comparison. Those graphics paths and measurement conditions have their own recorded baselines. |
| [MF-0.3 animated S2](https://github.com/ModuleEngine/ModuleEngine/pull/88) | Queue 143 used the same twenty pinned Fox rigs, one 60 Hz tick per 960×540 offscreen frame and 150 warmup / 240 measured frames. Frame medians were 9.494 → 9.291 ms with 3.98% → 1.89% run spread. [MF-3b](evidence/mf-3b.5/README.md) adds the matched S2/S3 window and CPU results on its own revisions. |
| [MF-0.2 boundary](verification.md#mf-02-baseline), queue 311 | JSON and typed native counter runs execute equivalent work at 8, 64 and 512 nodes. They quantify executor data transfer at the measured revision. |

MF-5.9 changes the CPU work of preparing and recording Vulkan frames.
The accepted P0 and R2.5 frames serve as image references. The R0.6, animation
and executor timings describe their original implementations. This series
repeats only S4 and the related Vulkan probes because the accepted reports
lack matching warm `RendererPerformance` samples on the current render path.
The original [R5.2](https://github.com/ModuleEngine/ModuleEngine/pull/80) and
[R5.3](https://github.com/ModuleEngine/ModuleEngine/pull/81) reports supply the
same lighting and shadow workloads and pass budgets.

Submit `mf06-renderer-baseline` in the [Windows GPU queue](local-queue.md).
It builds `module-engine-editor` (`bench`) and `module-engine-vulkan`
(`bench`, example `gpu_benchmark`) with `cargo build --offline --locked
--release --target x86_64-pc-windows-msvc`. The runner validates all Sponza
inputs with the [pinned manifest](../examples/bench/sponza/manifest.json).
For each of three rounds it starts a fresh process per workload, in order:

- `ModuleEngine.exe --bench-scene S4 <round>/s4` uses the stock Forward path
  at 1920×1080 on a visible native window. It requests vsync off, records the
  actual present mode and enables frame profiling. It warms 30 frames and
  measures 240 with one producer request in flight and zero CPU pixel readback.
- `ModuleEngine.exe --bench-scene R52-lighting <round>/r52` runs the stock
  Forward and Deferred lighting cases offscreen, including the 256-point
  case, with 90 warmup and 60 measured frames per mode.
- `ModuleEngine.exe --bench-scene R53-shadows <round>/r53` alternates the
  shadowed and control draws. Each Forward/Deferred cached and redraw case
  uses 90 warmup and 60 measured pairs with the same offscreen camera.
- `gpu_benchmark.exe <round>/gpu-benchmark.json` uses 20 copies of the pinned
  `demo_crystal.glb`, a floor and one moving transform on the stock Forward
  path at 1920×1080. It makes 10 warmup and 120 timed synchronous render and
  readback calls with detailed stats and GPU frame profiling disabled.

The series opens no game audio device. The queue receipt, `scene.json`,
`lighting-report.json`, `shadows-report.json` and `gpu-benchmark.json` retain
the source and executable identities, driver, toolchain, scene parameters and
chronological samples. Queue 316 passed on 6 December 2026 at
`550c3ec3dd37002533ee2a40e215b6eace8007db`, based on accepted main
`33a29fd60d141d525975ddf3c481b55551a3a6ab`. The source digest was
`d25e117048cf4476ad644be4214704e1d72488ec2e0b65b75fd96b62ca93bc85` before
and after. Windows build 26300 used Ryzen 9 3900X (12c/24t), AMD Ryzen
Balanced, RTX 4080 SUPER (NVIDIA 617.42), and rustc 1.99.0 MSVC. All S4
runs used Ash/Vulkan with `Immediate` on a 3440×1440, 144 Hz, 100% display.
The local archive retains both executable hashes, fixture inputs, DXC hash,
original logs and two-second GPU telemetry during the measured series.

| Metric (ms) | Range of run medians | Range of run p95s |
| --- | ---: | ---: |
| S4 window frame interval | 96.757–99.071 | 102.801–104.440 |
| S4 CPU submission | 50.578–52.017 | 57.884–59.156 |
| S4 CPU frame preparation (`FrameWork`) | 47.599–48.988 | 54.678–55.864 |
| S4 GPU graph | 46.555–46.681 | 49.384–49.887 |
| R5.2 Forward, 256 points, render with readback | 3.502–3.586 | 3.825–3.906 |
| R5.2 Deferred, 256 points, render with readback | 2.813–3.224 | 3.102–3.516 |
| R5.3 Forward, cached / redraw, shadowed render with readback | 3.843–4.010 / 4.213–4.497 | 4.138–4.203 / 4.588–4.772 |
| R5.3 Deferred, cached / redraw, shadowed render with readback | 3.020–3.035 / 3.394–3.448 | 3.312–3.434 / 3.665–3.789 |
| Standalone `gpu_benchmark`, render with readback | 2.209–2.303 | 2.352–2.528 |

All R5.2 and R5.3 pixel checks passed. R5.2's GPU budget p95 ranged from
1.280–1.313 ms on Forward and 0.591–0.847 ms on Deferred against the 2 ms
limit. The largest R5.3 shadow-cost p95 was 0.895 ms against 2.5 ms.
The S4 and standalone times describe these two distinct routes on the measured
hardware. Historical window times for R0.6 used a different GUI backend and
profiling setting.

Warm work is the difference between the cumulative
counter after the measured frames and the counter just after warmup.
S4 recorded 164–170 plan hits and 70–76 plan builds over 240 measured
frames. The 256-point R5.2 modes recorded 59 hits and one build per 60
frames. R5.3 recorded 57–59 hits and one to three builds per 60 frames per
renderer. The standalone route recorded 119 hits and one build per 120
frames. Every measured interval recorded zero pipeline creations.
`prepare_ns` covers successful preparation when a plan is built. Include
freshness can trigger a rebuild every 250 ms even with a static graph. A `plan_cache_hits`
increment confirms the plan was reused, and `pipeline_creations` counts actual
creations. Neither counter measures how often a pass key is computed, a
cached plan is cloned or pending frames retain pipeline references. Use direct
source verification of those operations and a fresh matched comparison with
the MF-5.9 candidate under the recorded conditions. [Comparison rule](#not-worse)

<a id="mf59-vulkan-recording"></a>

## MF-5.9 Vulkan frame recording

Windows Pueue 317 measured probe commit `762fdf26ddeb0a4bdd9e52ebf80e89553927483c`
on the accepted MF-0.6 base `3fcfb6349d90ec36a9ccdce083fcd7ce746f7c06`.
The probe used the same pinned S4 fixture, Forward window, physical
RTX 4080 SUPER, `Immediate` presentation, enabled frame profiling and
30 warmup / 240 measured frames as the [MF-0.6 reference](#mf06-vulkan-baseline).
Three fresh processes per mode rotated `off`, `tare` and `timed` through all
three run positions. Tare measures the empty clock boundary at each site
and executes the original operation outside that boundary. All three modes
recorded CPU recording medians in 0.116–0.119 ms. CPU submission medians
were 50.899–50.997, 51.075–51.589 and 50.817–51.025 ms respectively, within
the 50.578–52.017 ms span of the accepted S4 reference.
Window intervals differed between these sessions. The matched candidate
comparison uses one session for both sides.

| Site | Observed work per frame | Adjusted run median range (µs) |
| --- | ---: | ---: |
| Base pipeline key during command recording | 5 calculations | 16.9–17.3 |
| Pipeline-map lookup during command recording | 5 lookups | 0.5–0.7 |
| Base `Plan` copy | 1 copy | 17.05–17.55 |
| Effective-plan transformation call | stock Forward surface check | 0.5 |
| `prepare_for_render`, cache hit / refresh | 58–61 refreshes per 240 frames | 5.1–5.2 / 163.6–168.4 |
| Graph pipeline retention in `ProducerFlight` | 7 retained, 5 distinct pipelines bound | 0.7–0.8 |
| Release of the flight's graph pipeline vector | 7 references | 0.6–0.7 |

The table subtracts each round's tare median from its timed median. The
refresh timer includes dependency inspection and preparation. The copy
timer isolates the deep base-plan clone; the transformation timer is
separate. Retention includes creating the vector, and release includes
dropping it after confirmed GPU completion, outside CPU submission.
The probe covers the Expanded S4 path. The key timer measures the base key
before any resident, culled, atlas or meshlet suffix. Standalone synchronous
render/readback and S4 CPU submission have distinct timing boundaries.

The five keys account for about 15% of command recording. The change reuses
keys built with the prepared plan for an unchanged pass sequence. Scene-derived
passes continue to use their effective shader identity. The base plan copy is
about 0.04% of S4 frame preparation. Retaining and dropping all seven
pipeline references cost about 1.4 µs in total, so the existing
plan copy and GPU resource ownership are retained. The instrumentation commit
is in the stage history. Shipped builds use the normal renderer path.

Run `mf59-renderer-ab` through the [Windows queue](local-queue.md) to rerun
the scoped native tests and five matched rounds. Each round alternates which
revision runs first. Both revisions build the same Release MSVC targets from
their source snapshots and use the same pinned Sponza data and crystal model.
The run retains `comparison.json`, the four executable hashes, raw reports
and matching SHA-256 of 32 fixed S4 images plus the scored lighting and shadow
captures. It records both hashes for any change in the supplementary R5.3
quality captures and verifies every exercised baseline SPIR-V file against
the candidate. S4 window frames remain GPU-resident. The fixed S4 image sequence
uses a separate offscreen readback. An unscored pass on each revision warms
the shader caches, and each process warms its own frames. For timing means
and p95 the queue uses the larger of 5% and twice the baseline run spread
(range divided by median) as the allowed increase. The comparison records
timing and renderer counters with this workload.
[Paired result](https://github.com/ModuleEngine/ModuleEngine/pull/114)

<a id="r52-checks"></a>

## R5.2 S4 lighting check

Submit `r52-lighting` in the [local queue](local-queue.md). The route verifies
the pinned Sponza files, loads the original S4 geometry and camera, and renders
the original mode, a directional-only control, and the same scene with its
256 specified point lights. Each stock Forward and Deferred mode warms up for
90 frames and measures the next 60 frames at 1920×1080 in Release, offscreen, on the
RTX 4080 SUPER. The final scene captures show the point-light contribution
relative to the directional-only control. An untimed frame fills every
cluster with all 256 lights on the CPU. The route requires pixel-for-pixel
agreement with this reference in each render path.

The Deferred budget uses the per-frame sum of cluster dispatch and the
`lighting` compute pass. Forward combines raster work with shading, so its
paired increment subtracts the direction-only geometry pass from the
corresponding lit geometry plus cluster time. The report also retains the
absolute Forward number and raw timestamps, including all 90 warmup frames for
each mode. The route requires a warmed p95 of
at most 2 ms for each reported budget metric. The original scene timing,
culling, postprocessing and the completed GPU graph time remain identifiable
in the report.

<a id="r53-checks"></a>

## R5.3 S4 shadow check

Submit `r53-shadows` through the [local queue](local-queue.md). The benchmark
keeps the original S4 geometry, base camera and 256 points, and adds a spot
light. The sun, the original point with ID 60 and the new spot cast a total
of 11 views. Forward and Deferred record cached and forced-redraw series at
1920×1080 on the RTX 4080 SUPER. Each series alternates the order of
paired shadowed and shadow-disabled frames. The report retains all 90 warmup
pairs followed by 60 measured pairs per series.

The 2.5 ms p95 budget includes the `Shadow atlas` timestamp and the positive
receiver-time increment over the matching shadow-disabled frame. Each graph
requires identical cached and redrawn pixels and visible shadow contribution.
The standard S4 fixture draws three Sponza mask materials as opaque. The native
render suite checks alpha-tested casting with a separate texture fixture.
The output includes the exact Editor binary. Separate quality captures use the
same geometry with only the three shadow-casting lights, 30 cd for each local
light and an exposure multiplier of 0.65. Inspect the paired frames from the
original, low nave and courtyard cameras for seams and surface artifacts.

<a id="r54-checks"></a>

## R5.4 environment comparison

The `r54-environment` queue route compares the original DamagedHelmet and
FlightHelmet assets with the [Khronos glTF Sample Renderer](https://github.com/KhronosGroup/glTF-Sample-Renderer)
at the revision used by the Sample Viewer. Vulkan and Chromium use identical
geometry bytes, camera position and 55° field of view, the pinned
`Cannon_Exterior.hdr`, Narkowicz ACES, unit exposure and 640×640 output. The
reference uses a gamma 2.2 output curve and the Engine uses the sRGB transfer
curve. The reference uses one sample and disables its sky background blur.
The Engine captures both stock paths with the ambient-occlusion postprocess
and FXAA disabled to isolate material response.

Pixelmatch uses a color difference threshold of 0.1 within the intersection
of the silhouettes, excluding two pixels from each boundary. Each of the four
core glTF comparisons must have silhouette IoU of at least 0.98 and no more
than 4% differing interior pixels. DamagedHelmet uses the original reference.
FlightHelmet uses the same verified asset files with the viewer's in-memory
lens material set to the core glTF fallback.

The separate full Khronos diagnostic keeps `KHR_materials_transmission` on
FlightHelmet's lenses and records the original 3% diagnostic limit for
historical comparison. The report retains all scores and diff images.
Separate captures show how the physical sky changes between day and dusk.

<a id="r55-checks"></a>

## R5.5 TAA in motion

The `r55-temporal` queue route uses the original S4 assets and 256 point
lights at 1920×1080. Forward and Deferred follow the same S4 floor camera
motion. Each graph warms up for ten frames and retains twelve paired TAA and
FXAA frames plus its GPU timestamps. The spatial control renders the same
camera at 3840×2160 without antialiasing and averages each 2×2 block in linear
display light. All three runs bypass SSAO so its screen-space radius stays out
of the comparison across resolutions.

The three paths use `gpu.camera_tonemap` with ACES, f/1.4, 1/60 s and ISO 400.
Diagnostic results include a jittered comparison with zero history, a held
camera, and an unjittered comparison of the two raster paths.

At edges detected in the spatial control, the check measures absolute
luminance error and the change in that error between consecutive frames.
TAA must reduce the latter relative to FXAA in both graphs and stay within
5% of the FXAA spatial error. The JSON report and the frame pairs retain
both results and the active pass costs.

<a id="taa-retained-geometry-diagnostic"></a>

### Retained TAA geometry and culling diagnostic

The paired measurements below predate the pixel-center rounding change.
The archived pair route checks the shader and workload bytes against the
snapshot from job 648. It rejects a changed input before running the pair.
Use the current contract and probe routes to check the current shader.
A new comparison needs matching inputs and separate evidence for any
intentional shader difference. Preserve the original images and compare
both the resolved color and the history used by the next frame.

The queue sets `CARGO_TARGET_DIR` to the snapshot's private `target` on
drive E for the probe and contracts. The archived pair also requires the
pinned test executable from job 648 and the NVIDIA GeForce RTX 4080 SUPER.
The projection test inspects the operands and rounding decorations emitted
by DXC. When upgrading the compiler, check the generated SPIR-V if the
instruction sequence changes.

The `stabilize-taa-probe`, `stabilize-taa-contracts` and `stabilize-taa-pairs`
queue routes record a separate Windows x64 MSVC Release offscreen diagnostic.
This is not an uncapped Player presentation or scanout measurement: there is no
swapchain or Immediate mode, and the synchronous call includes GPU waiting and
readback. It does not establish a preset frame-rate target.

The static mesh has 20,736 vertices and 6,912 triangles. The probe uses one or 48
instances and twenty animated one-bone meshes, the same scripted camera, palette
and model trajectory in Forward/Deferred with FXAA/TAA and culling controls at
480 × 270. Eight frames warm each case; twelve static or sixteen animated frames
are retained. Pueue 656 alternates five pairs of exact test executables. Its
baseline `d8005a14` has production code from `4512bec2`; the measured candidate
is `c4048b9e`. All 44 fixture/shader input files match. All 760 PNG
pairs are byte-identical, including all animated samples; actual GPU skinning
writes 25,920 vertices. The runtime reports NVIDIA GeForce RTX 4080 SUPER.
[Change and validation](https://github.com/ModuleEngine/ModuleEngine/pull/178).

The following numbers are medians of five run statistics, before → after, for
TAA with requested Frustum. The baseline disables culling under TAA; the candidate
uses conservative frustum rejection. In the 48-instance scene it submits 32
visible instances. Every measured steady static frame hashes zero vertices and
indices. The standalone original full-hash probe in Pueue 645 measured 0.41966 ms
for one mesh and 26.00265 ms for 64 repeated instances.

| Scene / path | CPU prepare p50, ms | CPU prepare p95, ms |
| --- | --- | --- |
| 1 static / Forward | 0.461900 → 0.120450 | 0.495700 → 0.202400 |
| 1 static / Deferred | 0.464250 → 0.109250 | 0.576800 → 0.196100 |
| 48 static / Forward | 18.135100 → 0.135050 | 19.159100 → 0.280800 |
| 48 static / Deferred | 17.857600 → 0.141200 | 18.478100 → 0.215400 |
| 20 animated / Forward | 0.134550 → 0.133050 | 0.190900 → 0.184300 |
| 20 animated / Deferred | 0.136600 → 0.133550 | 0.178600 → 0.218100 |

| Scene / path | GPU graph p50, ms | GPU graph p95, ms | Offscreen call p50, ms | Offscreen call p95, ms |
| --- | --- | --- | --- | --- |
| 1 static / Forward | 0.050112 → 0.061552 | 0.057056 → 0.072160 | 2.166000 → 1.985150 | 2.839300 → 2.414000 |
| 1 static / Deferred | 0.054480 → 0.067760 | 0.060256 → 0.073344 | 2.203000 → 1.925500 | 2.622700 → 3.000100 |
| 48 static / Forward | 0.102960 → 0.097760 | 0.110368 → 0.107072 | 21.444550 → 3.266750 | 22.480400 → 4.433400 |
| 48 static / Deferred | 0.093232 → 0.097152 | 0.098016 → 0.109184 | 20.977600 → 3.200450 | 21.817500 → 4.382600 |
| 20 animated / Forward | 0.099264 → 0.109568 | 0.108448 → 0.124928 | 2.482700 → 2.540350 | 3.713200 → 3.166400 |
| 20 animated / Deferred | 0.101216 → 0.114576 | 0.111616 → 0.122880 | 2.511450 → 2.540650 | 3.182300 → 3.515000 |

The CPU preparation reduction is established for this retained static workload.
Restored frustum dispatch and indirect submission have a cost when all objects
are visible: the single-mesh and animated GPU graph times include measured
increases of roughly 0.01–0.014 ms. This is not a claim that culling accelerates
every scene. Of 256 tracked p50/p95 comparisons using the existing Bench rule,
155 are `same`, 35 `better`, 54 `inconclusive` and 12 `worse`. The route's successful
exit certifies completed runs, fixed inputs and image parity; these diagnostic
timing rows are not a blanket performance pass. No threshold was changed.

Pueue 655 also executed seven temporal/plan regressions, with 46 actual RTX
assertion records across both paths: mesh edits, receiver replacement, removal
and readdition, movement, bypass/re-enable, rewind and camera cuts. The separate
ignored probe is intentionally not run by this ordinary test invocation and is
executed by the probe/pair routes. First frames and history-scope resets still fingerprint
geometry; raw snapshots still traverse their meshes. A pose change rejects
rigid-only history rather than adding deformation motion vectors. Temporal Hi-Z
remains disabled; the static fixture has no positive occlusion result, so it does
not isolate Hi-Z savings. Hardware Linux, long Player intervals, p99, scanout and
ARPG throughput require their own checks. Reports, raw per-frame data, logs,
exact executables and all image pairs are retained under queue IDs 645, 648,
652–653 and 655–656.

#### Isolating command recording from image changes

The earlier comparison changes several things at once. To isolate recording
cost, time the culling commands inside the CPU recording interval, keep the
same TAA and SSAO modules, and switch only Frustum on the same executable.
Report how many candidates survive. A view with every candidate visible
measures the overhead of enabling culling. Use a separate view with real
rejection to assess a benefit.

Pueue 809 used this control on Windows, Vulkan, RTX 4080 SUPER, 1920 × 1080,
with 50 animated Fox, movement and history resets. It used the renderer from
`c2c15b31` with a nested timer, TAA rounding from [PR 178](https://github.com/ModuleEngine/ModuleEngine/pull/178)
and the relative SSAO calculation from [PR 183](https://github.com/ModuleEngine/ModuleEngine/pull/183)
at `5f6b07d0`. All 59 candidates survived on each measured Frustum tick.
The table gives medians in execution order over 540 ticks per process,
after 60 warm-up ticks.

| Mode | All CPU recording, ms | Culling inside recording, ms |
|---|---:|---:|
| Off | 3.1512 | 0 |
| Frustum | 3.1700 | 0.0156 |
| Frustum | 3.1537 | 0.0159 |
| Off | 3.1587 | 0 |

The two paired differences in total recording have opposite signs. The
nested interval includes the work of recording the dispatch. The diagnostic
also reads back data, so use ordinary Player runs for frame and GPU costs.

For image checks compare all 600 outputs, including warm-up, and test the
effects of capture and shader changes separately. In this run the two new
shaders together gave identical final hashes across repetitions, across
renderers with and without temporal frustum culling, and with and without
extended readback. With the same SSAO and the old TAA arithmetic, two runs
differed in 489 outputs. The joint result differed from both original runs
on all 600 ticks. In 22 saved images per comparison at most 107 pixels
changed in a frame, by one RGB level, with unchanged alpha. The original
images remain the references. Strict equality to those images failed.

## MF-6.7 Editor authoring frames

Submit the Windows queue route `mf67-authoring-ab` for the candidate. It runs the same verification-only probe on the recorded main baseline and the candidate, in Full Release with separate personal roots and one generated copy of the stock Two Arenas template. Both runs open the same document, scene IDs and assets, and the runner checks the fixture hashes again after the pair. The native editor draws Module Graph and Inspector at 1280 × 720 while stopped. Each trial warms 60 presentations, then samples 540 unchanged frames and 60 frames immediately after an in-memory authoring commit. The probe verifies that the raw Inspector source shows each committed value and that project bytes stay unchanged. It requests continuous redraws and requires the Vulkan swapchain to use Immediate presentation.

The report retains existing Workbench counters, raw per-frame data and median, p95, and range per trial. Editor CPU times span the ordinary UI handler. Shell CPU preparation also includes the scripted edit on edit frames. Complete frame intervals use successive root-window presentation observations. The root painter does not expose GPU timestamp measurements here. Scene, Game, Play audio, physical scanout and input latency are outside this workload.
