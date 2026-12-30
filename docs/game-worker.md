<a id="исполнение-game-вне-ui"></a>

# Running Game outside the UI

[English](game-worker.md) | [Русский](ru/game-worker.md) | [Documentation](README.md)

Native Editor and Player pass `GameHost` to a persistent background thread,
`GameWorker`. It owns native simulation, game services, rendering and change
preparation. UI receives the latest completed `Arc<GameSnapshot>` and sends
bounded commands. Deterministic CLI checks retain synchronous `GameHost`;
`--game-worker-check` tests the asynchronous owner using a registered native
fixture. This thread is unrelated to the retired Custom child-process runtime.

<a id="зачем-это-нужно"></a>

## Why this is needed

A long native tick must not run on the window thread. Limiting catch-up alone
would still leave every slow system call in that thread. The persistent owner
keeps simulation work and its teardown separate from UI mailbox operations.

The UI performs no `step`, Vulkan readback or live system-state query.
`latest`, `submit_input` and `try_command` use brief `try_lock` operations on
owned mailboxes. Busy reads retain the previous snapshot; a busy send returns
its original command for retry. These methods never wait for a tick or join
the native game thread.

A slow algorithm still slows down the game. Simulation and game rendering belong to one executor: during a long tick, the window displays the latest completed frame. This keeps the editor responsive but does not turn an 80 ms algorithm into a 60 Hz simulation. Tick cost and accumulated lag are displayed separately.

<a id="обновления-и-ввод"></a>

## Updates and input

The fixed step remains 1/60 second. The executor performs at most one tick per iteration, then checks commands again. Unprocessed time is retained in an accumulator capped at 0.25 seconds; there is no infinite queue of catch-up ticks. Pause does not accumulate time for a later jump.

Held movement and aim direction are replaced by the latest input. Attack/Interact/Restart presses have sequence numbers and a separate bounded queue. An accepted press is acknowledged only after the operation finishes; redisplaying a snapshot does not repeat an attack. Restart explicitly cancels the old action queue. The UI retains unsent actions and retries without waiting for queue space.

Control commands have request IDs, responses and a bounded history. Matching repeated requests are not applied twice. Viewport size is a latest-value setting. Graphics changes are prepared separately; the previous renderer runs until the candidate is accepted. A snapshot contains the camera, accepted document, diagnostics and preparation state.

<a id="интерполированный-показ"></a>

## Interpolated presentation

The interactive owner schedules presentation on a separate 120 Hz deadline grid;
simulation stays fixed at 60 Hz. This is a scheduling target, not a guarantee of
output/display frequency. Missed render slots are skipped without a catch-up
queue. Bounded owner turns still check commands/shutdown. Waiting uses the nearest
simulation, presentation or preparation deadline and the existing interruptible
wake semantics. No global Windows timer setting or busy-wait loop is introduced.

The explicit Player preset benchmark bypasses the playing presentation grid. A pending Vulkan ticket can wake its owner as soon as the fence or timeline signals. Each wait is bounded by the next simulation tick and one millisecond. Input, pause, restart and shutdown are checked between owner turns. A busy consumer retains its frame and the owner retries. See [Player measurement](../crates/player/README.md).

Windows uses an owner-held high-resolution waitable timer and an auto-reset wake
event for precise, interruptible deadlines. Input, commands, retirement and final
drain signal the same wake path; a signal before waiting remains pending. Native
handle/timer/wait failure falls back to bounded standard thread parking without
claiming high-resolution support. Linux uses standard parking/unparking. An owned
coalescing notification flag is stored before either native or standard wake;
blocking libraries cannot consume that flag
with the thread's shared park token. Standard waiting rechecks it after every
spurious or stale-token wake against one monotonic elapsed-time budget.
Snapshots expose `deadline_wait_strategy` and `deadline_wait_error`; Player reports
the strategies/errors actually observed. Platform-specific verification and
native performance evidence, with their limits, are recorded in the
[P0 report](archive/p0-stabilization-20261017.md).

The coarse Windows wait timeout is a failure watchdog, not the presentation
deadline. Each wait arms the native timer once and keeps one monotonic watchdog
of the requested duration plus 100 ms. An early coarse timeout retries that same
armed timer. Retries use a positive blocking timeout with a 100 ms floor; the
last retry can overshoot the logical watchdog by that floor plus OS clock and
scheduling delay. Healthy timer/event signals return immediately without this
grace. If the wake primitive itself fails, immediate interruption cannot be
guaranteed; the timer/watchdog bounds recovery while the UI remains independent.

Alpha uses measured pending/elapsed time and never exceeds 1. Overdue simulation
shows committed state instead of extrapolating through backlog. Pause/fault uses
current state without a 120 Hz loop. Host returns `None` for unchanged evaluated
presentation, preserving the old frame/timestamp. The [Host contract](shared-game-host.md#fixed-simulation-and-interpolated-presentation)
defines safe interpolation, discontinuities and the roughly one-tick visual delay.
A slow native system call still delays this owner; extra presentation never runs game
ticks or hides simulation lag.

Optional active Core pose projections run on the raw owner snapshots before
these endpoints are interpolated and before imported primitives are attached.
Late material/color decoration remains separate. Failed projection preserves
the completed frame and reports a render error; it does not reject a committed
simulation tick or its service events. Pose/time changes qualify for extra
renders only through the unchanged Host identity and real-model checks.

`GameSnapshot.frame_presentation` belongs to completed pixels: actor ID, epoch,
successful serial, source revision, actual camera and Host provenance.
`frame_tick`/`frame_revision` retain their source meaning. `sequence` counts status
publications, not frames. Success alone advances identity and samples
`frame_completed_at`; `None`/failure preserves the whole old tuple even when
snapshot state/epoch advances. `camera` uses the completed frame's camera for input
projection. Player reports provenance and simulation progression separately;
counter changes cannot establish cadence. For the 17 October 2026 P0 snapshot, the source-bound Windows measurements passed the unchanged native ARPG and target-cold gates; Linux extras in that same historical scope passed their applicable native/package and functional Puzzle/Team/relocated-Player checks on WSLg/X11 software Vulkan. The Linux result is not ARPG FPS, cold, hardware or Wayland acceptance. The corrected Scene-input contract has targeted Windows/Linux green evidence; the three Scene manipulators are independently observed in a foreground session. See the [P0 report](archive/p0-stabilization-20261017.md) for exact snapshots, artifacts, failed runs, evidence limits and the final independent decision status.

## GPU leases and backpressure

Normal native snapshots may carry `Frame.gpu` with empty `rgba`. The renderer admits one pending producer submission and four leased output slots, without waiting for normal GPU completion or reading pixels to CPU. Ready/Pending acceptance consumes only the frozen one-shot command prefix; Busy and pre-submit failure preserve it. A later GPU error does not replay accepted commands. Only exact-ticket completion advances the completed frame tuple; pending work, Busy, repeated images and failures preserve the previous frame/provenance/completion time/camera.

The owner polls pending completion before simulation and independently of presentation deadlines, including paused/static/hidden views. A ready result is published to the latest snapshot immediately before a potentially slow next step. After every actual step attempt, including success or rollback, completion is polled again and published before admitting a successor render; a completed image is not held behind another tick or poll wait. An actual pending ticket adds a bounded 1 ms wake deadline; a buffered ready frame alone does not run that poll loop. Completion polling itself neither submits a successor nor advances the submission grid; admission retains the existing absolute-deadline/skip-missed-slots schedule. Completion uses the submitted camera, source revision, tick and provenance, rather than newer mutable state. Restart, Play/pause history reset and invalidating scene/document/content/target changes discard obsolete pending publication; UI detachment/Stop never waits for a producer fence. Shared Scene panes route ready frames by owner and prune hidden/closed owners as described in the [Host contract](shared-game-host.md#native-frame-ownership). The GUI bridge separately owns actual consumer completion; explicit diagnostics retain synchronous readback.

New async sources require separately bound checks and an independent conclusion in the [async report](archive/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](archive/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](archive/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.

`PresentationPhase` retains the existing one-shot correction for an observed successful advancing simulation step that reaches/crosses its render deadline; ordinary noncolliding steps retain the absolute presentation grid. A synchronous successful publication still requires matching epoch/current tick and finite nonnegative phase below the existing 8.333333 ms interval.

For an asynchronous flight that crosses a step, the owner keeps a crate-private identity `(ticket, generation, source_revision, current_tick)` from the submitted envelope, plus the actor epoch and frozen render deadline. It records a collision only when the same exact flight exists before and after one successful step, that step advances exactly one tick from the submitted current tick, and the frozen deadline has been reached by step end. A second step attempt invalidates the observation; resets, errors, cancellation, or a missing/foreign/replaced flight cannot inherit it. A later valid completion must match that identity, submitted provenance, epoch, the recorded single advanced live tick and the same frozen deadline, while Playing without a fault. Finite phase in `[0, 8.333333 ms)` supplies the required headroom. Only then may this armed correction move the next deadline once to `max(existing next deadline, completion + interval)`, preserving an already later deadline. Mere Pending/Busy/empty polls or a failed step never trigger it.

Only the existing grid resets rearm correction: Play/resume, actual valid viewport change, accepted apply/invalidate and successful playing Restart; Pause disables it. The policy changes neither submitted/completed frame metadata nor simulation clocks/state/camera/provenance, and keeps fixed60Hz simulation and the120Hz presentation scheduling target. There is no new cap, forced phase or continuous completion-based reanchoring; final source-bound tests and performance belong to the async report.

<a id="play-stop-и-custom"></a>

## Play, Stop and native failures

Pause changes the executor's state after the current operation. The UI keeps running while that operation finishes. Stop detaches the current executor and returns the authored scene; future snapshots from the old executor are no longer accepted. Closing and replacing GameWorker only signal a stop and do not call `join` on the UI. Its owning thread releases its Host, GPU and native resources.

After the window loop, `finish_after_ui` signals every surviving owner before
joining outside UI. The application waits for native Host/GPU teardown and
then drains registered background jobs and artifact cleanup. Removing a game
owner while the editor runs remains nonblocking.

Host preparation and authored preview use cancellable jobs from
`module-engine-jobs`. Native Cargo builds are explicit development/export
operations; ordinary Play neither compiles source nor launches a Custom worker.
The registered game thread is not a sandbox, per-call deadline or protection
against a hung or aborting native system. See [native games](native-game.md).

Restart uses `GameHost::restart`: it recreates native world/system state,
resets render commands, services and camera follow, and advances the actor epoch.
Pending/failed saves can refuse restart while preserving the current game.
Old pending frames and input acknowledgments retain their existing epoch rules.

Renderer/document candidates still validate before publication and retain
last-good state on refusal. Runtime hot compilation, rejected Rust candidates
and Reset/Migration commands are removed. A native tick error latches the fault
until explicit Restart; repaint or SetPlaying does not rerun a failing tick.

<a id="как-проверять"></a>

## How to verify

```powershell
.\outputs\ModuleEngine.exe --game-worker-check game-project-v4.json outputs\verification-v04\game-worker
.\verify.ps1 -NativeBenchmarks
```

Worker acceptance uses a registered native `verification.native-worker`
system. It verifies responsive mailboxes during an in-flight slow tick, ordered
pressed actions, pause/resume, request replacement, restart, retirement and
last-good frames. Native benchmarks measure UI and completed new game frames
separately; redisplaying a previous `Frame` is not a new game frame.
Historical Custom results in [the audit](archive/stability-audit.md) remain
bound to their original snapshot and do not accept the native replacement.

The lifecycle fixture arms an initial 80 ms native tick. While it is in
flight, the client queues three presses, polls 256 times, submits document
updates and pauses. A marker proves those operations finish before the tick
returns. The paused snapshot contains one slow step and no consumed/cancelled
presses; `actual_worker_step_ms` records its measured duration. Resume delivers
the three presses once in order. A fault in the target epoch fails input waiting.

Restart and Drop are also exercised during an armed 80 ms native tick;
replayed/accepted input after restart has no extra injected delay. The separate
fault fixture waits 240 ms and returns its exact native fixture error. The
check requires that error, not any failure or a former 150 ms script timeout.
This proves fault latching/recovery for a returning native call, not cancellation
or deadline enforcement for arbitrary native code.