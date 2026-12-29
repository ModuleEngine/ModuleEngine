<a id="самостоятельная-игра-и-проверки"></a>

# Standalone Game and Verification

[English](player.md) | [Русский](ru/player.md) | [Documentation](README.md)

Project working directory: `E:\ModuleEngine`. The authored example is stored in `game-project-v4.json` after [explicit migration into a copy](engine-profiles.md); the original `game-project.json` and previous `project.json` are preserved separately.

## Native GPU presentation

The window draws into a Vulkan swapchain with an RGBA8 or BGRA8 UNORM
surface format and the sRGB nonlinear color space. With GUI vsync on, the
shell prefers Mailbox and uses FIFO when Mailbox is unavailable. With it off,
the selection order is Immediate, Mailbox, FIFO. Resize recreates the
swapchain when the client extent or surface changes. The window pauses
swapping while its extent is zero. HDR output belongs to R10.2.

Player requests a redraw on game worker publication or window input.
Pending mailbox actions have a short retry. An idle timer lets Player check
for worker exit and keeps the benchmark watchdog responsive.

The report's `window_swapchain` records successful calls to queue present
and actual surface pixels. Its samples separate the CPU time through the
paint and present stages, consecutive swapchain submissions, and submissions
with a new game image. Software Vulkan worker requests have their own
counter. The effective mode reflects the modes observed during presentation.
The Bench pairing keeps its historical UI-observed frame interval. The
additional swapchain intervals end at CPU submission. Offscreen render and
readback timings are reported by their own routes.

Editor and Player use winit, egui-winit and the Vulkan painter on Windows and Linux. Scene, Game and detached panes use the window’s logical device. The graph publishes its RGBA8 output image in shader-read layout. The egui texture descriptor retains that image through the draw. Its fragment shader premultiplies each texel before filtering. Normal presentation requires no CPU pixel transfer or intermediate display copy. A rejected frame preserves the previous texture.

The Vulkan device admits two submissions on tier A with timeline support and one on the compatibility path. Player and the Editor Host each track one outstanding frame transaction. Four leased output images bound reuse independently of command slots. Admission returns `Pending(ticket)`. Polling publishes a completed ticket at most once. `Busy` admits no work. Software rendering can return `Ready(Frame)`. The previous image, identity, camera and provenance remain current until completion. A pending slot retains command resources, atlas and pipelines. Explicit CPU rendering and diagnostic captures may wait for readback. A conflicting CPU render is rejected while a native request is pending.

With a CPU Vulkan adapter, the interactive shell gives a completed graph image a chance to reach the shared queue before the next render for that producer. While an image of the requested size is still held and awaiting its UI draw, the producer returns `Busy` for up to 50 ms from publication. A successful UI submission releases the hold for that image in the root or a detached viewport. A new size or an expired hold allows progress when a viewport stops drawing. A stopped Game retries a busy submission on the regular Game presentation interval. The normal lease and fence rules still govern image lifetime.

Cancellation discards publication and retains in-flight resources. Dropping a renderer transfers busy slots to the deletion queue, which checks the timeline or compatibility fences off the render thread. Shutdown drains the queue after renderer owners stop. `finish_gpu_retirements` reports registered and joined producers, completed and unconfirmed submissions, and failures. A timeout (30 seconds per queued producer), device error or failed retirement retains unconfirmed resources and the device pin. Discarded texture descriptors retire after the last referencing draw completes.

New async sources require separately bound checks and an independent conclusion in the [async report](archive/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](archive/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](archive/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.

<a id="headless-saves"></a>

## Gameplay saves without rendering

Call `package::build_headless_save_host(root, profile, composition, accept)`
to run a packaged game with gameplay persistence only. It validates the sealed
files, compiled features, engine profile, SDK and application policy before
opening a slot. Supply an absolute path to an existing application-owned
directory separate from the package. Neither directory may contain the other.
The game must request `persistence.json` and the Player must include the
`persistence` feature. There is no automatic fallback to a user profile.
The host never starts the renderer, audio or preference storage in this mode.

The host writes synchronously by default. To select background publication,
call `with_async_saves()` before the first tick. Keep polling `poll_services()`
while `services.has_pending_effects()` is true. In both modes, check
`services.has_unsaved_effects()` before exit or reuse. A successful tick
can leave progress unsaved even when no operation is pending.

Inspect the service's `last_error` and `write_blocked` diagnostics on open
and after a refusal. An invalid read-only slot can already have an error
before the game tries to write. If a synchronous publication fails after
validation, `retry_available` is true while its current snapshot can be retried.
Resolve the cause and call `retry_saves()` explicitly. Idle polling does not
retry it. A newer request supersedes the snapshot. A reset or stale file
cannot be retried this way. Check the slot and submit current data again
when safe. A background owner keeps its own bounded retry snapshot.

The G1 pipe diagnostic `--persistence-check --state-root <profile>` uses this
path and still requires a marked, isolated test profile. It refuses Custom
sources. To advance after a win, send `g1.next` as the only action in the request.
`--headless-check` remains a separate verification command with no
gameplay saves. Neither command establishes window behavior or display timing.

<a id="async-saves"></a>

## Optional background saves

Player accepts `--async-saves` for ordinary play, `--benchmark`,
`--benchmark-preset` and the isolated G1 `--persistence-check`. Without it,
gameplay persistence remains synchronous. The switch changes only the live
gameplay service owner; it does not edit the project, install an absent service,
change permissions or move player preferences into the background.

With background saves enabled, Play prepares an idle thread for each enabled
gameplay save service. The thread takes the writer on the first eligible
request. Preparation alone publishes no files. If the thread is unavailable,
submission tries to start it and reports any failure as unsaved progress.

The game thread still prepares history and serializes an immutable bounded
snapshot. The background owner checks the source and performs disk publication.
Accepted requests keep their order and slot lease. A full queue leaves the
latest desired revision visibly unsaved; Undo can therefore differ from an
earlier in-flight snapshot. `Saved` requires confirmation of the current revision,
not merely acceptance into the queue. Completion polling also runs while paused
and with a minimized viewport. Write errors remain visible with an explicit retry.
The failure notice has its own width, separate from the compact `Saved` badge.
The notice and the single-line status stay clear of the top and bottom edges.
When there is room, `Move right` or `Move left` switches sides for this session
without retrying or changing the profile. `Retry save` stays above the scrollable
error details. A failed file replacement
leaves the previous save intact. The game receives `write_blocked` only when
the slot owner requires recovery. A failed write can require an explicit retry
while the profile is still valid.

If the background writer unwinds, its current request fails with an unknown publication outcome and accepted dependants fail with `failed_dependency`. No successful receipt is fabricated. The terminated queue rejects new requests and retries; reopen the game to read and validate the actual save before continuing. Idle polling and close do not restart the writer. The slot is released only after the writer stops. This handles Rust unwinding in this writer, not process abort or power loss. Source reads grow their buffer for the actual bytes up to the existing 8 MiB limit, without trusting file metadata or skipping byte comparison.

With either persistence mode, the Player pauses the game before retiring
services and checks the result on the worker. A failed save requires a choice.
Use `Retry save` when available, return to the game, or explicitly exit without
confirmed progress. Player never discards it on a timer. Exit can lose
unconfirmed progress. An in-flight publication can still complete.
With no gameplay save owner the window closes directly.
The background writer retains ownership until its accepted work finishes.
While the close dialog is active, GameWorker keeps polling save completions
and stops submitting new game frames. Returning to the game restores rendering
at the current viewport size and preserves the previous play or pause state.
During this pause, GameWorker discards `SetPlaying` and `InvalidateContent`.
If the user cancels closing, the sender must resubmit any command that still
applies. A queued resume cannot restart play behind the dialog.

The close handler tries an unaccepted snapshot once only when every affected
slot explicitly signals `retry_on_close` after a capacity refusal. A failed
publication, failed dependency, owner conflict or worker startup error requires
an explicit retry. A later save request cannot turn that failure into a capacity
refusal.

The benchmark stops collecting frames before this close handshake. A successful
run records `service_diagnostics_final` after confirmation. During play or an
ongoing run, `Return to game` cancels closing. Once the run reaches its target
or ends early, the dialog offers retry and explicit exit only. A failed save
still requires a decision. The measurement watchdog does not discard progress.

If the frame target has been reached but the Player closes before confirmation,
shutdown attempts to write an interrupted report. Its `interrupted` field reads
`Native Player closed before save confirmation`. Both `complete` and
`measurement_valid` are false. The last observed diagnostics cannot confirm
the final state on disk. A report already written for an earlier interruption
keeps its original reason.

The waiting dialog, including the frame in which the player chooses to
return, contributes no game frame samples or bindings to the last game
image. Slot diagnostics distinguish
`current_revision` and `published_revision`, tickets, `pending`, `unsaved`, queue
occupancy and errors. `worker_steps` covers the full committed host step including
service consumption; renderer and presentation timings keep their own boundaries.
These fields do not establish physical display latency or power-loss durability.

Phase recording is separately enabled with `MODULE_ENGINE_BENCHMARK_SAVE_TRACE=1`
only for `--benchmark-preset` with `MODULE_ENGINE_BENCHMARK_REPLAY`. Both synchronous
and background writes expose bounded `save_trace` receipts in service diagnostics.
Without that opt-in, disk-phase clocks and receipts are disabled. Compare traced
and untraced runs separately; recording itself is part of the observed cost.

The live worker snapshot keeps current fields in `service_diagnostics`.
It shares immutable receipt history and committed poll rows across unchanged
frames. A direct service query and the final report include full receipts for
their own snapshot. Building the report does not sample a newer slot state.
The background writer lock is released before formatting diagnostics as JSON.
The first eight eligible observations can each retain up to 128 KiB of exact
snapshot bytes. The background path copies them before locking the queue for
submission. Only a full diagnostic query or report formats them as `bytes_hex`.
An omitted payload has `bytes_complete=false` and `bytes_hex=null`.

In this same opt-in mode, `worker_service_polls` reports cumulative wall time
and call count for `poll_services`, including idle checks and completion collection
between steps. It is separate from `worker_steps` and is **not full worker CPU**.
`trace.committed_ticks` records cumulative calls and milliseconds up to each
committed `(epoch, tick)`; at most 4096 entries are retained and `dropped_ticks`
reports eviction. Final totals also include polling after the last tick, including
paused close confirmation. Differences between consecutive entries delimit the
inter-step polling cost; the final remainder must not be assigned to the last
step. These wall intervals include scheduling waits and exclude other worker
work and trace publication overhead. No extra polling clocks, counters or history
are enabled on the ordinary path. The close handshake must complete before
`GameWorker::shutdown` retires services; a paused game still polls completions.

For an explicit preset replay, `MODULE_ENGINE_BENCHMARK_MIN_TICK` may add
a lower bound of 1 to 2400 on the last observed simulation tick. Both original
frame counts and the 45-second watchdog still apply. The save comparison
requests at least 2400 new frames and tick 315 so it can separately verify
coverage on both sides of ticks 61–300.

Minimum-tick replay and the separate stand coverage mode are mutually exclusive.
For minimum-tick replay, `benchmark_exit` records when the completion condition
is first met and the monotonic interval to the start of report generation. This
includes waiting for the save acknowledgement in background mode. The Player
cannot report its own process exit in that file.

### Interpreting the First Seed save comparison

The `async-save-series` route uses `first-seed-blocks-v2`. After one unscored
pilot pair, each of 50 blocks starts the same sealed Player five times on
fresh profiles. A1 and A2 are two distinct synchronous runs. B uses background
saves. AT and BT enable tracing in the respective modes. The fixed comparisons
are A1/A2 for repeatability, A1/B for regular play, A2/AT and B/BT for the
cost of tracing, and AT/BT for play with tracing. Each measured process supplies
one value to each of two comparisons. The comparisons share observations.

Each cycle of ten blocks puts every role in every position twice. Within
a cycle, every role precedes each other role in five blocks and immediately
precedes it in two. Compared launches can be up to four positions apart.
This limits order bias within blocks. It cannot eliminate machine drift.
The plan covers all 252 launches. The timeline records the parent's launch
and exit observations, intervening gaps and per-run p95 for steps outside
saves and intervals between new submissions. These observations support
diagnosis only. The comparison uses every measured process at its original
scale. Incomplete, overlapping, reordered or mislabelled runs invalidate it.

The report separates game performance, repeatability and tracing costs. For
each pair type, [Bench](bench.md) compares 50 values per side for p50, p95 and
p99 of all steps, save steps, other steps and intervals between new frame
submissions. It records the difference of medians and median paired difference
in milliseconds. With eight saves per process, both upper save percentiles
select the same maximum. Both rows count toward the 60 required decisions and
provide a single observation of the tail per process. Missing, worse,
inconclusive or borderline results block timing acceptance in any category.
A complete run never grants automatic acceptance. Earlier series retain their
own protocol and verdict.

<a id="запуск"></a>

## Launch

Game execution runs in a [persistent background GameWorker](game-worker.md). The window displays completed snapshots, processes input, and does not wait for slow Rust Custom. Under overload, tick cost and simulation lag are shown separately; the speed of the game itself depends on its code.

```powershell
.\outputs\ModuleEngine.exe game-project-v4.json
# Editor window: select Game / Scene. Engine → Gameplay Systems edits execution.
.\outputs\ModuleEngine.exe --play game-project-v4.json
# Game window without editor panels.
```

In the Two Arenas example, WASD moves the player. Left mouse button attacks toward the point under the cursor on the horizontal plane. R restarts the game; Esc closes Player. E demonstrates a Rust Custom action: changing the player color and sending an audio event. Dodging uses movement; there is no separate dash yet.

The first scene contains twenty monsters. Defeat them and enter the green passage at the far side of the arena. The second scene contains the boss; the red area shows attack preparation. Scene objects, components, and behavior parameters are edited as ordinary data.

<a id="как-читать-удар"></a>

## Reading an Attack

If the author configures attack preparation (`melee.windup`), the cyan preview is hidden during it: the attack direction is fixed when pressed. The normal example has zero player windup.

When the cursor is over the active game window and a swing is not yet active, a pale cyan sector and arrow show the next attack's area and direction. Gold rings highlight enemies currently passing the same hit test used by the combat system. Left mouse button starts an attack: the cyan preview sector hides, while the gold active area, swing trail, and target rings use the fixed area of this attack. After the swing, the cyan sector follows the cursor again. Enemy attacks and windup warnings are red.

A confirmed hit brightens the target model for 0,16 seconds and shows sparks with a floating damage number. Damage received by the player is red; damage dealt to enemies is gold. Sparks and the number remain visible after a killed enemy is removed.

A target must have valid `actor` and `health` components with `current > 0`: an object without health does not become a target merely because it has `actor`. Enemy radius extends the attack's radial reach, while the angle is checked against its center. A ring can therefore highlight a target whose center lies slightly beyond the sector arc. Highlighting refers to the current position and does not cancel cooldown. The direction of a started swing is fixed: later cursor movement does not rotate that attack. Rings during a swing show targets in its area, and an enemy already damaged does not take damage again: each enemy takes damage once per swing.

Feedback is identical in editor Play and Player. Hit data for sparks and numbers is stored for 0,35 seconds of game time; its time freezes on Pause. Stop, Restart, and scene loading clear this temporary data; combat overlays hide on victory or defeat. The flash changes only the rendering snapshot, preserving object colors and materials. Sectors and trails are drawn over the scene image rather than as weapon animation or depth-aware particles. They help show attack area, direction, and result.

<a id="экспорт"></a>

## Export

When Full builds a native Player, it asks the selected Cargo installation for
its effective target flags in an isolated, offline probe. The Release build
retains those flags and remaps compiler source paths under the local home,
Cargo, rustup, backend and target directories to logical paths. No persistent
Cargo settings change. This affects new Player binaries. A prebuilt Team
Player is copied as verified, so it needs a new build to pick up this change.
Project text, assets, arbitrary string literals, native dependencies and
debug metadata from other tools still need their own release review.

```powershell
.\outputs\ModuleEngine.exe --export-game game-project-v4.json outputs\my-game
.\outputs\my-game\Player.exe
```

Player builds as a separate package with selected native features; the editor exe is not copied into it. `player.json` v2 pins the exact feature set and SDK API. See [profiles and compatibility](engine-profiles.md). With Custom, prebuilt workers also pin their transport protocol in `script.json`. To replace an older worker protocol, re-export the entire game from a source project that opens with the current SDK. [Worker protocol and SDK](custom-rust.md#worker-protocol).

The packaged Rust provider accepts only `ScriptInput::Packaged`. It rejects
authored source and export requests before opening an SDK. Editor Play and
export use the compiler-capable registry. This separates the launch path from
code generation. It preserves the worker protocol and the contents of existing
Custom manifests, including any source text they contain.

Player and Team share working-graph preparation. Before selecting native features and dependencies, export validates the authored profile and pins, then retains nodes leading to outputs, recursively processes nested graphs, and retains used Rust/HLSL sources. Scheduled game systems are retained regardless of graphical output. A connected but disabled pass is also retained: the game may enable it through a permitted setting. Unused archived HLSL does not force the distribution to look for its include files.

The Engine profile, exact locks, and explicitly selected enabled modules are not rewritten. Explicitly enabled Vulkan may therefore remain a native capability with an active software renderer; that capability alone does not trigger Vulkan compilation of the software-renderer graph. The package is checked with the actual selected native feature set before building; runtime does not repair an incomplete distribution during loading.

The destination directory must be new or empty. Export creates Player.exe, project.json, player.json with checksums, model/material/audio dependencies, and `.spirv` for the selected graphs. The installed renderer declares the sealed shader cache and texture baking it needs. Vulkan provides SPIR-V and the material mip chains stored under `.textures`. Rust workers are in scripts/<source-id>. The copied package launches from its own files on another Windows machine. [Material export](content.md#surface-materials).

The exported README describes launch requirements and directs players to the
selected game's on-screen controls. Escape and restart actions belong to that
game. Two Arenas uses Escape to close Player. In Crate Garden, Escape pauses or
resumes play and returns from Settings to the main menu. The native window
Close button exits either game.


The build is prepared in its own temporary directory beside the destination. Copying, Rust/HLSL compilation, package verification, and a trial render must finish before publication. On error, the temporary directory is removed, and the selected empty directory remains usable for another attempt. Publication on Windows does not replace a file or nonempty directory that appeared at the destination during the build. If temporary-directory cleanup also fails, the error reports its path; export does not attempt to delete other content at the destination.

Game resources are resolved relative to the selected JSON project; GPU sources and HLSL include roots come from the selected backend package, and the Rust/Core SDK from its compile root. A project with its own models in another directory therefore does not borrow same-named resources from the engine directory. Before copying package files, normalized paths, Windows case conflicts, and matching bytes for an asset and GPU file sharing a path are checked. The exporter rejects assets declared at the reserved paths `Player.exe`, `project.json`, `player.json`, `README.txt`, `.spirv`, `.textures` or in a selected Rust worker directory.

### How Player checks a package

A validation reads the project into one buffer, verifies its hash from
`player.json` and parses those exact bytes. Each other listed file is hashed
once in that pass. The asset manifest must agree with the verified hashes for
the normalized paths, including all IDs that refer to a shared file. Missing
dependencies, uncovered paths and either hash mismatch stop launch.

The check is local to one operation. A new launch checks the files again.
Package verification uses the launch receipt and rechecks project and manifest
bytes after the run. The settings diagnostic compares the full inventory before
and after. Later use of a model, texture or sound can read the resource again.
Install updates in a separate directory and keep the running package unchanged.
The check does not lock the directory against concurrent writes or authenticate
the publisher.

<a id="reference-delivery"></a>

### Checking the contents of a reference delivery

Run the checker from the checkout on a complete game directory or ZIP. It reads the files in place without extracting or launching the game.

```text
python scripts/check_game_delivery.py first-seed Crate-Garden-First-Seed.zip
python scripts/check_game_delivery.py native-garden NativeGarden.zip
python scripts/check_game_delivery.py counter Motion-comparison-Windows.zip
```

Each profile describes a specific fixture. Each top-level game in a comparison archive must pass. The checker verifies the expected file set, hashes from `player.json`, required resources and empty Rust and shader source maps in the project and Engine blueprint. It inspects decoded JSON and glTF, rejects authoring archives, and searches for known authoring and Two Arenas markers in files including the executable. Test bounds are 512 entries, 128 MiB per file and 256 MiB total.

The report identifies the executable separately. The counter executable sits outside its content manifest. Compare its hash with the trusted build receipt. A positive stock Forward shader signature reports Engine code embedded in the Vulkan build. Author-written shaders have a different ownership boundary. A negative signature cannot rule out arbitrary source text. This check complements the package loader and execution tests.

A legacy Custom export can retain the same Rust text in `project.json` and `scripts/<id>/script.json`. Two Arenas is an example. Shipping a prebuilt worker removes the need for a compiler on the target. Check what the files contain before sharing such a package. All three reference profiles reject it.

<a id="minimal-audio-package"></a>

## A Player without an audio request (V0.5.3)

Player's audio feature follows the actual service requests of the selected game,
not an installed audio implementation, an inactive module pin or archived cue
values. After explicitly removing the audio request in a Full project, export
omits operative cue settings and the playback feature. Loading that package does
not start an audio service. The authored project, cue files, inactive values and
exact contract archive remain available in Full; export changes only its runtime
projection. ARPG has no separate stock volume controls to leave operative. Game
code owns its own UI; the exporter does not rewrite arbitrary controls.

The package keeps actual component/service asset references and their declared
transitive dependencies. By default, executable Custom Rust retains the complete
asset manifest because it can read project files or construct asset IDs at runtime.
A source-installed authoring owner may prove that a particular exact source does
not read files, including through the SDK calls it uses. For a game with scheduled Custom Rust, pruning requires a unique
owner proof for **every** retained Rust source, including root sources. The project cannot grant itself this proof. There is no Rust parser,
source-name heuristic or file-extension rule that makes a WAV dispensable.

Two Arenas registers such a proof for the unchanged controller generated for the
same actual player-role data. Its JSON state/event/input operations and SDK
SetColor/Sound commands do not read files. Sound events alone do not request a
playback service; requested services keep their declared assets. Consequently,
removing only the stock audio node can omit its four unused WAVs while preserving
the unchanged game controller. Full and Team Player exports use the same rule;
Team's editing permissions and complete authoring asset library remain unchanged.

A one-byte source change, an unknown additional executable source or ambiguous
proof ownership retains the declared library conservatively. In that case a
package can correctly have no audio feature/service and still carry WAV data.
Likewise, a WAV referenced by an active component/service or a declared dependency
remains required content. Restore the request in the source project to export a
working audio package again; no source or permission is silently changed.

With scheduled owner-proven Custom, only unused declared cue WAVs are candidates
for removal. All other manifest entries remain, including ordinary project data
and WAV files that are not declared cues. Dependencies of every retained entry
also protect cue files, through either asset IDs or relative paths.

Projects without scheduled Custom keep their established resource-closure policy;
retained scalar preview sources are not game workers. Additional pruning enabled
by owner proof first validates the original declared file plan, retaining reserved
path, case-alias and backend-byte collision checks. The established path without
scheduled Custom does not start reading unused library files.

The existing Team distribution remains a team editor. The Player game distribution is a separate launch mode and separate export. Full/Team Engine restrictions are preserved; game-system order belongs to Engine, while scenes and permitted game logic belong to Project.

<a id="воспроизводимая-проверка"></a>

## Reproducible Verification

```powershell
.\outputs\ModuleEngine.exe --game-check game-project-v4.json outputs\game-verification
.\outputs\my-game\Player.exe --verify-package outputs\my-game outputs\player-verification
```

Checks cover Object/ECS states/events/images, rollback of rejected Custom, death and Restart, transition, and victory. Automatic completion uses a separate saved verification copy with increased player health; enemy behavior, attacks, and transitions run through real systems. It checks the execution route, not the difficulty balance of the shipped game.

The explicit CPU-rendered GameHost diagnostic measurement includes simulation, Rust IPC, collisions, audio, and Vulkan/readback. The run is warmed up, then 120 frames at 1920×1080 are measured. The report contains GPU, load, mean, median, p95, and max; window presentation is measured separately. Disabling an inactive audio module excludes loading its sounds, but the authored archive remains.

<a id="изменение-rust-во-время-play"></a>

## Changing Rust During Play

In Custom / Rust, select game-controller, edit update, and click **Apply Rust**; compilation runs in the background. State is declared on the first source line. When the schema changes, the application preserves previous code and offers explicit reset/migration. Switching text/graph shows supported operations and preserves other constructs as text.

JSON-packet protection and timeouts limit process errors, but the worker has normal user permissions. Use code owned by the project. The contract and examples are described in [Custom state](custom-state.md).

<a id="измерение-настоящего-окна-player"></a>

## Measuring the Real Player Window

```powershell
.\outputs\ModuleEngine.exe --player-benchmark game-project-v4.json outputs\native-window-verification
.\outputs\my-game\Player.exe --benchmark outputs\my-game-native-window-verification
```

The measurement uses the same Player, GPU rendering at 1920×1080, direct sampling of the graph image by the native Vulkan painter, game UI, and window loop. It does not increase health or replace scenes or behavior. Input is ordinary, without synthetic completion: twenty enemies continue acting. After 30 warmup UI frames, at least 120 callbacks and 120 distinct completed game frames are collected. The window then closes; the report is saved to `native-frame-report.json`.

In report schema 4, callback start-to-start measures the window loop: GPU bridge preparation, egui tessellation, GUI drawing, swap/vsync, and OS scheduling. Simulation, Rust IPC and Vulkan production run on a separate worker. Normal GPU presentation performs no CPU pixel readback/upload; explicit CPU/diagnostic routes retain it. `mean_fps` uses distinct successful presentation identities and their real completion times; `ui_mean_fps` uses window callbacks. Repeating an old image does not increase game FPS. Completion intervals of observed worker frames, intervals of their first UI observation, and snapshot age are recorded separately; frames skipped between observations are not counted as measured. All egui passes are included in UI/HUD costs. Step/render cost fields contain the latest completed values observed on UI frames, so their distributions cannot be treated as an independent sample of worker frames.

`presentation_samples` records each completed frame's own actor/epoch/serial,
source revision, actual camera and Host provenance (tick/time pair, alpha,
visual time, generation and origin). `presentation_origin_counts` distinguishes
new simulation states, genuine extra interpolated poses and invalidations.
These are rendered state/presentation samples, not a claim of pixel-distinct
images. Baseline rendering of each new committed tick remains valid even for
static pixels; extra sub-tick frames require changed evaluated pose/camera.
The [worker contract](game-worker.md#interpolated-presentation) describes the
120 Hz target and its limits. New identities with repeated provenance, missing
metadata, nonfinite values or invalid completion times make timing data invalid;
the UI never substitutes observation time for worker completion.

`simulation_tick_samples`, `simulation_time_samples`, `simulation_progress` and
`simulation_backlog_samples_seconds` expose the authoritative fixed-step rate
and lag separately from rendering. Higher presentation FPS cannot be read as
faster simulation. Historical schema 3 reports used new `Arc<Frame>` identity;
their recorded failures remain historical evidence, not schema 4 acceptance.
The existing load, callback/game mean/p95 thresholds and watchdog are unchanged.

`deadline_wait_strategies` and `deadline_wait_errors` list the worker wait modes
and failures observed during measurement; the corresponding `_final` fields
report the last snapshot. A fallback is reported explicitly, including while
paused, rather than being labeled as a high-resolution wait.

The native framework CPU interval measures the previous frame from input processing through egui tessellation. Conversion and enqueue figures cover preparation on the selected presentation route. `window_swapchain` covers CPU time from painting through presentation and counts the window submissions. Consumer GPU completion and physical scanout require separate measurements.

The window requests a client area of 1920×1080 physical pixels accounting for DPI. The report contains actual framebuffer and canvas area, game Vulkan renderer GPU and GUI backend, monitor/refresh rate, CPU identifier, models, living-enemy count, and player status/health. If the window manager reduced the window, `physical_resolution_met` shows this; offscreen render size stays 1920×1080.

`target_met=true` requires a complete measurement, physical 1920×1080, twenty living enemies and Playing in every measured frame, no errors, and mean and p95 for both window and game periods no greater than 16.667 ms. Monitor refresh rate, vsync, and OS scheduling may limit the result even with a fast GameHost. If the stationary player dies, the measurement does not claim to meet the game-load criterion. Closing or hanging the window does not turn into success; a 45-second watchdog saves an incomplete report. Unknown window visibility is marked separately and does not prove actual display on screen.

In Player, focus on Restart or the game viewport does not disable WASD. In the editor, input remains available after clicking the game viewport, and text-editor focus does not move the character. Left mouse button counts as an attack on press, not release.

Native Player report schema 5 records the accepted document name and SHA-256 of
its serialized `GraphDocument` before simulation in `project_evidence`.
Player carries the labels and SHA-256 fingerprints for the planar and Rapier
Two Arenas workloads. Only the tests compile the two complete documents from
`benchmark_reference.rs`. They check the original source hashes against the
report and verify both fingerprints using the stock builders. The game hash
covers the full typed `GameProject` serialized as a JSON value with sorted
object keys. Array order, explicit nulls and signed floating zero matter.
The ordered map of Custom source texts is checked separately. A missing or
unrecognized game retains the planar label and fails the game comparison.
The reference hash and comparison scope are explicit. External assets, compiled
workers, engine graph settings and runtime mutations are outside that comparison,
so `shipping_game_unmodified` remains null. `measurement_valid` describes usable
samples independently of timing budgets and reference eligibility.
`criterion_applicable` requires the compared authored payload to match;
`criterion_status` reports passed, failed, invalid_measurement or not_applicable. `target_met` also
requires that eligibility. `shipping_twenty_enemy_load_met` retains its existing
meaning of a successful rendered twenty-enemy sample, for historical consumers.
A different workload can still provide valid measurements.

<a id="recorded-input"></a>

### Recorded input in the preset benchmark

Set `MODULE_ENGINE_BENCHMARK_REPLAY` in the test process to the absolute path of
[playing-replay.json](../examples/bench/playing-replay.json). Launch the exported
Two Arenas Player with `--benchmark-preset <output-folder> --state-root <new-profile>`.
Use a fresh output and profile per process. Set `MODULE_ENGINE_GUI_VSYNC=off`,
`MODULE_ENGINE_BENCHMARK_FRAMES=2400` and `MODULE_ENGINE_BENCHMARK_PROFILING=off`.
For a separate profile run set the last option to `on`. With
`MODULE_ENGINE_BENCHMARK_ARM=manual`, F9 starts sampling while the recording
continues from simulation tick 1. Check the sampled ticks before comparing times.
Ordinary play and `--benchmark` ignore the recording.

The v1 file contains the nonzero ID of an observed entity and consecutive segments.
Each supplies a positive number of `ticks` and a complete input packet. Omitted
`values`, `actions` and `action_values` are empty. A pressed action occupies one
tick. Action values require a pressed action. Restarts are unsupported. The
recording is capped at 1 MiB and 36,000 ticks. It replaces gameplay input while
window controls remain available. A missing tick stops the worker with an error.
Loss of the observed entity makes the replay evidence incomplete.

In schema 5, `input_mode` identifies `recorded fixed-tick gameplay input` even if
the run stops early. `input_replay` records the SHA-256 of the file and the committed
prefix through the last observed game snapshot. Each row contains a tick,
zero-based segment, local position, halted flag and ordered event names.
`user_input_frames` continues to describe live controls. The stock criterion
does not apply to a recording, and idle Bench rejects these reports.

From the checkout compare two runs in the same graphics and profiling mode
with a common observed prefix. For instance, to include tick 420, run

```sh
python scripts/check_player_replay.py examples/bench/playing-replay.json A/native-frame-report.json B/native-frame-report.json --through 420
```

The comparison covers those observations, the input bytes and accepted document
hash. Verify package hashes, physical resolution, focus, Immediate mode, simulation
pace, actual rendering passes and new presents over the same ticks separately.
Full world equality, pixel agreement and performance require their own checks.

<a id="native-garden"></a>

## A separate native Rust game

The queue-only `scripts/queue/garden_calibration.py` controls the separate
original R versus instrumented R* calibration. It uses one passive waiting
window, R/R* warmups and five alternating RI/IR pairs, at most twelve Player
windows. The original executable is unchanged. Every run must independently
pass the existing focus, visibility, tick coverage, replay outcome and tempo
checks. A failed original run stops the calibration and preserves its reports;
R* cannot replace it. `summary.json` records completed trials, failure, input
integrity and the existing Bench verdicts for run p50/p95/p99 producer,
consumption and UI callback intervals on ticks 61–300. These timestamps do not
measure OS scanout, complete worker CPU cost, GPU elapsed time or pixel parity.
Missing or inconclusive timing blocks calibration. Even a successful calibration
does not automatically accept an R*/candidate comparison or the full game stage.

### Explicit stand start and tick coverage

The ordinary launch and frame-count benchmark remain unchanged. For a preset
recording only, `MODULE_ENGINE_BENCH_STAND_CONFIG` can name a JSON object with
`version: 1`, a fresh `token` (16–128 ASCII letters, digits, `-` or `_`),
`through_tick: 300`, `ready_timeout_seconds: 120`, `run_timeout_seconds: 45`,
and `diagnostic_lockstep: false`. Use a new report directory and automatic arming.
The recording must include the 15-tick completion tail. This is explicit stand
instrumentation; compare its effect against an unchanged executable separately.

Before sending Play, the process atomically publishes `stand-ready.json` with
its PID, executable path, window ID, exact title and token. The external driver
must verify the actual HWND, owner PID, executable, title, visibility and stable
focus, then atomically publish `stand-start.json` in the same report directory:
`{"version":1,"pid":123,"token":"the-same-unique-token"}`. The Player also
requires its own focused, visible, non-minimized window to remain ready for
500 ms. A missing or invalid permission, lost readiness or expired deadline
cannot start the simulation. The protocol neither activates a window nor sends
input. Live gameplay without a recording does not use this protocol.

The benchmark clock starts when permission and local readiness both hold,
before dispatching Play. `stand_control` in `native-frame-report.json` records
permission and simulation-start offsets from creation of the stand control,
before the window is announced. External timestamps must be retained separately.
Completion requires a committed recording prefix and completed window submissions
at or before tick 60 and at or after tick 315. Analyse exactly ticks 61–300;
the tail is not an extra performance sample. Frame count does not terminate this
mode. The bounded watchdog and observation capacity reject incomplete coverage.
`completed_window_tick_bounds` describes successful CPU-side window submission,
not OS scanout. OS display and input-to-display latency still need independent
evidence; missing values remain unknown.

For image diagnostics only, `diagnostic_lockstep: true` additionally requires
explicit capture ticks and GPU evidence. It fixes interpolation alpha to 1 and
admits the next simulation tick only after the current frame has reached the UI;
requested captures must first be saved. This bounds the render history to one
accepted phase per tick. Verify camera, input, frame provenance and capture
receipts for each repeat. This mode changes timing and is never a performance
measurement. A separately instrumented reference, R*, receives only the shared
start/coverage control and rejects diagnostic lockstep; preserve the original R
and calibrate R versus R* rather than silently replacing the baseline.

For separate diagnostics, set `MODULE_ENGINE_BENCH_CAPTURE_TICKS=90,120,150,300` with a preset recording and `MODULE_ENGINE_BENCH_GPU_EVIDENCE=1`. Select up to eight distinct ticks from 1 to 36000. The root window capture includes the HUD. `tick-<tick>-<serial>-<binding>-<width>x<height>.rgba` contains premultiplied RGBA. Check the link to the submitted image and `diagnostic_captures` in the report. A neighbouring tick cannot replace a missing target. Capture runs always set `measurement_valid` to false. Measure performance separately without captures.

[Native Garden](../examples/native-game/README.md) is a standalone Cargo workspace.
Its entry point calls `build_checked_package_host`. The standard Player validates
the sealed files, platform, SDK, project and exact feature set first. The game
can then reject that same document before the Host and services start. The
ordinary Player adds no game-specific restriction. Neither path changes
authoring permissions or loads Rust code from the project into the process.

The [Player installer](../crates/player/src/install.rs) registers the linked
[G1 systems](../crates/project-g1/src/rules.rs) and their presentation.
GameHost runs `g1.rules` in the game process. The game uses the same window,
input, worker, Vulkan presentation and shutdown paths as Player. The example
rejects Custom scripts. Existing Player games retain their separate workers and
limits. The development layout retains the intact export with its pinned Player.
The [single-executable archive](../examples/native-game/README.md#ship-one-executable)
pins Native Garden in its place in a new package. Neither layout starts Player or Editor.

### Checking GPU submissions on recorded input

For **both** applications run `--benchmark-preset` with fresh profiles, the
same sealed G1 package and `MODULE_ENGINE_BENCHMARK_REPLAY` set to the absolute
path of [first-seed.json](../examples/native-game/first-seed.json). Set
`MODULE_ENGINE_BENCH_GPU_EVIDENCE=1` to opt into additional receipts. Use
`MODULE_ENGINE_BENCHMARK_FRAMES=1800` and
`MODULE_ENGINE_BENCHMARK_PROFILING=off`. Check the common prefix before
interpreting the runs.

```sh
python scripts/check_player_replay.py examples/native-game/first-seed.json A/native-frame-report.json B/native-frame-report.json --through 300 --direct-gpu
```

- `input_replay.worker` records committed step intervals in milliseconds from
  input sampling through the Host return, including services. It checks every
  accepted render through the reported serial, including frames replaced before
  UI polling. A gap, a missing GPU image, CPU RGBA or cumulative pixel readback
  invalidates the producer proof.
- `window_swapchain.gpu_path_evidence` records texture bindings, CPU image
  uploads and links to the replay. Each successful window submission links to
  the bound texture through `payload_binding_id`. Repeated paints of the same
  frame contribute one new frame. An unsuccessful binding can reflect backpressure.
  A default zero in a legacy bridge counter supplies no transfer evidence.
- These observations end at successful CPU-side `queue_present`. OS presentation,
  input-to-display delay and process VRAM need external evidence. Match the
  process, swapchain, frame identity and clocks. Leave missing values unknown.
  Recorded input enters simulation directly. Check live controls and visible
  output separately. Compare clean runs with and without evidence collection,
  calibrate with A/A and follow the [paired Bench rules](bench.md#not-worse).
  Compare the same tick interval and effective Immediate mode. Report p99 and
  the detection limit. Inconclusive or missing data cannot establish parity.

<a id="native-attachment"></a>

### Attach Editor to a running game

The Editor and Native Garden opt into the `native-inspector` feature of
`module-engine-host`. A consumer that builds the host on its own without
this feature omits the link, its runtime state and the host's direct
dependency on `getrandom`. Enabling the feature still requires explicit
permission for each game process.

1. Start [Native Garden](../examples/native-game/README.md) with an isolated
   profile and `--allow-editor`. Keep the game running in its own window.
   Copy the private ticket printed on standard error into **Tools → Native Game…**
   in Editor, check **Allow this local runtime connection** and click **Connect**.
   The ticket grants runtime control for this process. Keep it out of logs and
   shared reports. The game listens only on IPv4 loopback and accepts one Editor
   at a time. Without the flag it creates no listener.
2. Choose an object from the directory or use **Inspect ID**. The directory is
   limited to the first and last 16 live IDs. For Crate Garden use pawn `900001`.
   Observe its position in **Live Inspector**. Select **Pause**, wait for the
   applied receipt, pick a color and click **Apply live color**. Verify the pawn
   in the game window and select **Resume**. The game owns input, simulation and
   direct Vulkan presentation. The connection carries no pixels or world dump.
   Editor Play, the authored project, permissions and saved progress are separate.
3. **Request debug information** subscribes to tick and fault diagnostics.
   **Request profile** adds the latest step and render durations. The profile
   subscription ends on disconnect. A native debugger can attach directly to
   the game process with matching symbols. Closing or losing Editor leaves the
   game paused or running as it was. Reattach to the same instance with the ticket.

The protocol checks its version and the game ID before attachment. Each sample
names a world generation, tick and edit revision. A selection starts with a
snapshot, followed by changes at most 20 times per second. A missed update,
generation change, reconnect or **Refresh objects** requests a fresh selection.
Frames are limited to 16 KiB. The game can have one sample and one command in
flight. Socket I/O runs on separate threads. A stalled peer times out without
holding a tick.

**Queued** is local. **Accepted** reserves execution. **Applied** carries the
resulting revision. **Refused** and **Failed** give the admission or application
error. Changing color requires the selected object and the exact paused revision.
Use **Reload live value** after a stale edit. An interrupted connection retries
an outstanding command with the same client and sequence. The last 32 admitted
commands retain their results. An expired or conflicting ID cannot execute again.
This history is local to the game process.

Native Garden accepts `--async-saves` independently of `--allow-editor`.
Protocol version 2 marks a save-close pause with `closing_for_save`. While the
game waits for confirmation, Inspector keeps receiving observations. The game
rejects pause, resume, profile changes and live edits that arrive during that
wait, including requests already in transit. They receive no applied revision.
Cancel closing in the game to restore the previous play state and submit a new
command. A rejected edit does not run automatically after cancellation.

Check live input, actual visibility, on-screen latency and the cost of attaching
Editor separately on the target machine. Submission time alone cannot establish
when a frame appeared on screen.
