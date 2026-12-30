# Connect the Editor to an independent native game

[English](async-game-editor.md) | [Русский](ru/async-game-editor.md) | [Documentation](README.md)

This page preserves the historical 160×90 CPU-image experiment using the [P2 scenario](rust-prototypes.md) and native Editor shell. It investigated an independent game observed by a tools client. It is not the normal native rendering path, a current Custom runtime contract or full-scene acceptance. Current native ownership and source-build rules are in [native game code](native-game.md). The original commands, workload and limits below apply only to their recorded source snapshot.

## Running the experiment

Use the Windows verification routes in [the registry](../scripts/queue/checks.json) on an isolated machine with the workspace dependencies available offline. The [runner](../scripts/rust_prototypes/async_game/verify.py) builds a separate locked Release workspace for Game on the queue volume. The Editor client requires the `verification` feature. Use one job at a time.

| Route | Evidence under `artifacts/async-game/` |
| --- | --- |
| `async-game-gate` | Semantic, rejection, reconnect and paced liveness controls in `trials/gate.json` |
| `async-game-series` | Same controls before measurement on the same EXE, individual runs and `trials/summary.json` |
| `async-game-editor` | Real Editor process in headless mode and the running game, without display evidence |
| `async-game-window` | Headless control followed by a fresh pair with the native window, journals and screenshots under `editor/` |

For interactive inspection, use separate empty working directories and isolated profile variables for the two retained executables. [The example launcher](../scripts/rust_prototypes/async_game/editor_check.py) shows both configurations. Start `Game.exe --game <absolute-game-config>` with `mode=async`, `gate=false`, `hz=60`, a fresh random 32-hex-digit game ID and a private random 64-hex-digit token. Set enough ticks and wall time for the session. Copy the port from the ready line into a private Editor JSON in its own working directory with `mode=manual`, `game_id`, `token`, `port` and `timeout_ms` (at most 120000). Run `module-engine-editor.exe --async-game-editor <absolute-editor-config>`. Use **Pause**, **Apply speed** (1–4), **Resume**, **Disconnect** and **Reconnect**. Discard the temporary credentials after exit. Use only trusted local clients. This single-client loopback experiment provides no remote access protocol or persisted session.

## Ownership and bounds

Game owns the ordered schedule, changing input, per-instance states, world, Parry queries and commit or rollback. Synchronous control uses the P2 child and its existing 150 ms call limit. An asynchronous tick needs no client reply. The optional test start barrier synchronizes the workload once. Disconnect leaves pause and speed unchanged.

The socket thread authenticates a new session for the running game. It may skip intermediate images. Only the newest pending snapshot and a transmission in progress are needed on the sending side. The Editor discards the previous session's display on disconnect. It shows the simulated state and the game's 160×90 RGBA8 view. Game draws this small image on the CPU. The Editor batches opaque runs from the received scanlines into one mesh at integer pixel boundaries to avoid filtering and a second colour conversion. The cost of drawing this mesh belongs to the Editor and is outside the synthetic tick series.

Commands take a separate path. The game admits ordered sequence numbers to a bounded queue (8), keeps up to 256 command records for its lifetime and rejects excess work. An admission receipt precedes the committed result. After a lost reply, retry the identical intent and sequence on the new session of the same game. Reusing a sequence for a different command fails. At normal shutdown admission closes before the remaining accepted commands are applied. A peer that stopped reading may miss the final reply. The game records results in `result.json`. Crash recovery and replay across game restarts are outside this contract.

## Reading the evidence

Compare input and outcome at matching attempts, including a rejected step. The paced check requires real socket backpressure and continued progress when the reader stops. The free-running series isolates state and image production, normal, slow, stopped and disconnected synthetic readers. Five alternating blocks use 30 warmup and 600 measured steps per case. Separate synchronous IPC bytes from asynchronous socket traffic. Report tick p95/p99 and completion intervals separately. Those times exclude monitor scan-out. The trace comparison keeps the memory sampler active. Samples can miss short peaks or count shared pages twice. Preserve inconclusive comparisons.

For the window check, distinguish command admission, application, observation, presentation and window pixels. Sample the centre of every source texel in the visible test window on two paused states and compare RGB exactly. This checks the displayed content at those points. It cannot determine the time photons reached the user. The synthetic workload gives no guarantee for full scenes, production memory, GPU frame times or arbitrary disconnect duration.
