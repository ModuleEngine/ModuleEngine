# Observe a running Crate Garden game at native resolution

[English](native-scene.md) | [Русский](ru/native-scene.md) | [Documentation](README.md)

The [asynchronous Game experiment](async-game-editor.md) tests a small 160×90 image. This separate experiment runs Crate Garden on GameHost and Vulkan. It asks how much work it takes to send and show a 1920×1080 frame while the game keeps control of its simulation. The regular Editor, Play, Player and export paths continue to use their existing contracts.

## One project and one input sequence

Use the serial [verification routes](../scripts/queue/checks.json) on Windows x64 with offline workspace dependencies. The [driver](../scripts/rust_prototypes/native_scene/verify.py) builds a locked Release Game and the Editor with the `verification` feature. Full creates a new G1 project through `--new-g1`. Every trial gets a private profile. Only the test game's effective audio output is muted. The project, system volume and personal settings must remain unchanged.

Game owns the input tape `g1-loop-v1`, step, world and rendering. One frame is 8,294,400 bytes of opaque RGBA8. Even the standalone control reads the rendered image back to CPU memory. That keeps this part of the path identical and limits comparisons with an ordinary Player. A local client can request just the state or also the image. The game never waits for Editor permission to advance. The single pending image can be replaced, so a reader can skip frames. A new image must carry the current game, session, tick and increasing frame number. Control messages and accepted commands have separate ordering requirements.

## Check before comparing

1. Run `native-scene-contracts` in the queue. Inspect `artifacts/native-scene/` for the build receipt, locked dependency versions, project, runs, raw samples and summary. The controls compare the input and outcome digests and full source frames at two distinct ticks. The synthetic readers consume state only, drain the image stream, delay reads, stop reading or disconnect. Report skipped frames and queue pressure separately from simulation progress. A verification Editor that consumes frames without a window cannot establish that a user saw an image.
2. After a successful preflight, use `native-scene-window` in a free interactive session at the same commit and source digest. It reuses the verified executables. Allow space for the full image at one physical pixel per texel plus window chrome. The driver uses no synthetic keyboard or mouse input. It checks only the test window. A focus conflict, a scaled or clipped image, a missing presentation or a changed pixel invalidates that control.
3. Compare the standalone view and attached Editor against the game at the same held tick. Save the actual crop and original pixels. The viewport uses an opaque UNORM texture with white tint, integer bounds and one pending update. Report CPU upload preparation separately from render-to-present latency. A successful presentation records the window path. Only the captured samples establish what was visibly drawn. Measure an automated command from the Editor request to application by Game and independently to the first presentation that reflects it.

## Read the measurements

The tape runs at 60 simulation steps per second. Control images, pauses, explicit commands and profiling stay out of clean timing blocks. Keep the same measured tick range after warmup, reverse the order between blocks and apply the [Bench](bench.md) rule to five pairs. A borderline blocking measurement triggers the specified extra five pairs once. Keep inconclusive and adverse results. A successful verification run means the observations were collected and checked. It does not imply a performance improvement.

Use the recorded QPC frequency for cross-process intervals. Read p50, p95, p99, the maximum and the fractions over 1000/144 and 1000/60 ms from distinct frame IDs. Report step time, render and readback, handoff, bytes exchanged, process working sets and displayed intervals separately. Record actual presentation mode and simulation pace. Wall time around GPU readback includes CPU work and waiting. Only confirmed GPU timestamps can measure a device interval. A paused capture, a synthetic receiver and a frame presented in a real window answer different questions. Results apply to this fixture and machine only.
