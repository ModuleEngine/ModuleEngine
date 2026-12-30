# Local verification queue on Windows

[English](local-queue.md) | [Русский](ru/local-queue.md) | [Documentation](README.md)

Use the shared queue on the Windows verification PC for Cargo test builds, Release
builds, GPU checks, native windows, captures and benchmarks. The GPU group runs one
job at a time. The light group runs up to two jobs and is reserved for read-only
checks that do not build or open windows. Coordinate desktop use and competing
workloads with the stand owner. Queue execution provides evidence for the author
and the package coordinator. Substantial changes still require [independent
review](review.md) and the applicable [verification profiles](verification.md).

## Submit and retrieve evidence

From PowerShell 7.5 or later, pass the absolute author checkout and its full,
committed HEAD. Use the owner-approved queue release. An installed release works
from any worktree, including branches created before these scripts land on main.

```powershell
$queue = 'E:\ModuleEngine-queue\releases\<approved-commit>\scripts\queue'
$checkout = (Get-Location).Path
$sha = git -C $checkout rev-parse HEAD
$id = & "$queue\submit.ps1" -Worktree $checkout -Commit $sha -Check render -Author R2

# Save the ID and continue working. Later, from any checkout:
& "$queue\result.ps1" -Id $id
& "$queue\result.ps1" -Id $id -FullLog
```

Submit prints the numeric Pueue ID on stdout. A linked worktree under the queue
root pins the commit; the daemon checks it out within the selected slot. The
author can edit, switch or commit in their own checkout immediately. Keep the
common Git repository and the queue's worktree registration available until the
job completes. Staged, dirty, untracked or ignored author files never travel with
the commit. Commit any required source or fixture first, and use approved
machine-level inputs for separately installed tools and external assets.

The deployed [allowlist](../scripts/queue/checks.json) defines commands, groups,
timeouts and artifacts. The input accepts a check name and an optional group.
Only a light check can go to light, and a light check can be promoted to gpu.
Extend the allowlist through review when a stage needs a different command or
fixture. Use the wrapper for submissions and retries. Direct Pueue task creation,
editing, immediate start and priority changes bypass these rules. This is a
same-account queue for trusted contributors and committed code, with the same
Windows permissions as its daemon.

| Check | Group | Evidence |
| --- | --- | --- |
| roadmap | light | Installed roadmap validator reads both languages and templates from the snapshot. |
| format | gpu | Workspace format check. |
| quick, contracts, clippy, native, package | gpu | Named verification profile and its own scope, logs and reports. |
| feature-subsets | gpu | Builds the isolated Editor and Player compositions and records Cargo graphs, executable hashes and per-case timing. |
| render | gpu | Offscreen profile with required capabilities, including retained Host and Vulkan checks. |
| software3d-parity | gpu | Runs the existing Software3D self-check and retains both world documents, frames and report for exact comparison. |
| module-parity | gpu | [Module parity](verification.md#module-parity) with required offscreen capabilities. Retains the R1.5 input and event logs and Game/Player frame artifacts. |
| v053-player-preflight | gpu | Runs the seven V0.5.3 Editor cases and three existing library/preflight regressions without windows, GPU rendering or a benchmark. |
| v053-player-assets | gpu | Runs the addressable Editor asset-closure regressions, including the ordinary unchanged controller after removal of only its audio request. |
| overview-composition-contracts | gpu | Runs serial Editor tests for Engine Overview, navigation to Gameplay Systems, draft protection, preview recovery, library changes and Undo. Uses in-memory UI frames and offscreen rendering. These tests do not assess a native window or audible playback. |
| template-source-contracts | gpu | Runs the Editor workspace file tests without a window. Covers template creation, the first Assets scan, protected shaders, copies, conflicts and Full/Team boundaries. |
| v053-delivery-prepare | gpu | Creates a checked Full installation and runs `--new two-arenas`. Checks the first index, active and silent Team exports, refusal to elevate or compile without consent and three Player projections. Only this route writes `v053/prepared.json`. Its packages stay under the job's private `work` folder. No window, live service execution, sound or owner acceptance. |
| v053-player-package | gpu | Runs nine V0.5.3 tests, builds isolated checked Full and Team, exports real audio/no-audio/changed-source Players, verifies seals, unchanged source bytes and archives, records native Full/Team discovery windows, then executes uncapped Immediate Players with recorded interact input. Checks real service diagnostics and unchanged cue bytes; Team rejects Engine elevation and export without Custom consent. No consent is granted, positive Team Player export and manual UX/performance acceptance are outside this route. |
| v052-composition | gpu | Runs the Full/Team usage matrix and Full Engine Overview controls with a real audio request and a separate prepared input without that request. Uses native window captures and in-app pointer and Undo events. Team must reject opening Engine Overview and retain the read-only map. No system input or audio device test. |
| module-alternatives | gpu | [Engine Overview](engine-overview.md#alternatives) tests with pointer events on the ordinary panels, Save/reopen, and offscreen Vulkan. |
| mf21-editor-no-physics | gpu | Checks the dependency tree and builds Release Editor with ARPG, Puzzle and G1 and without Rapier. The retained executable creates a Two Arenas project with planar collision. |
| mf22-host-services | gpu | Runs host-service and legacy audio contracts, exports the settings sample to a Release Player without Kira and restores a preference across two isolated Player processes. |
| mf24-gameplay-manifests | gpu | Runs the complete game package tests and the Custom/Rapier and scored CCD acceptance after moving integration checks to Two Arenas. |
| mf23-delivery-parity | gpu | Historical MF23 comparison against `4a9bb4f2`. It checks the original native inventory, transaction layout and Team scripts. Later exports with a changed inventory, a persistent publication lock or the reduced Team support set fall outside that baseline. For current repeated exports see `scripts/verify-export-reproducibility.ps1`. |
| r5-materials | gpu | Offscreen run of the original Khronos helmets, BC7/BC5, and the saved Editor material in the exported Player. |
| r56-material-details | gpu | Windows Editor checks the single-click route to Assets Details in wide and compact panes, changes Roughness through the control, and checks both draft isolation and Apply. Reopens the saved Khronos project and matches its Game capture against a standalone exported Player. |
| stabilize-merge-revision | gpu | Native History/Merge pointer events check stale edits, Open, Save As, failed Open/Prepare, conflict resolution and keyboard Undo. Uses isolated empty projects, production transition callbacks and native PNG captures; OS pickers are not automated. |
| r52-lighting | gpu | Offscreen S4 timestamps and captures with 256 point lights on the reference GPU. |
| r53-shadows | gpu | Offscreen S4 timestamps and captures with cached and redrawn directional, point and spot shadows. |
| mf06-renderer-baseline | gpu | Three sequential rounds of native S4, R5.2, R5.3 and standalone `gpu_benchmark`. Requires an unlocked desktop and retains the two Release executables, raw samples and renderer counters. |
| mf59-renderer-ab | gpu | Native Vulkan tests and five matched rounds of S4, R5.2, R5.3 and `gpu_benchmark` from the accepted MF-0.6 merge and the candidate. Requires an unlocked desktop. Retains both builds, raw samples, counters and paired image hashes. |
| mf51-renderer-ab | gpu | Native Vulkan tests, exact comparison of stock plans from the MF-5.9 merge and the candidate, then five matched rounds of the same Vulkan workloads. Requires an unlocked desktop and retains both plan snapshots and the paired render evidence. |
| mf52-pass-roles | gpu | Native Vulkan tests including alternate module and node IDs, then exact baseline/candidate frame comparisons from `gpu_selfcheck` and `image_quality_check`. Offscreen with CPU readback. Retains both builds and all captured frames. |
| mf53-shader-library | gpu | Compare cold and warm DXC counts and all sealed SPIR-V across four export graphs. Export and launch a standalone Player with the post-effect delivery fixture and verify its frame without DXC. |
| mf54-derived-variants | gpu | Compare full export key inventories and SPIR-V bytes for seven graphs, including split Deferred inputs, nested Custom includes and a full 64-pass plan. Compare the keys Vulkan requests for preparation and rendering, and offscreen pixels from cold and sealed rendering. Run the Vulkan library tests and export and launch a standalone Player. |
| mf56-post-effect-versions | gpu | Run the Windows post-effect and animation delivery check. With both versions of package B installed, verify the selected HLSL and render graph in sealed exports of v2 and restored v1 after reopen. Compare Game and standalone Player frames without DXC and check the saved document after incompatible package refusals. |
| mf57-pass-state | gpu | Compare offscreen TAA and auto-exposure frame sequences and sealed SPIR-V across two Windows builds. Check accumulation, resets, stateless rendering and rejection, then replay the original sealed shaders with the new renderer and DXC unavailable. |
| mf58-lighting-policy | gpu | Compare old and new Forward and Deferred frames and sealed shaders. Check that Lambert affects direct lighting, that short-range directional shadows leave local shadows intact, and that the new renderer opens both old and newly selected sealed shaders without DXC. |
| mf55-shader-compilers | gpu | Build the exporter and control Player with Rust 1.99.0 and another Release Player with Rust 1.98.0 in separate targets. Compare both players on one unchanged v1 package with nested HLSL includes. Verify the pre-v1 package with its own Player and its re-export diagnostic with the new Player. Requires the isolated compiler pair and the archived pre-v1 delivery fixtures. |
| r54-environment | gpu | Paired Engine and Khronos Viewer captures of pinned helmets under the same HDR environment, plus physical sky images. |
| r55-temporal | gpu | Moving S4 frames with TAA and FXAA, spatial reference and raw GPU timestamps. |
| mf-typed-columns | gpu | MF-3b.2 native read, JSON fallback, rollback and exact example save checks. |
| mf-typed-columns-s3 | gpu | Paired native S3 against the accepted MF-3b.1 base. Uses the standard five-round comparison and requires the Windows desktop. |
| mf-typed-columns-cpu | gpu | Paired Release R1.4 and R1.9 probes with complete logs, executable hashes and comparison. |
| mf-hot-path | gpu | MF-3b.1 offscreen S2 probe with 20 animated actors, calibrated JSON access timings and raw per-tick/per-frame samples. |
| mf-arpg-frame-ab | gpu | Interleaved animated S2 idle and combat at 60 Hz, matched replays, fixed-tick comparisons and separate calibrated ArpgFrame timings. |
| mf-arpg-frame-s2 | gpu | Standard five-round windowed S2 comparison. Both temporary builds mute the test audio master. |
| mf-arpg-frame-contracts | gpu | Core and ARPG contracts plus a headless Custom Rust/Rapier bridge with a portable control and late rollback/retry. |
| world-selection | gpu | Registry world selection in the Host and Editor, including saved Objects and ECS examples and Scene/Play with a registered provider. |
| native-garden-focus | gpu | Confirm operator selection of a single passive waiting window before the build. The window closes after stable foreground ownership or a bounded timeout. No Player, input or capture. |
| native-garden-package | gpu | Export identical G1 data for R, A and a separate R* copy. Only the Full locator may differ in the baseline copy. Match each Player to its own backend build and reject reuse of the candidate binary. Build [Native Garden](../examples/native-game/README.md) in Release, check the inputs, relocated game and rejection of a damaged copy. Preserve binaries, packages, inventories and logs. No windows. |
| native-garden-reference | gpu | Compare the original Player with an instrumented copy on a common tick range. Missing focus or coverage stops this comparison. |
| native-garden-save-build | gpu | Build an isolated, diagnostic-only copy on E with a 50 GiB minimum and 30-minute limit. No execution. |
| native-garden-save | gpu | Verify the pilot pair, then compare disk and memory and the cost of observation in separate pairs. Only the diagnostic binary can use this control. Exclude its results from release timing. |
| native-garden-live | gpu | Run both Players and the standalone game with window ownership checks. Verify controls, sound, saving and reopening. Test a feature mismatch. Check OS timing access as the current user. Query the DxgKrnl security descriptor and try opening a uniquely named empty ETW session, immediately closing only that session. No providers, event collection or settings changes. This does not establish display. |
| native-garden-controls | gpu | Only the two control Players A and R. Use fresh profiles after an interrupted window check. The standalone B, feature mismatch and OS checks need separate evidence. Both routes require a stable, visible client for 300 ms before the 1.5 s readiness check. Losing foreground after acquisition stops the run. |
| native-garden-gate | gpu | On the same delivery check the recording, active audio at zero gain in an isolated profile, frame bindings, tick-specific captures and profiling. Keep submission and actual display separate. |
| native-garden-series, native-garden-reverse | gpu | After a successful gate only. Five pairs each for A/A, R* and new Player, new Player and standalone game, observation cost and instrumented comparison. Use reverse order only with separate justification under Bench. |
| player-replay-contracts | gpu | Check the [fixed-tick Player recording](player.md#recorded-input), receipt comparison and idle benchmark isolation. A window run is a separate measurement. |
| perf-cpu | gpu | Single native Release CPU timing profile with a verification report and raw metrics. |
| perf-cpu-module-boundary | gpu | [Neutral module-boundary measurement](verification.md#perf-cpu-module-boundary) with stand information and the verification report. |
| script-runtime | gpu | Real Custom worker and Editor compatibility, presentation/rollback, and sealed Team authoring policy. |
| mf25-script-cpu | gpu | Paired `perf-cpu-custom` comparison against the MF-2.5 measurement commit before runtime selection moved to the registry. |
| perf-cpu-aa | gpu | Standard profile followed by an A/A control using one set of test executables. |
| mf-3b-package-cpu | gpu | Paired perf-cpu comparison of accepted revisions after PRs #89 and #92. |
| mf-3b-package-window | gpu | Standard paired S2/S3 benchmark of the same revisions on the Windows desktop, with test-only audio mute. |
| mf16-system-access | gpu | Checked ECS/resource access, rollback and package tests, unchanged legacy system source on main and the candidate, and byte-preserving load of the older project. |
| mf16-system-access-window | gpu | Paired normal Release benchmarks S1–S3 on Windows, with test-only audio mute. |
| mf17-jobs-window | gpu | Five paired S1–S3 rounds against main. Both temporary builds mute test audio and remove the playing presentation deadline. Vulkan Immediate, fixed 60 Hz simulation, per-frame CPU/GPU and new-frame interval samples. |
| mf17-jobs-replay | gpu | Offscreen idle and combat S2 replays against main with matched assets and hashes of the serialized world, system state and event trace. |
| stabilize-motion-collisions | gpu | Native Release scheduled Movement/Rapier/Collisions gravity and rollback, and continuous fallback wall crossing/sliding regressions. No window or audio output. |
| mf-physics-probe | gpu | MF-3b.3 Release CCD probe with body and collider read counts, checkpoint copies, calibrated timings and per-tick results. |
| mf-rapier-acceptance | gpu | Ordinary Release physics tests, actual Custom Rust query and rollback acceptance, and the one-millisecond CCD gate. |
| mf-authored-pose-probe | gpu | Offscreen S2 with a saved glTF clip and speed, pose controls, and separate read, pose and skinning timings. |
| mf-animation-ab | gpu | One-off paired MF-0.3 replay of verified Release binaries. The job records GPU clocks and aggregate background load and keeps both raw series. |
| mf-animation-window | gpu | Operator verifies animation selection, settings, project reopen and the standalone Player window using the staged bundle for HEAD. |
| mf67-authoring-ab | gpu | Three paired Full Release Editor trials with Module Graph and Inspector, Immediate presentation, stable selection, and an authored value update every ten frames. Retains both executables, raw samples and the comparison. |
| window-graph | gpu | Release Player graph probe in a native window with the selected adapter and presentation mode. |
| mf-post-effect-window | gpu | Operator launches the retained Full bundle through its launcher, chooses B 1.0.0 in the native inspector, saves, and closes the Editor. Uses `outputs/mf-post-effect/<head8>` under the main checkout and verifies the Editor hash and saved gain. |
| audio-loopback | gpu | Kira cue playback and latency on a quiet default WASAPI output with its loopback capture. |
| audio-loopback-wslg | gpu | Linux Kira cue playback and latency on the virtual WSLg RDPSink and its monitor. |
| native-dialogs | gpu | Open, Save As, folder selection, Import and cancellation with a desktop operator. |
| native-dialogs-wslg | gpu | The Linux picker sequence on the WSLg desktop with a desktop operator. |
| mf66-bench-ab | gpu | Five interleaved Release pairs of S1–S5 from the MF‑6.6 base and candidate, measured frame profiling, uncapped S1/S2 via the preset path in both test binaries, VSync off and verified Vulkan Immediate, identical test-instance audio mute, and offscreen R5.2/R5.3/R5.5 controls. Uses the pinned [Sponza inventory](../examples/bench/sponza/manifest.json). |
| mf72-player-ab | gpu | Paired stock Release Player on the three accepted 50-Fox S2 loads from queue #504. Checks the moving skin and opaque shadows with Vulkan synchronization validation. Retains the stock baseline core-validation log separately, then builds both sealed packages. The baseline exposes the existing Vulkan preparation timer in the profiled frame report. Records the timing-only source overlay, actual Immediate, real-time fixed steps, each input, executable and raw frame series. The parity check can load the pinned Khronos Windows validation archive from `fixtures/mf72` in the test process. The scored Player runs use the normal loader. |
| stock-controller-inputs-ab | gpu | Builds both stock Release Player packages from the two generated Two Arenas controllers on the same pinned 50-Fox S2 fixtures as MF‑7.2. Verifies sealed sources, state and events across 390 ticks with interact, and captured pixels. Measures four alternating pairs per load with profiling off and four separate profiled pairs. Saves exact source archives, packages, logs and raw new-present intervals. |
| bench-once | gpu | S1–S5 diagnostic pass with benchmark artifacts. Three-run repeatability and acceptance require their own benchmark evidence. |
| queue-probe | gpu | Short diagnostic for ordering and Windows session evidence. It launches no renderer. |

Before submitting `mf-post-effect-window`, run
`scripts/stage-post-effect-delivery.ps1 -VerifiedOutput <mf-post-effect-run>`.
Use the completed milestone folder from the `render` job for the same commit.
The staging script checks the binary and project hashes, copies the bundle, and
creates the two launchers. Keep the supplied A scene as the starting point.

Results are kept under **E:\ModuleEngine-queue\results\<id>**. Record the ID,
full commit, source digest, status, relevant conditions and report path in
your handoff. **report.json** records the received and observed SHA, before
and after source digests, timestamps, commands, status, exit and environment.
**log.txt** contains complete check stdout and stderr as captured. The
wrapper waits for this ID as needed, prints the report and tails 50 lines by
default. **artifacts/** contains the outputs declared by the route. A failed,
timed out or wrong-commit result returns a nonzero exit code. A task that the
daemon or OS interrupted may have only a request, a partial log and Pueue's
terminal status. Retain that evidence and resubmit for a fresh ID.

Both audio routes need a quiet output. They preserve the exact probe binary,
its hash and the original interleaved `f32le` capture with its own hash.
The task log records the endpoint, channel count, sample rate and individual
cue timings. The first cue is a startup diagnostic. The log records the start
of the warm capture and any earlier discontinuity. A discontinuity during the
warm measurement fails the check. On this stand, the WSLg routes use Ubuntu with the pinned Linux
toolchain environment at `E:/ModuleEngine/.tools/linux-x86_64/env.sh`. Place
an extracted Ubuntu ALSA development and PulseAudio utilities sysroot
under `E:/ModuleEngine-queue/tools/r6-wsl-alsa/sysroot`. The desktop picker
also uses a Zenity and GTK sysroot under `E:/ModuleEngine-queue/tools/r6-wsl-zenity/sysroot`.
The WSLg audio evidence describes a virtual endpoint.

The byte inventory covers tracked files and non-ignored untracked sources as
described in [Independent Change Review](review.md#привязка-к-исходникам).
The queue checks its own checkout before and after the command. Ignored build
outputs and installed tools have separate provenance. The configured timeout
covers the commands after materialization and capability preparation; the
Windows job includes descendants, waits for the job to empty and terminates
the whole job on timeout. When the check has exited and the only remaining
members are verified MSVC telemetry uploaders (VCTIP), the runner closes those
processes and records their IDs in the task log.

Window routes require the logged-in user's unlocked interactive desktop.
Keep it available until the job finishes. Adapter names are taken from the
check's own artifacts where available. The OS video inventory gives the
installed driver versions; inventory alone cannot identify the adapter that a
check selected. The report distinguishes matched physical PCI adapters,
software renderers such as WARP or llvmpipe, and unverified matches. Review the
route's artifacts and conditions before making any physical-GPU, timing,
scanout or Linux hardware claim.

### Background progress saves

Use the `async-saves` author for these checks. Run them individually from
the same clean commit and pinned queue release. `async-save-storage` covers
the storage service alone. `async-save-contracts` also exercises the Host,
Player and G1. Both run without a window. `async-save-package` exports
a private Full G1 project, compares the two modes of one sealed Player,
tests a competing process and reopens progress. Keep the exact package,
profile seed and report for the next check.

After arranging exclusive desktop time, run `async-save-series` on the same
machine and revision. Select only its verified waiting window once. The
check stops on lost focus, unexpected input or insufficient coverage. It
uses separate quiet profiles and never changes system volume. Its first
pair must cover the same ticks and publish the same bytes. Keep this pilot
separate. Each of 50 blocks uses five fresh processes to measure baseline
variation, the mode change, tracing cost in each mode and the traced mode
change. This gives 50 pairs per comparison and 252 launches in total.
Every scored launch contributes to two comparisons within its block.
Reserve at least 24 GiB on E for this route in addition to the queue reserve.
Check the [recorded order and required decisions](player.md#async-saves).
Compare like actions by tick and examine the individual reports in the job's
`artifacts/async-save-series` directory. Frame submissions cannot establish
display latency. These checks do not grant automatic acceptance.

`launch.json` records the verified child's memory samples after the frame
report first appears, missed observations and the last process poll. For
exit duration compare the Player's `benchmark_exit.start_unix_ns` with
`exit_wall_ns` from Windows for the same process. Check wall time against
elapsed time and report any gap or clock discontinuity. File detection alone
does not establish an exit time. Private committed memory and resident memory
are distinct. An observation after process termination cannot describe the
previous working set.

### Native Garden window evidence

The live route writes an ownership receipt for each normal launch and waits up to 120 seconds for its focused window. Only the operator may select the verified test window. The driver never changes focus. Stop on conflicting input.

In each fresh window, require two consecutive recognizable menu frames. Use Tab twice to navigate from the game canvas to Play or Continue. Verify the menu and client size again before pressing Enter once. Recheck ownership, focus, visibility and input contention before each key message. Record the transition away from the menu independently of the first save. An unchanged menu leaves the action unconfirmed. Do not retry the selection or infer a storage failure from a missing slot.

For each window job the operator selects the waiting window after verifying its PID, HWND, title and path. The window waits at most 180 seconds. The driver never changes focus. Another process can start only after focus returns to this window. Cancellation, a held key, unrelated input or lost foreground interrupts the check.

During the gate and series the Player waits for explicit permission before the first step. The driver checks the running executable, PID, HWND, title, one-use token, non-minimized 1920×1080 client and five client points. Sampling every 25 ms requires continuous visibility and focus for 750 ms before permission. Player independently checks focus. Allow 120 seconds before simulation and 45 seconds afterwards. Frames before tick 61 and at or after 315 establish coverage. Analyse exactly ticks 61–300 regardless of FPS. Observation gaps over 100 ms, missing focus at least 100 ms in advance, contradicting Player evidence or an incomplete recording block admission. Unknown visibility alone cannot establish display. Actual display and latency to it require independent OS evidence.

R is the original Player with its 2,400-frame limit. Retain it in the delivery and ordinary input checks. F9 resets statistics while simulation already runs. In the series I denotes the separately instrumented R* with a start gate and tick-based stop. I/A cannot establish no regression for R/A without separate calibration of the instrumentation. A/B captures fix the phase, camera, inputs and history, comparing both repeats within each version and all four cross-version combinations. Exclude this mode from timings. [Save diagnostics](../examples/native-game/save-cost.md) are separate from acceptance.

Only a successful package from the same revision or an ancestor with identical build inputs is eligible. The latter permits changes only to the stand and live drivers, their Bench tests, these English and Russian queue instructions and their exact pins. Record both revisions and source digests. The short control for a series must match its exact revision, source digest and package ID.

## Configure and operate the stand

The owner sets up the dedicated queue once on the verification PC. Install
[Pueue/Pueued 4.0.4](https://github.com/Nukesor/pueue/releases/tag/v4.0.4) for the
current account, verify the release SHA-256 values and make both executables
available in the queue's bin directory or on PATH. Install PowerShell 7.5+,
Git, Python 3.9.17+ and the [pinned Windows Rust and native tools](verification.md#запуск-и-окружение).
The tasks use the machine and user PATH and the current user's offline Cargo
cache. For the graphics routes the owner can place the pinned Windows DXC
and companion DLLs in the queue's bin directory. Verify their hashes against
the project's toolchain manifest. Benchmark fixtures follow the [S1–S5
contract](bench.md).

For `r5-materials`, put the original [Khronos inputs](content.md#r51-material-check)
under `fixtures/khronos/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea` inside
the queue root. Keep their relative `Models/...` paths. The Editor checks
every listed SHA-256 before import. The route builds and seals a Full
source delivery in its artifacts directory, keeps the exact Editor
and exported Players, and records the selected Vulkan adapter. Retain
the Full delivery at its recorded path for the authored project's binding.
Its generated `.work/player-native-target` is a build directory and can be
removed after acceptance and verification of the retained artifacts.

From a verified commit, publish an independent copy of the client and runner.
Keep the release directory path and its files fixed while jobs refer to it.

```powershell
$root = 'E:\ModuleEngine-queue'
$release = git rev-parse HEAD
$bundle = Join-Path $root "$release.zip"
$install = Join-Path $root "releases\$release"
git archive --format=zip --output=$bundle $release scripts/queue scripts/review_snapshot.py site/roadmap_map.py site/roadmap_events.py site/roadmap_moves.js
Expand-Archive -LiteralPath $bundle -DestinationPath $install
& "$install\scripts\queue\setup.ps1" -Python 'C:\path\to\python.exe' -RegisterAutostart
```

Setup uses a dedicated loopback configuration, state and logs under the queue
root on TCP port 16924. It applies gpu=1 and light=2. If the port is occupied,
choose a free port with **-Port** on initial setup. **-RegisterAutostart**
registers a per-user logon task with the interactive token. Start it via Task
Scheduler to verify registration without a Windows restart. To operate without
scheduled autostart, run **pueued --config E:\ModuleEngine-queue\pueue.yml** in
a dedicated PowerShell in the interactive account and rerun setup. An existing
unrelated Pueue installation keeps its own configuration.

```powershell
$pueue = 'E:\ModuleEngine-queue\bin\pueue.exe'
$config = 'E:\ModuleEngine-queue\pueue.yml'
& $pueue --config $config status --group gpu
& $pueue --config $config pause --group gpu --wait
& $pueue --config $config start --group gpu
```

In 4.0.4, **pause --group gpu --wait** pauses scheduling and lets the current
job finish. The command without **--wait** suspends the running process.
For a planned reboot or daemon maintenance, drain the running jobs and pause
the affected groups. Queued entries are stored in the dedicated state
directory. After sign-in, verify the expected IDs and group states before
resuming. Daemon restart and Windows reboot are separate checks. Submit a new
request for an interrupted job so the old number and evidence remain available.
Avoid **pueue restart**, **reset** and **clean** on this queue; the wrapper
binds each ID to its original request.

## Build storage and acceptance

### Short eligibility control before a long experiment

The opt-in `scripts/queue/experiment_gate.py <plan.json> <new-evidence-directory>`
runs inside an already pinned queue route. It does not change existing routes,
acceptance thresholds or the active release. Before a long series, the author
declares the question, control, expected observation, stop condition and decision
for each outcome. The short command must exercise the branch relevant to that
question on the **same executable and input files** as the long command.

The JSON plan uses `schema: 1`; nonempty `question`, `control`, `stop_condition`,
`decision` and `queue_release`; absolute `executable` with `executable_sha256`;
`inputs` and `tools` maps from absolute filenames to SHA-256; `expected` exact
observation fields; positive numeric `stimulus_minimum` fields; `storage` entries
with existing `path` and incremental `required_bytes`; an emergency `reserve_bytes`;
`common_args`, `duration_option`, `output_option`, increasing integer
`short_duration`/`long_duration`, `duration_unit`, and
`short_timeout_seconds`/`long_timeout_seconds`. Include the installed queue's
`run.ps1`, `checks.json` and the route's observation adapter in `tools`. Put scene
and recorded input files in `inputs`. Arguments are lists, never shell commands.
Both commands use the same common arguments. Only the declared duration and
output option values differ. The command writes one JSON object at that fresh
output path. For example `expected: {"mode": "Hi-Z"}` and
`stimulus_minimum: {"excluded": 1}` are suitable only when rejection is the
question; they are not new product thresholds. The route remains responsible for
proving that its observation describes the actual executed scene and interval.

The gate hashes the executable, inputs and tools before and after the control
and long command, records actual filesystem free space, both commands, deadlines,
original stdout/stderr and observation bytes in a fresh evidence directory.
The queue release must be an absolute directory whose `run.ps1` and `checks.json`
are in the pinned tools. Exact expected fields distinguish booleans from numbers.
Storage paths are resolved before checking the actual volume; allocations on one
volume are summed and its emergency reserve is counted once. Windows
scratch/evidence paths must remain on E. Queue JobProcess owns all child
processes and supplies the outer deadline; this helper is not a standalone
process-tree supervisor. A zero long-command exit means `completed`, not product
acceptance. `missing-stimulus` retains a control for overhead only and stops the
long series. `unexpected-result` requires investigation; `invalid` covers bad
identity, missing input, insufficient space, command failure or timeout. All three
return nonzero. Missing evidence never permits the long series. The author must
also verify that the executable interprets the declared duration/output options
as such and that its observation proves the expected branch.

`queue-control` demonstrates positive, absent-stimulus, unexpected-result and
negative-identity outcomes with one real Python executable performing a text
transformation on isolated inputs, recording the actual changed values and input
hash. It also exercises retirement on a private mock Cargo layout and
preserves nested package/shared fixtures. Submit this demonstration with
`-KeepBuild` for review. Its report is tool validation, **not** a game scene,
GPU or performance result.

The route additionally copies the committed modular-animation split scene by
Git bytes and counts its actual glTF mesh nodes using `scene_inventory_control.py`.
The unmodified copy permits the long inventory; a derived copy with mesh
components removed stops with `missing-stimulus`. This validates only a static
content prerequisite, not live animation or rendering. For the next experiment,
the route author writes an observation adapter for the required runtime branch,
pins that adapter, scene, recorded inputs and installed queue files in a plan,
reviews the common arguments and outcomes, then calls the gate as a route step
before the long command. Run `queue-control` first when validating a new gate
release. Do not reuse the static inventory as proof of a runtime branch.
Expected JSON comparison is recursively type-strict, including arrays and objects.
The long phase must also write its requested JSON object; zero exit with missing
or malformed output is `invalid`.

On this Windows stand submit builds only under `E:\ModuleEngine-queue`.
The runner sets process-local `TEMP`, `TMP` and `TMPDIR` below
`work/<id>` and keeps the default Cargo target in the pinned snapshot.
Custom routes use `MODULE_ENGINE_QUEUE_WORK` for private build trees.
Keep explicit temporal replay work and target paths under the queue's
`work` directory on E. Numeric subdirectories belong to their respective
jobs. Use fresh motion targets and a dedicated named directory for capture
across build and resume requests. Update old machine-specific fixtures before
use. The runner refuses migrated scripts in snapshots predating these controls.
Read-only inputs can stay at their original paths. Leave shared caches,
the user profile and existing releases intact.

The wrapper checks space before submission, at startup and before each
step. The running job also checks once a second. The emergency reserve
is 2 GiB, in addition to any stricter preflight required by a route.
At the reserve the wrapper refuses the request or stops the affected
job tree and reports `insufficient-space` in its log and result.
Tell the owner the task ID, drive, available space and required reserve.
After space is restored, submit a fresh ID. Never redirect builds to C.

There is no aggregate storage quota or per-chat quota. On successful heavy
checks the runner drains the job, checks the source again and collects
artifacts before automatically retiring private Cargo output. The runner
saves the completed check, original log and source record outside the build
and verifies the retained files before removal. It keeps one compressed
copy per SHA-256 per job in `results/<id>/retained-builds.zip`.
`retained-builds.json` maps the original paths to these members. Cargo
dependency rlib/rmeta files with hashed names and incremental compiler
caches are disposable. The final report records actual free-space change
during retirement, which can include concurrent disk activity.

Only the current job's recognized Cargo trees under its snapshot and
numeric work directory qualify. For a target containing Custom workers,
the queue checks the Cargo layout and each SDK v3 namespace against its
full key, ownership marker and recorded path. In a snapshot target the
worker root may contain just Cargo compiler metadata and a nonempty
`sdk-v3` directory. In that case all output files in each keyed directory
must also match the recorded paths and hashes, except the receipt, marker
and known empty lock files. A mismatch preserves the tree for review.
Results, named replay roots, shared caches
and packaged deliveries need separate review. Use `submit.ps1 -KeepBuild`
when another step needs the original layout or an investigation must keep
the entire build. Preparation routes ending in `-prepare` and unsuccessful
checks always retain their build. A check may pass while cleanup needs
review. Inspect `report.json` → `storage.cleanup`, `inventory_complete`
and `build_directories` for **every** ID, including retries. The inventory
covers the snapshot, private work area, artifacts and declared replay roots.

At handoff or acceptance clear remaining disposable builds including nested
`.work/player-native-target` once safe. Confirm process exit, ownership and
exact paths. Save and verify binaries, packages, logs, reports and their
dependencies outside those paths. Preserve unresolved failures, shared
caches, source inputs and other jobs. Use **git worktree remove** from the
owning repository for a registered snapshot once it is no longer needed.
Record actual disk delta and exceptions. Finish with
`& "$queue/check-storage.ps1" -Id $id` using the same release. This read-only
check rejects incomplete inventories, remaining build directories and
changed retention files. The `queue-storage` check exercises nested discovery
and low-space refusal without filling the drive.

Retirement records a reason for each unselected root: package/input/evidence,
foreign or named root, unknown Cargo layout, or unverified Custom ownership.
Deferred, unsuccessful and preparation jobs keep an explicit preservation reason.
These reasons do not grant deletion permission. `check-storage.ps1` additionally
reads every retained ZIP member, verifies its SHA-256 and mapping, the retained
job identity, and the original request/source/log/completion proof. Missing or
changed archived data fails closeout even when the directory is already gone.
It prints the cleanup record before reporting remaining nested builds. After
acceptance, apply the existing ownership/process/path checks to those exceptions;
do not remove unresolved errors, packages, shared caches or dependent materials.

The non-timing `docs-migration` and `player-help-after` routes can copy
Editor from a completed successful run among the preceding 100 IDs. The
commit, source digest, Cargo.lock, command, compiler and Cargo versions,
detected configuration, build settings and DXC hash must match. The runner
pins the build record in the report. Verify both that record and the
binary by SHA-256 and verify the copy again before execution. Missing
evidence or a mismatch triggers a fresh build. Neither cold builds nor
timing checks use this shortcut. The `queue-reuse` probe separately compares
one locked registry dependency in two private targets, including a tamper
control. It does not enable a shared writable target or cross-job dependency
reuse.

For `r52-lighting`, `r53-shadows`, `r55-temporal`, `mf06-renderer-baseline`, `mf59-renderer-ab` and `mf51-renderer-ab`, populate
`fixtures/sponza/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea`
inside the queue root using the files in the
[Sponza inventory](../examples/bench/sponza/manifest.json). The route checks
their SHA-256 values and stages them in the queue snapshot. The job retains
its exact Editor, adapter, timestamp report and S4 captures. See the
[lighting](bench.md#r52-checks) and [shadow](bench.md#r53-checks) measurements.

The `r54-environment` route uses the original helmet fixtures for
`r5-materials` and the pinned Sample Renderer source and HDR panorama under
`fixtures/khronos-ibl/35f36a9a5469c6da73dc639fa3f013b11f8398d1`.
Install the official Node dependencies from its package lock in that fixture.
The route checks the unpacked reference sources against the pinned archive
before building. It builds the Engine and the reference, captures Chrome and
Vulkan frames offscreen and retains their [comparison](bench.md#r54-checks).

`r55-temporal` uses the Sponza fixture above, records the paired sequences and
retains the [moving-edge comparison and timings](bench.md#r55-checks).
