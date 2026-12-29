# Shared authored-game host

[English](shared-game-host.md) | [Русский](ru/shared-game-host.md) | [Documentation](README.md)

`module-engine-host` owns authored sessions, transactional Rust Custom adapters,
renderer candidates, content caches and the interactive actor. Applications pass
one cloned `CompositionContext`, resolved asset/compilation/backend locations and
`HostOptions`. It has no production dependency on editor UI, Vulkan, ARPG, Puzzle
or Two Arenas. Gameplay packages supply their pure contributions through the
selected schedule. The editor's `game_host` module only resolves application
policy and forwards construction.

<a id="worker-publications"></a>

## Worker publications

A frame, camera change or service receipt can publish a new sequence at the same
simulation tick. The session keeps the live ECS private. The first reader of
`GameSession::shared_state()` takes a copy after a commit. Subsequent readers
share that immutable value until a successful tick, bootstrap, world command,
scene replacement or restart. A scene or world command can change the state
without changing the tick number. A rejected operation with no commit preserves
the snapshot. A committed tick stays visible even if scene teardown then fails.
The accepted document has its own lifetime. A layout edit can replace it while
the game state remains shared. Holding an old snapshot keeps its bytes alive.

When a committed tick kept the same ECS storage and the entire staged row
journal was empty, a new state can reuse the detached rows of a snapshot
still held by a reader. The reference is weak. Releasing the last reader
allows the old rows to be freed. The clock, control state, module data and
diagnostic counter come from the new commit. A row edit, replacement of the
world or an explicit state change outside the tick discards this opportunity.
A retained snapshot cannot change the live renderer's change cursor. The
first read after an entity edit can still copy the entire entity store.

During a publication the settings and script menus use the same settings
snapshot. Before each scheduled node the executor updates every `GameInput`
and `GameEvents` binding in place and leaves ordinary resource payloads alone.
Rollback checkpoints still cover the mutable tick. This does not eliminate
the first world copy after a tick or the cost of collecting Custom status.

When a system sets `control.halted`, the worker stops scheduling simulation
steps and presents the last committed pose. Notifications, service polling,
viewport changes and restart remain available. The Play selection survives
a halt, so restarting a playing session resumes normal scheduling.

<a id="player-settings"></a>

## Script settings, menus and preference ownership

GameHost resolves one `ScriptSettingsSnapshot` from the current Project variants/conditions, raw render controls and accepted local choices. The same resolver supplies Custom input, menu snapshots and actual rendering: local choices override their group's rules and raw commands, while untouched groups keep the previous precedence. Unsupported/shared-target recipes are not bindable; an ambiguous effective value is `selected: None`, not a fabricated preset. `ScriptContext::request_setting` is a convenience check, not the publication boundary. A candidate with setting requests is renderer-validated even if it contains no raw RenderCommands. A refused request preserves this system's accepted state, controls, choices and menu and publishes its refusal separately; it does not write a preference. Other accepted systems in the tick remain governed by the existing transaction contract.

Accepted `ScriptUiPanel` descriptions are owned by their Custom execution-node instance. Only that instance receives its `ui_actions`; IDs containing punctuation do not alias. The host validates descriptions and keeps the previous menu on a malformed candidate. Removed/unbindable settings are filtered from Choice items. Applications render the description with current accepted settings, and retain a separate setting snapshot with the frame actually published. Pending/failed preparation cannot make a latest menu selection certify retained old pixels; a mismatch is **Applying**. Presentation and storage status are separate.

`GameProject.player_preferences: Option<PlayerPreferencesConfig>` explicitly opts in with a stable namespace. Host creates a separate preferences owner from the provider of `preferences.storage@1`. The built-in JSON provider still receives save slot `player-settings`, data key `module-engine.player-settings`, payload version 1, and reserved event `module-engine.player-settings.save`. Gameplay persistence cannot claim the same namespace and save slot through that provider. Custom cannot forge the reserved event. The storage provider is selected from installed native services. Registration alone performs no filesystem work; disabled services, including isolated previews, do not read/write player saves.

The application chooses a writable local-user root. Standalone defaults use an absolute `LOCALAPPDATA` or `XDG_DATA_HOME` with `ModuleEngine/profiles`, otherwise absolute `HOME/.local/share/ModuleEngine/profiles`; there is no package/current-directory fallback. `--state-root <absolute-profile-folder>` isolates a profile. Namespace and slot are encoded beneath that root, so moving a package does not change the game identity. Authored and sealed distributed files remain separate from these preferences.

On load, valid stored option IDs become local choices; unavailable options fall back to current valid Project resolution with a reason, while unknown payload entries are retained. Malformed/incompatible saves use the service's read-only policy and are not silently replaced. Accepted choices stage a persistence event after validation. A write failure keeps the accepted session choice and records `persistence.saved:false` plus an error; it does not turn an accepted choice into a refusal. Retrying the current option can retry that write. The previous saved data and the persistence service's existing atomic-publication/recovery guarantees remain authoritative. Examples and menu/API limits are in [Custom Rust](custom-rust.md#script-settings-menu) and [settings](settings.md#player-menu-preferences).

Settings, menus and [synchronous physics queries](physics-rapier.md) use exact
SDK data/API identity `module-engine-data-api/v4` across linked Core, worker
probe and packets, prebuilt metadata and Engine/Player locks. Earlier
artifacts require an explicit compatible rebuild and contract update. SDK
identity covers the data and API boundary.

## Authored data and runtime preparation

Normal Host construction prepares a runtime clone with
`GameProject::prepare_runtime_with_context` before constructing executable
systems. Registered source project hooks derive their runtime parameters from
the current authored scenes; callers do not inject those parameters into the
saved graph to make a factory start. Camera, content and service discovery use
the accepted prepared session project. The accepted authored document remains
separate. Low-level callers constructing `GameSession` directly must explicitly
prepare their project when their installed contracts require it.

Stopped author-preview refresh and stopped document synchronization use the same
preparation boundary. A rejected preparation preserves the accepted document,
session and preview; restarting Play rebuilds from its accepted runtime copy.
Preparation is not permission to alter a Team blueprint.

`GameHost::shared_document()` returns an immutable generation of the accepted
document. The host's Custom bindings and the Editor preview can retain that
same generation. An existing reader keeps its previous version across an edit.
The host acquires the configuration, any affected render controls and player
settings before publishing a replacement. A failed lock leaves the old
document and controls in effect. Direct callers of `bind_game_registry` can
still provide their own mutable document.

With no preview host, the Editor updates its selection without preparing a
document copy for preview. If a legacy world selection changes the input during
host construction, the Editor keeps the exact requested document for comparison.
An edit to a scene still validates resources and prepares a new session.
These rules do not share live world or script state with Play.

On a whole-game Restart, the host requests the latest confirmed profile before stopping the old world. The persistence service contributes only its declared data key. Other services contribute nothing on restart by default. A pending or failed save refuses the restart. Wait for confirmation or resolve the save error, then retry explicitly. The previous session and worker epoch remain active. Ordinary Restart never asks the storage service to reset a slot.

If a peer rejects teardown after the restart candidate has been prepared, the
active Custom slot retains its committed script state. The next step resumes
that slot without resetting it to the initial declaration. A successful Restart
continues to create new script instances.

Editor delivery prepares active components and source-owned data, validates the
derived projection and required contracts, then retains the exact authored
execution graph. Derived parameter caches are rebuilt by Host on launch.
Delivery rejects preparation that changes execution topology, modules, ordering,
ports/resources or bindings instead of silently discarding such changes. This
keeps scene-only edits possible without publishing derived caches as frozen
Engine configuration. Source hooks must preserve foreign data; see
[optional package ownership](optional-gameplay.md).

<a id="world-and-renderer-selection"></a>

## World and renderer selection

`ModuleRegistry::render_route` follows the viewport's actual frame connection,
renderer scene connection and extraction world connection. It validates registered
implementations without constructing them. The host uses that exact world and a
`Box<dyn FrameRenderer>` from its registered renderer factory. Scene and Play
resolve the connected provider's kind from the selected Engine's catalog. A
disconnected world node can be added or moved without changing that selection.
The execution document and Engine context identify each pending preparation.
A completion for a superseded document or context is discarded. The Objects and
ECS controls resolve the default provider for the requested kind from the
registry and edit the world node wired to the viewport. The requested provider
validates the current node parameters before the Editor changes the graph or
stops Play. For profiles without a `world.store@1` binding, the Host compatibility
constructor can switch a default Objects or ECS route to the requested default.
A separately registered provider is selected by its graph module ID.

Default ECS gameplay keeps its canonical ECS as the sole mutable owner and never
constructs a second provider. Registered projection providers are populated from
the authored world by remove/spawn commands and checked for exact equality;
their caches survive subsequent ticks. Legacy graph-only `Runtime` uses the same
registry factories and route policy, independently of an authored session.

`RendererAdapter` provides CPU-only configuration identity, dependency revision,
control targets and validation before GPU construction. Vulkan owns the concrete
pass/HLSL/format checks. `FrameRenderer` provides CPU pixels or an opaque GPU lease, portable controls,
optional counters and optional synchronous candidate preparation. A factory can
also implement an independent CPU renderer with no Vulkan dependency.

`WorldProvider` returns `WorldError`, with distinct errors for provider selection,
world storage and invalid command batches. The renderer adapter and frame
renderer return `RendererError`. The Vulkan adapter preserves its concrete
`VulkanError` as the error source. Core Runtime propagates the source so callers
can inspect the kind, including unsupported controls and failed preparation.
Existing application text and report boundaries format the errors for display.

## Native frame ownership

Core `Frame` has exactly one complete representation: CPU `rgba`, or `gpu: Some(Arc<dyn GpuFrame>)` with empty `rgba`. Core interprets no native handles. The application supplies a `PresentationTarget` through `FrameRenderer::set_presentation_target`. `render_presented` returns `RenderSubmission::Ready(Frame)`, `Pending(ticket)` or `Busy`. Ready is immediate output; Pending accepts one frozen request and publishes nothing yet; Busy accepts no work. Native Vulkan permits one producer submission at a time and four output leases. The explicit `render` contract remains CPU-readable and may synchronously wait for diagnostic readback; it rejects a conflicting pending native submission. Rejected targets cannot silently enable CPU transfer. Reaccepting the same endpoint is idempotent; a different endpoint cannot replace pending work or a live source lease. Renderer candidates retain the accepted endpoint.

For the explicit Player preset benchmark, GameHost also compares the geometry sampled at the interpolated time with the last accepted evaluation. The retained path compares its projected revision. Snapshot renderers compare deformed primitives of animated objects. A busy or rejected submission does not advance the accepted pose. The fixed simulation clock still advances in real time.

Host freezes the accepted request's scene, dimensions, camera, source revision, tick and presentation provenance. Exact-ticket nonblocking polling publishes that envelope once, even if authoritative state has since advanced. Pending and Busy preserve the last completed frame and its metadata. Ready/Pending acceptance consumes only the submitted one-shot command prefix; Busy or a pre-submit error preserves it. Commands accepted by a pending submission are not replayed after a later GPU error. Restart, presentation-history reset, pause or incompatible document/content/target changes discard obsolete publication and cached completion without treating cancellation as GPU completion.

Authored Scene panes use stable process-local owner IDs, separate from authored JSON. Owner 0 preserves the legacy caller; nonzero IDs isolate pane completions. Per-owner ready mailboxes, request deduplication and FIFO demand route each completed frame only to its requesting pane and prevent a moving pane from starving an earlier waiting pane. The bounded owner registry holds at most 64 entries including the legacy owner, rather than an unbounded full-request queue. UI traversal retains visible owners even on display-cache hits; after traversal it removes hidden/closed owners' ready frames and demand, and cancels their pending publication without waiting. Runtime uses the same pending/ready contract. The backend continues owning discarded native resources until actual GPU completion; reaping may wait until the next submission or backend destruction. Scene ray/gizmo/drop projection uses the displayed request camera; new hit/drop geometry is gated until displayed revision and dimensions match current data, while an active gesture retains its captured camera.

This async contract requires separately source-bound verification. Historical reports below retain their original snapshots and do not establish acceptance of the new implementation.

## Candidate publication

A renderer change validates the current controls and all advertised presets.
Only controls whose previously existing targets were removed are pruned; a fresh
unknown target still rejects. Async preparation uses a separate factory instance.
Completion rechecks the latest document, time and controls before acquiring the
publication locks. Rejected or obsolete candidates preserve the accepted document,
renderer, frame identity and game state. Dependency watches compare success and
error states at most once per 250 ms, allowing a repaired external include to retry.

Vulkan synchronous candidates share the live device/cache but own their graph and
source configuration. Warming a pipeline does not select that candidate. Async
factory calls own separate devices, so preparation cannot reconfigure the active
wrapper. Backend counters report actual work; unavailable counters stay zero.

<a id="native-module-data"></a>

## Native module data during a fixed tick

A contribution with registered tick data prepares one typed value for its
native systems. Before a system reads or writes portable module data, Core
publishes the current value as JSON. If that system edits it, the next native
consumer prepares a new value from its edits. Replacement initialization
also receives current portable data. Accepted snapshots expose the same
`GameState::module_data` wire format.

A contract registered with `register_tick_data_with_validation` can retain its
typed value across implementations that return false from `accesses_module_data`.
Core validates the native value before running such a system. The validator
must cover every possible publication failure. Keeping the typed value must be
observationally equivalent to publishing it, running the intervening system,
and reading the value again. The writer may only update its owned portable
data. Rereading must preserve the value across changes to the world, clock,
events, and other tick state allowed by the intervening system. That
system has no access to the native value and must avoid observing or changing
`module_data`, including by converting the whole GameWorld into a portable
resource. Default systems and contracts without this validator use the
portable boundary. On acceptance Core publishes the value. On rejection it
restores the previous world, module data, events and system state.

The stock Rapier step operates on ECS components and transforms. Custom Rust
exchanges ECS data, input, events and its own script state. The ARPG frame
therefore stays typed across both systems while their world/event changes
remain visible to later nodes. Final presentation still reads the accepted
frame as portable data, with deserialization borrowing the JSON value.

<a id="arpg-health-payload"></a>

ARPG melee damage updates only `health.current`. It preserves the exact JSON
of `maximum`, unknown fields and nested values, including `null`. Subsequent
systems in the same tick observe that payload. A rejected tick restores the
previous world, events and system state before a retry.

## Fixed simulation and interpolated presentation

Interactive gameplay keeps its authoritative fixed 1/60-second step. Host retains
two adjacent follow-camera targets, current object lifetimes and enough of the
previous accepted pose to interpolate. `try_render_interpolated(width, height, alpha)` evaluates
an immutable presentation without advancing systems, Custom, input, events or
audio. The synchronous `render`/CLI route continues to use current state.
This implementation is undergoing P0 verification; its presence is not a passed
performance gate.

An optional `SystemRegistry::register_pose_projection(contribution_id, hook)`
adds source-owned visual models to the existing contribution, without another
scheduled node or a mandatory `GameContribution` field. Registration requires
that contribution to exist and be unique; only a contribution activated by the
selected execution graph runs its hook. `GamePoseProjection` reads the raw
`SceneSnapshot` and immutable `GameState` and returns fallible object-ID/model
pairs. `GameSession` applies these before Host captures its pose endpoints and
before content attaches primitive-local matrices.
`GameSession::snapshot()` retains its raw provider projection for compatibility.

Projection may replace only finite affine matrices for unambiguous existing raw
IDs. Unknown/duplicate raw target IDs, projective/nonfinite matrices and two
active owners targeting the same object are errors, without a last-writer rule.
Geometry, material, time, IDs and canonical World/profile data cannot be changed
through the returned map. Unsupported SRT interpolation still snaps normally.
Projection failure resets visual history and fails rendering while preserving
last-good pixels; committed gameplay and service events still complete. The
existing late `decorate_snapshot` hook remains after content for material/color
feedback and does not grant sub-tick eligibility to time alone. This is a pure
procedural pose extension, not a skeletal-animation system or a timing result.

Core interpolates safe affine translation/scale and shortest-path quaternion
rotation before `ContentLibrary` expands imported primitives. Matching requires
an unambiguous raw object ID and unchanged lifetime. New/reused IDs, duplicate
IDs, unknown providers and unsupported singular/sheared transforms snap current.
Geometry, materials, components and gameplay remain current discrete values.
The mutable world is never interpolated. Camera follow uses the same state pair;
the frame carries the camera actually used for rendering and aiming. Conventional
previous/current interpolation adds roughly one fixed tick of visual delay.
The point-only follow-target API has no target identity: camera interpolation is
conservatively disabled when the identity/parent maps change, including birth,
death, reparenting or respawn. A module switching targets without changing that
map must signal a camera cut through the same discontinuity event.

Restart, accepted code/content/configuration replacement and scene transitions
discard old endpoints. `SceneChanged` also resets history for the same scene name.
Native systems signal discontinuous motion with `GameEvent::presentation_reset()`;
existing Rust Custom uses `ctx.emit_event(serde_json::json!("PresentationReset"))`.
External owners use `reset_presentation_history()`. No distance heuristic reliably
distinguishes motion from teleportation: teleporting modules must send the signal.
Rejected transactions/candidates do not publish a reset.

`RenderedPresentation` contains the actual frame, camera and
`PresentationProvenance`: history generation, source tick/time pair, alpha,
visual time and origin (`CommittedState`, `InterpolatedPose`, `Invalidated`).
One actual render remains eligible per new committed tick, including static
pixels. Extra sub-tick renders require changed evaluated poses or camera;
alpha or visual time alone cannot qualify a static pair. `None` retains the last
completed frame; failure cannot replace its identity or completion time.
Time-only shader animation has no independent high-frequency capability here.

Extra renders never invoke Custom. Pending Custom-emitted one-shot clear/copy
operations retain order across ticks/failures until a successful render consumes
its submitted batch once. The existing 4096-operation bound applies. Separately,
selected `ReadyVariant`/`project_commands` recipes remain active on each actual
render, including interpolated poses, and use committed simulation time; they do
not run additional Custom or game calls. Headless execution discards GPU operations
at each step call without GPU work or an unbounded command queue.

<a id="r16-scene-updates"></a>

### R1.6 scene updates

For the canonical ECS, the Vulkan adapter receives `SceneUpdate` from the
interpolated, synchronous and authored Host render routes. Host starts from
[committed ECS changes](ecs-world.md#r16-render-extraction), then interpolates,
expands imported primitives, and applies materials and presentation effects.
The final delta carries stable IDs for spawned, removed and replaced drawables.
Edits flag model, material/color and mesh changes independently. Each drawable
group keeps primitive order, and groups are ordered by stable object ID.
Interpolation also updates owners whose displayed pose returns to the latest
accepted endpoint. Texture references to the same shared image compare equal
without reading pixel or compressed block data. Separate images compare by
dimensions, RGBA8 bytes and the optional block chain, including its encoding.
The remaining material fields and the drawable color still participate in edit
detection.

Each retained renderer wrapper reports its CPU scene revision. Host sends an
initial reset on first use, a delta if the receiver has its base revision, or
a fresh reset if the receiver has missed the retained delta. An empty delta
can carry visual time when a frame is required without drawable edits. Scene
synchronization is independent of request acceptance and GPU completion.
Polling, cancellation and Busy keep the existing frame-publication and
one-shot rules. Vulkan retains the ordered CPU drawable list and tracks the
rows named by accepted deltas. On the [R2.3 path](hardware-tiers.md#r23-scene)
the next successful graphics submission publishes those GPU updates. A busy
request keeps edits pending. A reset or scene switch reconciles the rows
against the new accepted list and can reuse meshes already in the device pool.

GameHost reprojects owners of playing glTF clips when presentation time
changes, including joints on an object whose ECS transform is stationary.
GameHost supplies the IDs of the posed groups to receivers that support retained
deformation. Vulkan places them after the immutable mesh data, preserving the
drawable order and updating bounds for culling and shadows. A pose change reuses
this space. An unchanged index layout needs no new index upload. Receivers
without this capability receive the full posed snapshot. Vulkan also retains
its existing device, graph, material and storage-limit fallbacks. [glTF playback](content.md#gltf-animation).

The software renderer, explicit `author_snapshot()` for picking/diagnostics,
and compatibility world providers retain the snapshot path. A contribution can
register a `GamePresentationScope` to select potentially affected pose and
appearance IDs in the accepted state. The hooks must work on a partial input
with identical per-item results, and decoration must preserve ID, primitive
count and order. Crate Garden, the source Puzzle and ARPG register scopes.
Active legacy hooks without a scope use full snapshots.

#### S3 verification

Before R1.6, `PresentationSample::capture` built the complete raw snapshot in
`GameHost::step_budget` before and after the tick, and again in
`try_render_interpolated`. The existing standalone S3 benchmark mutates its
own draw list, so it cannot observe this Host-to-renderer boundary. The R1.6
test uses the S3 layout and IDs through an authored schedule, GameSession,
GameHost and the retained receiver.

```powershell
cargo test --offline --locked --release -p module-engine-host --lib render_extraction_tests -- --include-ignored --nocapture --test-threads=1
```

The fixture has 11,000 live drawables and 2,000 entities with eight registered
schema columns. It asserts the exact set of 1,000 moved IDs and 10,000 untouched
objects, an empty repeat and schema-only update, material-only and structural
edits, and recovery after two missed updates. The CPU and offscreen Vulkan
fixtures compare pixel bytes with their full-snapshot reference. The CPU test
also compares the entire retained drawable list in stable order. The small
fixture covers parent/child interpolation, tick rejection and a scene switch
that reuses an ID. These are extraction and image-equivalence checks using
cube drawables. The native S3 asset-coverage, window-interoperability and
performance benchmarks have separate verification routes.

## Headless and optional services

`RenderMode::Headless { world_node }` names a registered world without invoking any
renderer factory. A profile with an explicit `world.store@1` binding requires that
node to be the world connected to the renderer route. Existing headless documents
without this binding can name an active world without a viewport. Composition and
component contracts remain validated. Construction skips GPU/tool initialization,
eager model decoding and, by default, native host services. The worker publishes
`frame=None`. An explicit render call returns an error before decoding content.

An application can pass `HostServiceRegistry::headless_saves_at(profile)` with
`services_enabled: true` to run the game's declared `persistence.json` request.
This requires the persistence feature. The profile must already exist outside
the asset tree. An absent gameplay request is an error. Ordinary registration
alone keeps headless execution free of service effects. The selected mode
leaves audio, other services and player preferences inactive. Committed ticks
and save receipts use the same path as interactive play. An author preview
refresh retains the active save owner or rejects a changed service request.
For packaged games see [headless gameplay saves](player.md#headless-saves).

Active contributions can request generic native services. ARPG requests the
optional `audio.wav` service only when its audio system is scheduled and has cues.
Puzzle requests none. `module-engine-host-services` has no audio feature by default;
the Kira playback implementation is compiled only when selected. An omitted/disabled build
creates zero service instances and performs no audio file reads or endpoint calls.
Muting an already constructed service preserves logical event diagnostics while
suppressing playback. Replacing its configuration starts fresh diagnostics.

Service consumption/reset occurs after a successful game transaction. A service
error is retained as failed host activity; it cannot report a rejected tick or
restart after the game has already committed. Input acknowledgment, restart epoch
and queued-edge cancellation follow the committed operation. Later successful
frames do not silently hide the service failure.

The actor has one generic retirement atomic. A UI handle can signal it without
waiting for a slow Custom call. Audio stream ownership prevents a retiring actor from
playing over or stopping its successor's voice. See the service crate README.

## UI boundary and shutdown

`GameWorker::spawn` receives a host and an optional thread-safe wake callback.
The editor supplies an egui repaint closure. The host crate has no egui context.
Snapshots retain the actual completed frame tick, presentation revision and time,
separately from newer state or errors. Commands and captured input edges remain
bounded; one interactive tick yields back to the mailbox. Rejected Custom code,
epoch checks, priority restart and last-good state retain the previous protocol.

Dropping a UI handle signals retirement and shutdown without joining. The owning
thread destroys GPU/Custom/native resources. After the event loop,
`finish_after_ui` signals all remaining owners before joining them. Arbitrary
native teardown side effects after a committed operation are not rollbackable.

The actor boundary prevents a slow simulation call from blocking UI methods; it does not make slow systems meet their budget. Native output uses shared leases without normal CPU pixel transfer; the producer checks GPU completion through nonblocking exact-ticket polling. GUI submissions/retirement remain bridge-owned; explicit diagnostics retain readback. New async sources require separately bound checks and an independent conclusion in the [async report](archive/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](archive/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](archive/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.
