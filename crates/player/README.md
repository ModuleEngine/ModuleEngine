# Standalone Player

[English](README.md) | [Русский](README.ru.md) | [Documentation](../../docs/README.md)

This package contains the shared native Player UI and a separate executable. It
has no production dependency on the Editor or the Two Arenas project.

The default build enables no optional implementation. Select native packages
explicitly: `ui`, `arpg`, `puzzle`, `g1`, `vulkan`, `audio`, and `persistence`. A puzzle window uses
`ui,puzzle,vulkan`; it does not require ARPG or audio. `ui` enables UI callbacks
only for gameplay packages already selected. Installation includes neutral core
contracts and the small generic source rotation
example; installed metadata alone never activates an authored module.
`g1` selects the independent [Crate Garden](../project-g1/README.md) source
package; its finished-game UI is enabled when `ui` is also selected. Requested
audio and persistence still require their own native features.

Applications share `composition_at`, `composition_with`, `service_registry`,
and the UI's `run_host`/`run_benchmark_host`. The Editor can add source contracts
through the composition callback before metadata is synchronized. The Player's
ordinary dispatch paths select source UI callbacks by contribution ID.

Use `native_game_with` for a game that installs its own systems on top of Core
and the compiled native packages. It omits the stock spin example. Custom Rust
compilers, child workers and script nodes are retired. Legacy projects that
require them are rejected before execution. Keep `composition_with` when extending the stock
catalog. The same catalog must drive the packer and the game.

For a native game outside the stock catalog, use `run_host_with_ui(host, source)`
with a `presentations::UiContribution`. Its ID must match the only active
`GameContribution` in the host. A missing owner, a different ID or an attempt
to replace installed callbacks fails before window creation. The binding
belongs to one window and leaves Editor and benchmark registration unchanged.
The [external counter](../../docs/external-sdk.md) uses this path.

Construct a GUI-bound host through `ui::prepare_host`, then pass the returned
host to `run_host`, `run_host_with_ui` or `run_benchmark_host`. On Windows, preparation runs on a
joined scoped thread: MSVC discovery may initialize COM as MTA, while winit's
window thread requires STA/OLE. Preparation errors are returned unchanged;
an unwinding preparation panic becomes a startup error after owned resources
are dropped. The window keeps drag-and-drop support. On Linux the factory runs
directly. Editor play/benchmark and standalone play/benchmark use this boundary;
headless package checks do not create a window.
Ordinary interactive Player uses the accepted authored document's game name as its
window title. Status-aware source UI receives current service/error diagnostics
and can request a capability-checked application close; the same UI embedded in
Editor receives no permission to close Editor. See the [UI contract](../../docs/game-ui-tools.md).

An exported package contains `player.json` schema 2, its authored format-4
project, the selected native executable, required assets
and sealed Vulkan artifacts when used. The manifest records exact
native features, the SDK data/API fingerprint, and SHA-256 file hashes. Launch
requires an exact compiled feature match and the project's exact active
module/schema/state/SDK lock. Normal reads perform no migration and never fill
missing pins. The Editor's metadata validator can inspect a smaller installation
without pretending that its all-feature binary is that selected Player.

## Native GPU presentation

Editor and Player use winit, egui-winit and the Vulkan painter on Windows and Linux. Scene, Game and detached panes use the window’s logical device. The graph publishes its RGBA8 output image in shader-read layout. The egui texture descriptor retains that image through the draw. Its fragment shader premultiplies each texel before filtering. Normal presentation requires no CPU pixel transfer or intermediate display copy. A rejected frame preserves the previous texture.

The Vulkan device admits two submissions on tier A with timeline support and one on the compatibility path. Player and the Editor Host each track one outstanding frame transaction. Four leased output images bound reuse independently of command slots. Admission returns `Pending(ticket)`. Polling publishes a completed ticket at most once. `Busy` admits no work. Software rendering can return `Ready(Frame)`. The previous image, identity, camera and provenance remain current until completion. A pending slot retains command resources, atlas and pipelines. Explicit CPU rendering and diagnostic captures may wait for readback. A conflicting CPU render is rejected while a native request is pending.

Cancellation discards publication and retains in-flight resources. Dropping a renderer transfers busy slots to the deletion queue, which checks the timeline or compatibility fences off the render thread. Shutdown drains the queue after renderer owners stop. `finish_gpu_retirements` reports registered and joined producers, completed and unconfirmed submissions, and failures. A timeout (30 seconds per queued producer), device error or failed retirement retains unconfirmed resources and the device pin. Discarded texture descriptors retire after the last referencing draw completes.

New async sources require separately bound checks and an independent conclusion in the [async report](../../docs/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](../../docs/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](../../docs/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.

```powershell
Player.exe
Player.exe --state-root <writable-profile-folder>
Player.exe --verify-package <package-root> <evidence-folder>
Player.exe --headless-check <package-root> <evidence-folder>
Player.exe --benchmark <evidence-folder> [--state-root <writable-profile-folder>]
```

Gameplay saves are synchronous by default. Add `--async-saves` once for
interactive play, either benchmark or the isolated G1 persistence check.
The game still serializes each snapshot. The background writer confirms
the current revision after publishing it to disk. For a preset replay,
`MODULE_ENGINE_BENCHMARK_SAVE_TRACE=1` records save phases and
`MODULE_ENGINE_BENCHMARK_MIN_TICK` adds a minimum tick to the frame targets.
See [background saves and replay limits](../../docs/player.md#async-saves).

Use `Player.exe --benchmark-preset <evidence-folder> [--state-root <writable-profile-folder>]` to measure preset headroom. It requires Vulkan Immediate, schedules new images as their inputs and GPU allow, and samples skeletal animation between real 60 Hz simulation steps. The previous `--benchmark` command retains scheduled presentation. Detailed profiling defaults to off for preset measurement. The report records the effective mode and the number of fresh window-present intervals exceeding 1000/144 and 1000/60 ms. These CPU-side present observations exclude physical scanout.

Profiled Vulkan frames report Host extraction, renderer preparation, command recording and queue submission as separate CPU intervals. GPU graph timestamps include compute skinning when it runs. New-frame present intervals and game tick timings have separate boundaries.

Interactive play and native benchmark accept the optional `--state-root` once
with an explicit writable profile location. Without it, requested persistence
uses the application's per-user data location; there is no fallback to writing
beside the package or into its assets. This selects external state, not another
package root, compiler root or authored document. The verification commands
`--verify-package` and `--headless-check` reject `--state-root`.

For [gameplay saves without a renderer](../../docs/player.md#headless-saves),
use `package::build_headless_save_host` with an explicit isolated profile.
The G1 diagnostic `--persistence-check` requires a marked test profile and
exercises this separate path. Neither audio nor player preferences start.

Automatic lookup tries `LOCALAPPDATA`, `XDG_DATA_HOME`, then `HOME`; empty or
nonabsolute values are skipped. The first two use `ModuleEngine/profiles`,
while `HOME` uses `.local/share/ModuleEngine/profiles`. If no absolute candidate
is configured, persistence reports a configuration error instead of using the current
directory. This does not change explicitly chosen `--state-root` paths or
guarantee write permission; actual storage errors remain visible.

Normal launch and native benchmark locate `player.json` only beside the
executable. Verification accepts an explicit package root, advances three real
fixed ticks, and reports actual state and rendering statistics; the rendered
check also saves a 960×540 PNG. Headless verification reports `frame:null` and
constructs no renderer or optional service. Package execution uses no source
checkout locator, compiler root, or Editor distribution policy. Vulkan requires
the package's `.spirv` directory, so a missing artifact fails instead of falling
back to source compilation.

The existing native benchmark retains its 30-frame warmup, by default 120 UI samples and
120 distinct completed game frames, physical 1920×1080 requirement, 45-second
watchdog, and unmodified twenty-enemy workload criterion. The measured data and
any unmet target are reported directly; a different project does not satisfy
that workload criterion merely by rendering quickly.

For a longer real-input diagnostic, set `MODULE_ENGINE_BENCHMARK_FRAMES` to an
integer from 120 to 2400. Both UI and distinct-frame counts use that value;
warmup and the watchdog remain unchanged. Reports include per-sample game
status/input flags and final source-owned diagnostics. A different game needs
its own workload assessment from those records; the historical ARPG
`target_met` field is not a G1 acceptance gate.

For a game that opens into a menu, set `MODULE_ENGINE_BENCHMARK_ARM=manual`.
The ordinary game and controls remain active with a visible F9 waiting notice;
no benchmark warmup, samples or completion counters advance before a fresh F9
press. F9 arms once: collected callback/frame/timestamp/provenance history is
cleared, the measurement clock starts, and the unchanged 30-frame warmup begins.
A later F9 cannot reset a running measurement. Frames completed before arming
cannot enter its measured series. No game actions, state changes or workload
filters are injected by arming. The operator must establish the intended game
and workload with normal controls before pressing F9.

Unarmed waiting has its own 120-second deadline and produces an explicit
incomplete report. After arming, the existing 45-second measurement watchdog
applies. Reports include `arming_mode`, `armed`, `arm_wait_ms`,
`manual_arm_deadline_seconds` and `measurement_watchdog_seconds`. Omission of
the variable, or `automatic`, retains automatic historical counting; any other
value is rejected. Actual renderer/bridge counters remain cumulative owner
counters reported at the first/last measured observations; arming resets only
benchmark collections, not gameplay, services or GPU state.

This opt-in variable is read only by `--benchmark`; ordinary interactive play
has no benchmark F9 binding or waiting notice. `arm_wait_ms` begins at benchmark
window initialization and is not a process startup measurement. Keep an external
process-start timer for cold-start evidence. Raw `render_success_samples`,
`error_samples` and `window_visible_samples` preserve each measured callback's
flags independently of the historical twenty-enemy workload decision.

Native game poses may come from an active source-owned Core pose projection,
before Host interpolation and content expansion. They are genuine model changes,
separate from late color/material decoration. Their presence does not certify
frame rate: unchanged poses remain suppressed, unsupported transforms snap, and
render/projection failures retain the last-good frame. `service_diagnostics_final`
preserves final diagnostics from this Player instance, independently of another
Editor or CLI instance's audio/persistence results.

## Native menus and settings

Native applications can call `GameHost::set_player_menu` for an exact scheduled
system instance and `GameHost::request_player_settings` for validated local
choices. Invalid menu descriptions, owners or renderer choices preserve the
last accepted data. The existing native menu renderer and preference owner
remain separate from gameplay saves. Standalone `--settings-check` is a native package diagnostic, not a sealed-worker
test; see [Player](../../docs/player.md#native-settings-diagnostic). Native controller replay reads ordinary
system state; its baseline identifies native Two Arenas and does not reuse
Custom-worker performance measurements.

Native menu Choice actions are routed only through their accepted scheduled
owner and item binding. The host stages the bounded choice batch before a game
tick and publishes it only after a native tick commits. Rejected ticks retain
the previous choices and stored bytes. Gameplay events cannot impersonate the
reserved preference writer.
