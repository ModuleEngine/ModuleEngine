<a id="маршруты-проверок"></a>

# Verification Routes

[English](verification.md) | [Русский](ru/verification.md) | [Documentation](README.md)

The [scripts/verification.json](../scripts/verification.json) registry and stdlib launcher
[scripts/verify.py](../scripts/verify.py) select existing checks. They do not
change Rust, Cargo profiles, product watchdogs, or performance criteria.
The new route does not replace full acceptance from historical reports.

<a id="affected-contracts"></a>

**Affected CPU contracts.** In a Git checkout run
`python scripts/verify.py --affected-since <full-base-SHA> --plan`.
The planner uses committed changes through HEAD, including both sides of a
move. Run the same command without `--plan` to produce an `affected` report.
The option cannot be combined with `--profile`. Existing profiles keep their
own definitions. This check omits uncommitted edits.

The [selector](../scripts/ci_plan.py) always takes the Core and Project library
tests. Changes across folders take the union of the matching checks. For
example, Host Services runs audio and persistence tests, including a separate
slot owner process. AABB changes exercise both providers through the Player
physics slot. Vulkan changes check the render graph and instance layout on
the CPU. GameHost, Engine Core, build policy, unknown paths, empty diffs
and manifest-only edits select the broad CPU set. It contains the debug CPU
tests from `contracts`, the default Player library and all of these targeted
steps from the [registry](../scripts/verification.json). Release, ignored and
resource-dependent steps are excluded. Missing or unavailable selected tests
fail the check. The [stage matrix](ci.md#stage-boundary) keeps the full
workspace, feature, package and platform checks.

The opt-in Rust P0 checks are queue-only: `rust-p0-sdk`, `rust-p0-journal` and
`rust-p0-control` explicitly run their new ignored Editor tests in Release with
`rust-prototype-observation`. `rust-p0-team`, `rust-p0-stale` and `rust-p0-cancel`
run existing negative controls on that same executable. The reviewed `rust-p0-*`
queue route supplies isolated output, source provenance and process role; do not
run these profiles directly against author data. A missing capability, empty test
selection, changed binary or failed journal blocks timing. See the [P0 contract](rust-prototype-p0.md).

[Editor diagnostics](editor-diagnostics.md) is a separate bounded route using a supplied
normal executable, generated fixtures and validated native captures; it does not build an Editor.

Submit `external-sdk-contracts` with author `sdk` to build two independent Cargo projects on a fixed SDK. The consumer tests cover component edits, invalid values, a failed write with retry, concurrent publication and a key event through the Player HUD. The check hides the project sources and SDK before launching the sealed applications. It verifies isolation and rejects incompatible packages. For the separate window check, submit `external-sdk-window` with the same author and commit. Inspect the object colors in the relocated A, B and A-data packages.

Use `external-inspector-contracts` to pass a component sheet through the Editor executable without opening a window. The game packer verifies the returned proposal before producing a new package. Check that the game executable stays identical, only the expected coordinate changes and an incompatible source fails. This route does not test the native Inspector window. None of these checks measure presentation latency or performance. See the [external SDK contract](external-sdk.md#component-inspector).

`player-controls-contracts` exercises the ordinary Player with G1, Puzzle and ARPG callbacks installed together. It includes refusal of callbacks for a missing or already registered owner. This check runs without a native window.

For the edited G1 delivery, run `g1-edited-package` with author `async-saves`. It creates a fresh Full project, paints one wall at (1, 1) in First Seed through the grid editing API, saves, reloads and exports. The check verifies the wall in the sealed game, compares both save modes and plays the ten catalog solutions through headless Player. It reopens the second level after one move and the completed campaign. The unedited `async-save-package` remains the timing fixture. Check controls, display, sound and restoration in a [local playthrough](product-roadmap-checks.md#local-g1) before MAU. Verify [clean Windows delivery](product-roadmap-checks.md#clean-g1) separately before public release.

The Full pin check requires every tracked Rust source and Cargo manifest under `crates/` in the editable `files` inventory. Before editing First Seed, the delivery check also exercises the minimal native source copy. Omitting the declared G1 example from that copy or its manifest fails the check.

Use `inspector-edit-contracts` for component drafts, linked templates and the cost of updating the same selection while an inactive scene grows. Use `authoring-gesture-cost` for raw pointer input in the graph, scene drags, Undo and cancellation with a missing preview dependency. Both routes run in Release without a desktop window. Timings cover CPU work through the indicated operation and exclude display latency.

<a id="запуск-и-окружение"></a>

## Launch and Environment

The Python scripts require Python 3.9.17 or newer with `tarfile.data_filter`
and use the standard library. CPython 3.9.17 backported the extraction filter
used to restore DXC. Early patch releases of Python 3.10 and 3.11 also need
the backport. CI uses Python 3.12. [CPython 3.9.17 changelog](https://docs.python.org/release/3.9.17/whatsnew/changelog.html#library)

Verification profiles also require a configured native Rust/Cargo toolchain.
The launcher installs nothing and Cargo runs
with `--offline --locked`. Verify pinned tools using the existing
`scripts/bootstrap.ps1 -Json`; restoration remains a separate explicit operation.
On Linux, source the existing `.tools/linux-x86_64/env.sh` and check the conditions in the
[Linux guide](linux-support.md). The launcher inherits the toolchain and normal loader
environment, including legitimate DXC `LD_LIBRARY_PATH`; it does not configure them again.
The Windows wrapper for new profiles also does not replace `CARGO_HOME`: if the ready
offline registry is in `.work/cargo-home`, before running set
`$env:CARGO_HOME = (Resolve-Path .work/cargo-home).Path`. Use the actual
installed cache; Cargo diagnoses missing packages, rather than fixing them
through downloading or cleanup. Tests that compile Custom SDK workers or read
their offline dependency sources check the selected Cargo cache once per test
process. If dependencies are missing, each affected test reports its reason and
the `cargo fetch --locked` preparation command. CI requires those dependencies
and fails if an SDK test reports a cache skip.

```powershell
$python = 'C:\path\to\python.exe'
.\verify.ps1 -List -Python $python
.\verify.ps1 -Profile contracts -Plan -Python $python
.\verify.ps1 -Profile quick -Python $python
```

`-Python` takes precedence over `MODULE_ENGINE_VERIFY_PYTHON`. The wrapper then checks
available Python/py. WindowsApps aliases are not launched; a personal Python path
is not stored in the repository. `-Plan`/`-List` do not run Cargo/bootstrap or create
run directories. Direct Python execution uses the same CLI:

```sh
python3 scripts/verify.py --list
python3 scripts/verify.py --profile native --plan
./verify.sh --profile quick
```

`MODULE_ENGINE_VERIFY_PYTHON` can also specify the shell wrapper's interpreter.
Direct `verify.py` defaults to `quick`; **old wrappers without
arguments retain the previous heavy legacy suite**.

<a id="профили"></a>

## Profiles

| Profile | Scope | What it does not confirm |
| --- | --- | --- |
| `quick` | `cargo fmt --all -- --check`, all lib tests of `module-engine-core` and `module-engine-project`. | Not the workspace, Editor, Vulkan runtime, secondary Custom builds, or ignored acceptance. Cold compilation can still be slow. |
| `contracts` | Quick plus [system access](module-execution.md) with `system-access-checks` in Core, ARPG, Rapier, Puzzle and the legacy external system test, Cargo product selection, Inspector and workflow preservation, diagnostic personal-path isolation, G1/ARPG [collision replay](physics-rapier.md#verify), [AABB and Rapier slot coverage](physics-rapier.md#axis-aligned-box-physics), Kira mixing and editor transform/picker contracts. | Headless. Use the explicit loopback and picker checks for device and desktop evidence. |
| `perf-cpu` | Sequential native Release R1.4, R1.9 and G1 timing probes with machine-readable metrics. | Use the paired comparison for a regression verdict. Desktop, GPU, audio and storage IO have separate checks. |
| `perf-cpu-module-boundary` | Paired Release executor timings for JSON and typed module data at 8, 64 and 512 neutral counter nodes. | Baseline measurement with an equivalence check. Reports the median and range of per-batch tick timings. |
| `perf-cpu-custom` | The `perf-cpu` probes plus 300 timed Host ticks through a real Custom Rust worker, after warmup. Mean and p95 block paired regression acceptance. | Uses a native SDK and a headless Host with services disabled. Use `scripts/perf_cpu.py --profile perf-cpu-custom` for a comparison against a baseline with the same probe. |
| `script-runtime` | Runtime registration and compatibility, relocated Custom Rust, presentation and preferences rollback, sealed Team policy, an archived project round trip and Editor Stop/Play reuse and Apply Rust. | Requires the native SDK and offscreen Vulkan for the relevant fixtures. The two menu instances use separate workers, including a scheduled module with a different ID. |
| `module-parity` | G1 and ARPG collision replay and offscreen Host/Vulkan parity on Windows and Linux. Windows also checks the pinned R1.5 event stream and reference Game and exported Player frames. | The replay hash and Windows golden frames are platform-specific. Use the separate routes for desktop interaction and performance. |
| `clippy` | Strict Clippy on all workspace targets and features, followed by the default Release Editor binary. Both passes use `-D warnings` and the pinned native toolchain. | No formatting, tests, or runtime checks; not engine or delivery acceptance. |
| `feature-subsets` | Six single-game Editor/Player builds, three Editor profiles, eight headless Player service combinations, and Player with glTF. Checks normal/build dependency graphs, hashes native executables and reads the installed Editor catalogs. Creates and rechecks an empty project with `authoring-min`. | Builds, catalog checks and neutral CLI authoring. No runtime, GPU or audio-device acceptance. |
| `render` | glTF import, CPU graph and cache checks, native DXC, offscreen Vulkan, and Editor FXAA authoring. On Windows it also captures the post-effect and character fixtures and checks package replacement and standalone export. | The sample's native Editor interaction uses [the separate window route](local-queue.md). Production delivery and performance require their own acceptance. |
| `native` | Five explicit ignored tests: Stop/reuse, slow-UI/hot-apply, native linker, cache context, and Windows executable spellings. | Not desktop benchmark, screen latency, Full export, or strict 60 FPS. A Windows-only test is marked `skipped` on Linux, not passed. |
| `native-tools` | Three native linker/cache/executable-spelling checks from `native`, without GameUI or GPU. | Not full `native`; a Windows-only test is marked `skipped` on Linux. Used by Windows CI. |
| `export-reproducibility` | Builds two independent Release Editors and exports the same active Custom scene from two isolated source and target roots. | Windows only. Archives both Player manifests and raw workers, both Team Editor binaries, and the actual standalone Player menu evidence. |
| `package` | Two ignored `game_package` checks: native target modes and concurrent immutable snapshots. They build minimal Cargo fixtures and execute their products. | **Not a real Full/Team/Player game export, relocation, or full delivery acceptance.** These CLI checks remain a targeted/legacy route. |

Linux CI also runs `native-window-acquire-recovery` under Xvfb with Mesa and Khronos validation. It interrupts recording after swapchain acquisition, retries after a fence reset without submission, and checks shutdown following an error. After recovery, a clipped rectangle must cover exactly the expected pixels at 100% and 150% scale, including the last row and column. Windows can run the same test explicitly on a Vulkan desktop.

<a id="module-parity"></a>

Inspect `python scripts/verify.py --profile module-parity --plan`, then run the same command without `--plan`. The profile requires Vulkan and DXC for the scheduled offscreen check. A missing capability fails the run. On Linux the plan explicitly skips the Windows replay and export steps. Linux native CI runs the shared collision and Host/Vulkan checks on Mesa.

The [R1.5 runner](../scripts/verify-r15.ps1) checks `game-project.json`, both input tapes and the ordered event stream against [the recorded hashes](../scripts/r15-replay-baseline.json). It saves the tapes, event logs and rollback result under `outputs/r15`. The Windows delivery check verifies the pinned animation frame and compares Game and separately executed Player PNGs, including the selected glTF and Bone sway providers. Those artifacts go under `outputs/verification`. The [Windows queue route](local-queue.md) retains both sets.

The `clippy` profile is explicit and independent: `contracts` still runs formatting
exactly once, and it adds no steps to the legacy suite. Run
`python scripts/verify.py --profile clippy --plan`, then
`python scripts/verify.py --profile clippy`. Planning is process-free and leaves
`{native_host}` unresolved. Execution checks the actual `rustc -vV` release and
native host against `toolchain-manifest.json` on Windows or
`scripts/linux-toolchain.json` on Linux before Cargo metadata; a mismatch fails.

`module-engine-vulkan` denies `clippy::undocumented_unsafe_blocks` for every
target. The native presentation bridge, Windows file dialogs, and Host wait
modules enforce it as well. Each safety comment identifies the lifetime,
ownership, and synchronization requirements that apply at the call site.

The Editor's verification commands and native capture support are built with
`--features verification`. The launcher selects this feature for Editor tests,
and both legacy wrappers enable it for their Editor commands. Build ordinary
Editor packages without it. The `bench` feature still enables the separate
native S1–S5 benchmark route.

The `verification_cli` integration test runs the actual Editor executable.
CI runs it with `verification` in the workspace suite and separately in the
default Release build. The enabled `--self-check` must write a passing CPU
report. The default Editor must exit with the feature requirement and leave
the report directory absent.

On 25 November 2026, matched Windows x64 Release builds using Rust 1.99.0
measured 37,123,584 bytes with default features and 38,485,504 bytes with
`verification`, a difference of 1,361,920 bytes (3.54% of the feature build).
Both use the same development source digest
`ec5bc2b26b2a8e620d4bc684e75c7a2ac1641dd3dd75e13fbd200fd895f530ec`.

Checks run sequentially. For Rust tests, the launcher first obtains
`cargo metadata`, then `cargo test --no-run --message-format=json` for the selected
package/target. `contracts` uses a normal test build; `native` and `package` use
release. The actual native host is explicitly specified through `--target`; a different explicit
`CARGO_BUILD_TARGET` is rejected. The target directory comes from Cargo metadata,
not an assumed `target/debug` or `target/release` path.

The direct test executable is selected by package ID, canonical manifest, target
name/kind, and `profile.test=true`. Requirements are a successful Cargo process, exactly one
`build-finished.success=true`, one distinct executable, and an existing native
PE/ELF inside the target directory. `fresh=true` is allowed. The path and SHA are recorded;
file substitution between steps is rejected.

The test binary runs **directly in the normal loader environment**, not through
`cargo test` or `cargo run`. Exact tests first require a unique
`--list --ignored --exact <name>` result; zero tests never counts as
success. After execution, the libtest summary is checked against the discovered set. This
preserves the important Stop/reuse condition from the [previous loader check](archive/postfix-p2-fixes-20261016.md).

<a id="vulkan-dxc-capabilities"></a>

## Vulkan and DXC capabilities

The `render` profile checks shader dependency and graph contracts on the CPU,
compiles HLSL in tests marked for DXC, and executes Vulkan tests on a compatible
Vulkan 1.3 device. An adapter must expose dynamic rendering and a graphics+compute
queue. A software Vulkan device can meet the offscreen requirement.
Tests which build their own sealed Player shaders still need DXC during setup.
The allocation rollback test needs Vulkan and DXC for its recovery render.
Shader compilation and reflection
tests can run with DXC alone. Both GameUI scenarios in `native` need Vulkan and DXC.
Its linker, cache context and Windows executable spelling checks run independently.

A preflight uses the renderer's native initialization and the compiler's actual
selection and `--version`. A missing capability records the test and its reason.
A step with only skipped tests has status `skipped`. In a mixed step,
`test_skips` lists skipped tests and `passed_count` counts executed passes.
An invalid configured compiler, shader rejection, Vulkan API failure after
successful preflight, libtest failure and validation errors remain failures.
Use `--require-capabilities` (`-RequireCapabilities` in PowerShell) to fail on
a capability skip, as Linux CI does for the offscreen hardware route. Platform
skips retain their existing behavior. Serialized Editor verification drains
its worker and GPU retirement jobs before checking validation through teardown.
The validation error count is process-wide. With parallel GPU tests, an error
can be attributed to a neighboring test. Local Linux runs used Mesa in WSL.
The PR workflow checks the native Linux runner.

The wrappers without arguments still run the legacy suite.
The Windows route calls `cargo.exe` directly and forwards `--` to Clippy and
`cargo run`. Both wrappers show capability skips in the console, including the
dependent Windows CLI checks, and continue
with the CPU checks. The optional Windows desktop benchmark requires its actual
runtime capabilities. Bootstrap restoration remains explicit.

<a id="isolated-source-fixtures"></a>

## Isolated source fixtures

Workflow and personal-layout tests create an owned temporary source installation,
copy the real files from the required native inventory, and seal it through
`write_full_manifest`. The normal distribution detection and project binding must
select that installation and grant Full authoring before the scenario runs.
Workflow projects and their Engine installation use sibling directories, so Save As
copies only the project. Cleanup belongs to the test that created the directory.

These file-command fixtures do not compile a game or Custom worker. Native and
package checks continue to use their actual source/toolchain contexts. Checkout
package metadata is not refreshed by the fixtures; an old or incomplete inventory
still fails the production source check. This prevents unrelated checkout metadata
from masking Save As, history, Recent, and personal-settings assertions in CI.

## Build and test timing

[Build/verification performance](build-verification-performance.md) separates Cargo
compilation/linking, direct tests and launcher/observer costs. Its local target-cold
and repeat reports do not establish hosted cache benefit or Editor cold-start.

## CI

Each OS runs workspace, Release Editor, Clippy, contracts, minimal Player and feature subsets as separate jobs. Selected native and package jobs also run in parallel. The required check verifies each job result against the plan.

The `mf17-jobs-access` contract runs with `system-access-checks`. It verifies
that an otherwise permitted live ECS write rejects and rolls back the tick
when the system passes the write into a job.

[GitHub Actions and the required check](ci.md) run separate `contracts` and `clippy` plans/checks on Windows and
Linux for source changes, including native/package routes. Documentation-only PRs use the link and roadmap checks. Before offline
checks, CI explicitly restores pinned Rust with `rustfmt`/`clippy` and locked dependencies. Enforcing
merge requirements needs an applied branch rule; having YAML is not
proof of a first successful hosted run or configured protection.

<a id="проверки-свойств-inspector"></a>

## Inspector Property Checks

Three `game_ui::tests::inspector_generated_*` tests in
[game_ui.rs](../crates/editor/src/game_ui.rs) are included in `contracts` as separate
exact tests. This is a finite reproducible matrix without a new dependency:
six keys (`literal.key`, `0`, empty, `/~`, `a/b`, `a~b`) and eight payloads
(null, bool, number, string, empty object/array, nested object, and mixed array).

- 48 cases check that Apply without editing preserves the authored document
  and does not rename an existing local opaque member after save/reopen.
- 48 cases check the absence of a local delta for inherited data and
  receipt of future prefab/defaulted-field changes after save/reopen.
- Three positive controls check a real registered edit, preservation
  of an existing override, and an intentional local opaque-aggregate edit.

They use real egui Apply, production save/read, and document-contract
validation. Expectations are the original authored document and explicitly specified subsequent
values; tests do not reproduce the flatten/merge/ownership algorithm. The
`get(key)` check distinguishes present null from an absent member; inactive unknown
payload and neighboring namespace `foo.bar` must survive. A positive edit
control prevents accepting a no-op Apply as successful verification.

The matrix is not random fuzzing and does not prove all possible JSON or
Assets operations. For a new defect, add its minimal case and extend
the corresponding property while retaining existing typed-reference/default checks.

<a id="сохранность-save-as-и-файловой-истории"></a>

## Save As and File History Preservation

Three exact tests `app::editor_workflow::workflow_tests::preservation_*` in
[editor_workflow.rs](../crates/editor/src/editor_workflow.rs) use real
commands, worker, save/read, and file history. The matrix is finite, without fuzzing or
new dependencies:

- 18 cases: six exact keys/values and binary payloads through Cancel,
  an occupied destination resource, and successful Save As. They check original bytes,
  dirty JSON, Play/history/Recent, opaque payload, stable asset ID, and Engine binding.
- Four Rename/Delete × Undo/Redo cases: JSON publication failure must roll back
  files and preserve history. The only permitted staged recovery JSON
  is compared with the candidate; retry after restoring the path must pass.
- Six history-branching cases: Rename → Undo → Delete prevents returning
  to the discarded branch through Redo. Stable IDs, unknown/null payload,
  binary bytes, the neighboring resource, and original binding are preserved.

Expectations are the original document, saved bytes/hash, and strict reopen,
rather than repeating the rollback algorithm. Successful Save As is a positive control.
Four existing `workflow_tests::save_as_*` tests also belong to `contracts`:
picker error, same-path publication failure, copy, and invalid JSON.

This does not cover crash/power-loss recovery, every possible I/O failure, or GUI dialogs.
A resource conflict checks rejection before publication, not rollback of partial completion.
Actual write failure is separately checked in Undo/Redo. On WSL/DrvFS, Full fixtures
are slower; the limit for the two large matrices is 300 seconds, without changing product watchdogs.

<a id="выбор-по-изменению"></a>

## Selection by Change

| What changes | Initial route | Additional evidence |
| --- | --- | --- |
| Only neutral Core or Project data/history | `quick` | Targeted regression for the changed contract. |
| Inspector, schemas/defaults, prefab, authored JSON | `contracts` | A separate scenario for new UI behavior; four previous regressions do not check every window. |
| Save As, Assets, and file Undo/Redo history | `contracts` | A targeted scenario for the new failure; bounded matrices do not replace other export/authoring contracts. |
| Custom compiler, toolchain, store, lifecycle/slow ticks | `contracts`, then `native` | Measurements without competing native/GPU/build operations; desktop/cold-start are checked separately when those requirements change. |
| Cargo product selection or Player packaging | `contracts`, then `package` | For changed export/delivery, separate Full/Team/Player acceptance of the real game. |

This is an initial set, not permission to skip checking new behavior. For a
fix, reproduce the error first; after editing, repeat that scenario
and affected contracts. Repeating the entire legacy suite after a documentation edit
or a successful small test change without a new reason is unnecessary.

<a id="inventory-ignored-tests"></a>

## Ignored Test Inventory

The registry gives each `#[ignore]` test a purpose and either a profile or
manual execution instructions. [Verification registry](../scripts/verification.json).

- [Rust prototype controls](rust-prototypes.md) use the Windows queue route `rust-prototype-routes`. It runs the ignored Player integration test on isolated profiles, then validates both replays. No default profile runs the probe.
- `runtime_delivery::tests::emit_stage4_software_inactive_vulkan_fixture` — only
  fixture preparation; requires a new absolute `MODULE_ENGINE_STAGE4_FIXTURE_PATH`.
- `compat_tests::audit_slow_custom_catchup_wall_time` — historical diagnostics;
  not a gate for new behavior or performance.
- `app::panes::tests::g1_team_registered_palette_pointer_apply_history_save_preserves_frozen_execution`
  requires an actual exported Team delivery in `MODULE_ENGINE_TEST_TEAM_ROOT`.
- The native Kira loopback test in `module-engine-host-services` requires the
  `audio` feature and a quiet output with a verified monitor. It plays bound
  WAV, OGG, MP3 and FLAC cues through the production backend and compares 16
  warm output estimates against 50 ms. The [queue](local-queue.md) has named
  routes for the default WASAPI output and the virtual WSLg output.
- `tests::diagnostic_long_attempt_and_idle_cpu_cost` in `module-engine-g1` runs
  through the explicit [`perf-cpu` profile](#perf-cpu) on an uncontended stand.
- `tests::diagnostic_loaded_history` runs separately through the `g1-idle-history`
  queue route. The exact Release test covers 10, 1,000 and 10,000 prior moves,
  with separate simulation and first snapshot timings. It has no renderer or
  disk service. Keep its samples separate from the paired `perf-cpu` results.
- The two [R1.2 integration cases](ecs-world.md#r12-verification) run sequentially
  from the Full checkout. They compile Rust workers for the migrated game
  round trip and the standalone Player export.
- The manual R7.1 Vulkan integration test checks GameHost playback and static
  import with pinned external Khronos GLBs and a new evidence directory.
  [R7.1 playback procedure](content.md#gltf-animation).

These six G1 checks retain their separately recorded execution and scope in the
[G1 delivery](archive/g1-delivery-20261027.md) and [continuation](archive/g1-verification-20261101.md).
See the individual profile or manual instructions in the registry for current execution.

- The [two R6.1 checks](physics-rapier.md#verify) compile Custom workers and
  measure the complete Rapier step. Run both separately without competing
  builds, with the S2 budget scored in Release.

The registry does not provide an arbitrary `--step` that could silently enable the emitter.
For each new ignored test, record its purpose and select a profile or an explicit exclusion.

<a id="сохранность-сериализация-и-результат"></a>

<a id="native-pickers"></a>

### Native picker and transform checks

`r64-scene-transforms` runs the Editor geometry and gesture suite, including small and singular parents, reflection, shear, and both gimbal-lock poles. Core tests check row-major storage and XYZ rotation order. `r64-dialog-paths` tests Unicode directory hints, absent directories, exact Save As paths and cancellation without opening any windows.

The desktop probe opens the production pickers for Open, Save As, folder selection and Import. Follow the test log to select the disposable files and folder. Save As covers a new name and both declining and confirming replacement of an existing path. The final Open is cancelled. The probe also checks fixture bytes and the working directory. On Linux, have an XDG Desktop Portal file chooser or Zenity ready. Use the `native-dialogs` Windows route or the `native-dialogs-wslg` Linux route on the shared stand.

```sh
cargo test --locked -p module-engine-editor --features verification --bin module-engine-editor native_dialogs::tests::native_dialogs_choose_and_cancel -- --exact --ignored --nocapture --test-threads=1
```

## Preservation, Serialization, and Result

Each run creates a new `outputs/verification/<UTC-time>-<nonce>/` with
`result.json` and separate stdout/stderr logs for every command. Launcher-owned
TEMP/TMP/TMPDIR point to a unique short `.work/v/<run-token>` only in the child
environment. Existing tests may create their own isolated fixtures
in `.work/test-temp` and use caches according to their contract. A short TEMP
reduces nested MSVC object paths; the resolved path must remain within the checkout,
and the actual `temporary_directory` is recorded in the report. `--output-root` is allowed only inside this checkout's
`outputs`; existing reports are not overwritten.

One OS file lock, `work/verification/launcher.lock`, serializes all executions
of the new launcher in this checkout, including shared GPU/native setup and
competing build steps. If the lock is occupied, a second launch exits with an explicit
error. The OS releases the lock when the process closes; the stale file need not be deleted.
This lock **does not block legacy wrappers, external programs, or manually invoked
Cargo**. Continue running native/GPU/timing scenarios without such competitors.

Before and after steps, the inventory of root JSON, `assets`, `game-assets`,
`.user`, `.history`, `.asset-history`, and `.asset-trash` is checked. New/changed/deleted
protected files mean failure. The launcher does not reset, clean up, or
automatically restore user data. This monitors changes; it is not a filesystem
sandbox, and does not protect external linked resources beyond these directories.
Selected tests themselves use their own fixtures, not authored game JSON.

The report records UTC timestamps, profile/scope, SHA of registry/launcher/wrappers, available HEAD and
a digest of tracked dirty diff, native host/toolchain, commands/cwd/exit codes/timeouts,
logs, selected executable paths/SHA, and test names. If Git is unavailable, a
snapshot error is recorded; untracked source is outside the dirty-diff digest. The protected author
inventory is recorded separately. This is not new certification of a published EXE.

Statuses `passed`, `failed`, `skipped`, and `not_run` are distinct. After an error, subsequent
steps do not run; a platform skip contains a reason. A preflight error leaves
steps `not_run`. A nonzero exit or missing program cannot inherit
success from a previous process. On timeout, only the process tree started by the launcher
is terminated; cleanup results are recorded. Windows uses `taskkill /PID /T`,
Linux its own process group; this does not manage unrelated processes.
`--timeout <seconds>` is an explicit per-command limit, including compilation; it does not
change the product's internal watchdog. The default build timeout is 1200 seconds; test
timeouts are specified in the registry.

<a id="perf-cpu"></a>

### Headless CPU performance

`perf-cpu` runs the existing R1.4 fixed-tick/Host step, R1.9 S3 motion, and
G1 1,000-move/300-idle-tick probes as exact native Release tests. Every
test records one `MODULEENGINE_PERF\t<step>\t<metric>\t<value>` line per timing.
The registry specifies the complete inventory and whether each timing
blocks a paired verdict. The launcher rejects missing, duplicate, unknown,
nonpositive, or nonfinite values and stores timings in `steps[].metrics`
in `result.json`. The standard report summarizer prints them.

```powershell
./verify.ps1 -Profile perf-cpu -Plan
./verify.ps1 -Profile perf-cpu
```

```sh
./verify.sh --profile perf-cpu --plan
./verify.sh --profile perf-cpu
python scripts/perf_cpu.py --same-build --output outputs/perf-cpu/aa
python scripts/perf_cpu.py --compare <baseline-sha> --output outputs/perf-cpu/ab
```

A single profile pass records timings. To decide whether a change is within
noise, compare on an uncontended stand. A/A reuses one set of test
executables and requires `same` for every blocking metric. A/B builds the
two sides in Release with separate target directories, prewarms them,
and interleaves five pairs. It follows the
[paired bench rule](bench.md#not-worse), with a 5% timing floor or twice
the measured baseline range divided by its median, whichever is higher.
A blocking result near the limit triggers one additional five-pair series
starting with the candidate. The R1.9 isolated operations are tracked
diagnostics. Whole fixture timings and G1 move/idle mean and p95 block.
The comparison writes `comparison.md`, `comparison.json`, per-pass results,
raw logs, source/tooling digests and the exact test executables. Headless
fixtures open no audio endpoint.

By default A/B uses a detached base and the current candidate checkout.
`--candidate <sha>` selects a detached committed candidate. To compare
two matching pre-profile probe versions, `--instrument-from <sha>`
applies the same emitter-only change from the tooling checkout in the
two disposable worktrees. The route checks the original probe files
against that ref and records the patch, measured source inventories and
tooling SHA separately from the two runtime commits. See the
[local Windows queue](local-queue.md) for the preserved MF-3b comparison.

<a id="perf-cpu-module-boundary"></a>

### Module data boundary

Run `./verify.ps1 -Profile perf-cpu-module-boundary` on Windows or
`./verify.sh --profile perf-cpu-module-boundary` on Linux. On the shared
Windows stand submit `perf-cpu-module-boundary` through the local queue.

Both paths run the same ordered graph through `SystemExecutor` and
`dyn ExecutableSystem`. The graph has 8, 64 or 512 counter nodes. Each node
increments all eight fields of the same fixed-size shared counter payload.
The JSON route decodes and publishes the portable envelope at every node.
The typed route uses `register_tick_data` to decode once at tick entry and
publish once at tick end. The test checks the expected counter values after
warm-up and each timed pair and compares the published portable data.

Each path warms up for 64 fixed ticks. Then ten pairs alternate which path
runs first. Each sample divides elapsed wall time for 128 whole executor
ticks by 128. The report records the median, minimum and maximum of those
batch means in microseconds per tick. Raw batches remain in the test log.
The timing includes checkpointing, scheduling, dynamic dispatch and
publication, with an empty world and no gameplay, rendering, audio or
workers. These timings describe the measured payload and schedule on the
recorded stand. The separate profile leaves the existing CPU gates intact.

<a id="mf-02-baseline"></a>

#### MF-0.2 baseline

Pueue task 311 measured commit `d39711eb91ad44273a3e7eefc4f3056a10de356e`
with source digest `e5e3a7ac71efbdb5b05bc7654d2bd7d918eda8b8b5ded947eba4ed9564250145`.
The stand used Windows build 26300, Ryzen 9 3900X (12 cores, 24 logical
processors), AMD Ryzen Balanced, and Rust 1.99.0 Release for
`x86_64-pc-windows-msvc`. The command was
`python -B scripts/verify.py --profile perf-cpu-module-boundary --output-root outputs/verification/module-boundary`.
The test executable SHA-256 was
`a0d8d1750dbfac99733106c8d8c2c9c4d5f09b24a99416e6663f1c5f656d05d2`.

| Nodes | JSON median [min–max], µs/tick | Typed median [min–max], µs/tick | Typed / JSON median |
| ---: | ---: | ---: | ---: |
| 8 | 3.784 [3.659–4.376] | 16.925 [16.443–17.792] | 4.47 |
| 64 | 24.218 [23.830–25.352] | 29.251 [28.444–30.034] | 1.21 |
| 512 | 191.181 [186.538–202.297] | 131.501 [129.097–135.645] | 0.69 |

The first successful run, Pueue 310 at `4044af643112f56d0733ef0a89fd512f40162058`,
showed the same ordering at each workload. The typed route took more time at
8 and 64 nodes and less time at 512. The timings include the executor's
transaction and the conversions at its boundaries. Raw batches, the verifier
result, machine settings and the exact executable are preserved with the
Pueue report.

<a id="legacy-и-performance"></a>

## Legacy and Performance

`verify.ps1` and `verify.sh` without arguments retain the legacy suite and
check Python before tests. The same preflight applies to
`verify.ps1 -NativeBenchmarks` through bootstrap. The normal release Editor comes from CargoJSON with
identity/unique successful product and native PE checks rather than a manually constructed path.

The legacy `-NativeBenchmarks` flag runs
the entire previous suite, then native Editor/Player benchmarks on the selected legacy
project; its historical outputs are reused. This legacy route does not
automatically gain new author-file guards, timestamp reports, or the lock. Editor
benchmark requires an isolated Full package: creating Editor may write Recent.
For strict acceptance, use a separate verified Full package/environment and
targeted normal executable commands from the relevant report; do not run
the legacy benchmark on the only authored project.

A single legacy script exit 0 does not confirm Player `target_met=true`: read
`native-frame-report.json`. The distinctions between functional completion,
`measurements_valid`, cold/prewarmed, hardware/software Vulkan, and strict cadence remain.
New native/package profiles also do not complete the open goals from
[current-status](current-status.md).

<a id="проверка-launcher-без-cargo-и-gpu"></a>

## Launcher Verification Without Cargo or GPU

```powershell
& $python -B -m unittest discover -s scripts -p test_verify.py -v
```

Fixtures are created only in `work/verification-tests`. Tests use synthetic
CargoJSON/PE/ELF, mocked test processes, and their own short Python children
for exit/timeout; Rust/Cargo/native engine are not launched. They check profile
isolation, the current ignored inventory, OS skip, selector failures, zero-test
rejection, normal environment, lock, failure reporting, and author-file preservation.
This is unit verification of the launcher; real profiles must pass separately in the
target Windows/Linux environment on the current source snapshot.

<a id="проверка-внедрения-16-октября-2026"></a>

## Rollout Verification on 16 October 2026

The work was performed on top of `c64bc34ffd28419cfd851838c16a2a48c9c2fcf8`, preserving
existing user changes. Stages were checked sequentially:

| Check | Result |
| --- | --- |
| Project context | Current contracts and open goals clarified; links and UTF-8/LF checked. |
| Launcher and wrappers | 18 Python unit tests; separate dispatch/legacy/shell fixtures and 20 mocked CargoJSON/PE cases. |
| Windows, routing stage | `quick`, `contracts`, `native` (5 tests), and `package` (2 tests) passed. |
| Linux Ubuntu/WSL, routing stage | `quick` passed: 102 Core + 59 Project tests. |
| Windows after new properties | `contracts` passed: 102 Core + 60 Project + 9 Cargo + 7 Inspector = 178 tests. Three Inspector tests ran 99 new scenarios. |
| Linux after new properties | `contracts` passed: 102 Core + 59 Project + 10 Cargo + 7 Inspector = 178 tests, including the same matrix. The platform-specific test set differs from Windows. |
| Defect sensitivity | Temporarily reverting to dot-path writes instead of exact members produced the expected failure on `key-0-null`; production code was restored byte for byte, then Windows/Linux contracts passed. |
| User work | All 11 initially protected files retained SHA-256, including `game-project-v4.json`, service data, and four previous EXEs. |

Commands, actual test executable/SHA, and logs are in separate
`outputs/verification/<run-id>/result.json`; run indexes and checksums
are collected in the rollout results (`outputs/development-rollout-20261016/acceptance.json`, local artifact, unavailable in the repository).
The Rust diff of this stage adds tests only; Cargo dependencies did not change.

The first manual Windows baseline without TEMP setup received access failures;
a repeat with local TEMP passed. New profiles use their own TEMP.
The Git Bash mock harness was also repeated outside the restricted sandbox after MSYS
failed to create a service object. These are preserved environment failures, not silently declared
successes. In WSL, file tests on `/mnt/e` are noticeably slower than on a native filesystem;
their duration is not an engine measurement.

Full legacy suites without arguments, desktop/performance benchmarks, and real
Full/Team/Player delivery acceptance were not repeated in this rollout. Linux
`native`/`package` were not run by the new launcher. Open cold-start/60 FPS and
hardware Linux goals are not completed by these checks.

## Custom worker latency diagnostics

The lifecycle verification distinguishes the 150 ms Custom exchange deadline from its outer snapshot wait. For the retained-input retry checks only, a latched fault in the expected or a newer epoch returns the original fault and acknowledgement context immediately: further simulation cannot acknowledge the input. A fault from an older epoch does not reject a pending explicit restart. A satisfied predicate still wins, including checks that intentionally expect a fault. This test diagnostic does not alter the worker deadline or establish the cause of an unexpected timeout.

The existing 240 ms fault-latch fixture also checks the immediate diagnostic against a real latched fault: the original error and acknowledgement context survive, and the outer wait is not consumed. The same fixture retains expected-fault and explicit-restart checks. This does not investigate or correct the initial 150 ms timeout.
