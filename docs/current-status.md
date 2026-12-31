<a id="текущее-состояние-moduleengine"></a>

# Current ModuleEngine Status

[English](current-status.md) | [Русский](ru/current-status.md) | [Documentation](README.md)

The [approved 1.0 architecture](decisions.md#native-sdk-10) is a target, not a claim of implementation. The [roadmap transition](product-roadmap.md#transition-10) separates merged technical work, open candidates and outstanding owner checks.

The native Editor implements [Islands Dark steps 1–7](editor-ui-islands.md#steps).
It uses a shared palette and drawing primitives in `ui_kit/`, a single top bar
and a 20 pt collapsed status bar. Operation errors remain expandable and
commands retain their availability checks. The four main panels, graph,
Inspector and project dialogs share these controls. New Project suggests the
name from the selected first scene until the first manual edit. Small windows expose all
saved areas as tabs and preserve the original panel layout when expanded.
The body font stays at 14 pt. The stage key is `islands-editor-01`.
[Visual acceptance](editor-ui-islands.md#acceptance) and the full Windows and
Linux stage checks are separate from PR checks.

Native Garden checks its application entry against the same `player.json`
inventory that Player uses to validate the project. Each launch checks the
installed package again.

[CI](ci.md#stage-boundary) runs fast checks on code PRs. The final integration PR
updates the stage key so the queue tests the whole stage on Windows and Linux.
Record the stage result against the merged SHA.

[Save As](asset-workspace-api.md) into an existing folder now shares the project
writer lock with Save and file history. Rollback checks changed outputs before removal.
The editor publishes a metadata backup only after flushing and verifying its contents.
Picker imports stage outside the catalog and publish resources and project
metadata together. Asset scans refuse incomplete generations.

The [product roadmap](product-roadmap.md#map) owns current priorities, status and user acceptance. This page describes implemented technical boundaries. The Cargo version remains 0.4.0. MF-8.1 documentation, the MF-8.2 audit and two accepted cleanups are delivered. Runtime/PreviewBuilder, scalar and register_module_tool extraction remain separate work. The roadmap separates the [local G1 playthrough](product-roadmap-checks.md#local-g1) before MAU (V0.5.4) from the [clean Windows check](product-roadmap-checks.md#clean-g1) before public release (V1.0.4). The V0.7.1 and V0.5.0 cards keep their own checks. Technical evidence on this page does not replace user acceptance.

The Release Player provides an uncapped preset benchmark with Immediate window presentation and real-time fixed-step simulation. See the [Player command and measurement boundaries](../crates/player/README.md).

[Crate Garden](g1-game.md) validates saved moves without copying the entire
Undo journal. Restoring a session still checks each state and transition.

An application can [save gameplay without rendering](player.md#headless-saves)
to an explicit separate profile. The G1 storage diagnostic uses this path.
Ordinary headless verification still opens no slot. Audio, preference storage
and rendering stay inactive in both cases.

Synchronous save failures also block ordinary Player exit until confirmation
or an explicit choice to leave. A failed publication retains the latest
validated snapshot for manual retry. A newer request invalidates it. Retry
rechecks the file and cannot overwrite a newer version. A refused slot reset
stays unconfirmed and requires a separate decision.

The [Player benchmark](player.md) uses fingerprints of its authored reference
workloads. The full Two Arenas documents and their controller source are now
test fixtures. This change does not strip content supplied by a project.
New native [Player exports](player.md) also remap local compiler source paths.

[Package validation](player.md#how-player-checks-a-package) parses the checked project bytes and compares the asset declarations against the same verified file hashes. Each launch starts a new check.

Player can opt into [background progress saves](player.md#async-saves). The default remains synchronous. The game prepares the snapshot and the slot owner publishes it in order. Only a confirmed current revision counts as saved. A receipt can be released only after the slot owner has processed its outcome. This pilot leaves project files and Player preferences unchanged. A terminated background writer reports an unknown publication outcome and requires reopening the game before further saves.

For opt-in background saves, Play can prepare an idle thread before the first request. Publication still requires an admitted operation. Once the owner collects all accepted receipts, it can poll an idle slot without acquiring the writer mailbox. On a restart, the [Vulkan renderer](gpu-hlsl.md) defers a draw that would create a second cold set of resources while a cancelled frame of the same size is still in flight. The renderer polls completion without waiting.

If any service rejects background mode, setup drops the entire candidate before play. The Player distinguishes a retryable publication failure from a slot requiring recovery. The First Seed measurement separates the costs of tracing and repeatability from the two game comparisons, with the same required Bench decisions in each category.

A [whole-game restart](shared-game-host.md) retains the last confirmed profile in both persistence modes. If a save is pending or failed, the current world stays active so the player can finish saving.

Editor and Player use the shared Vulkan shell. The root and detached windows present Scene and Game graph images on the same device. On CPU Vulkan, the interactive shell lets the UI submit a completed image before more work from its producer. The [Player contract](player.md) describes the wait limit, image lifetime and diagnostic checks. The [Windows startup benchmark](bench.md#editor-first-frame) compares the first visible Editor frame with a rebuilt reference. The [paired S1/S2 result](evidence/r26-player/README.md) records the effect of native window pacing against R0.6.

The [native binding check](bench.md#gpu-binding-evidence) counts new texture
bindings and observes an image lease across pane teardown. Its offscreen
report separates producer readback and diagnostic capture. Reports no longer
supply placeholder copy counters.

The [external SDK consumer](external-sdk.md) uses an exported source SDK and an independent Cargo project. Player validates and executes the selected composition with the game’s own registrations. For [#207](https://github.com/ModuleEngine/ModuleEngine/pull/207), two Windows projects built `sample.counter` without changing the SDK. Headless replay, separate windows, incompatible schema rejection and independent updates were verified. The example renders the scene on the CPU and presents the window through Vulkan. The check covers this source SDK and game. A stable Rust ABI, Vulkan timing and the complete 1.0 delivery remain outside its scope.

New native applications can start with `native_game_with`. The external counter uses that path for packing and launch, without registering the stock spin example, Custom script nodes or their worker provider. The existing stock composition APIs remain available.

Fresh external counter projects build a separate `sample-counter-pack`
developer tool for preparing content. The game rejects preparation commands.
Distribute only `sample-counter-game` and its sealed `content` directory.
Content includes a README and three notices from the fixed SDK.
New templates include the tools for project creation, explicit updates and
builds with SDK verification. These commands work without the engine checkout.
Existing projects keep their original command line.

The template registers its own `sample.counter.motion` component and typed
read projection. The packer exports the schema and its exact pin. One
data-only amplitude edit changes the position in the same game executable.
The [Component Inspector](external-sdk.md#component-inspector) opens an isolated, pinned field sheet without executing the game. The producer validates a new proposal against its own composition. Full external scene authoring remains open.

A game can pass its own controls and HUD to `run_host_with_ui` for the active
runtime owner. The external counter demonstrates this binding without a stock
registration. Its egui test covers input, state, HUD text and restart without
a native window. Editor and benchmark registrations are unchanged.

Packaged applications use the precompiled-only script provider. Editor Play and export retain the authoring provider. Existing Custom manifests are unchanged.

Editor uses GameHost for all playable projects. Opening a project requires `game`. The root `project.json` contains a neutral scene. See [preview boundaries](architecture.md) for the remaining internal graphs.

<a id="цели-и-границы"></a>

## Goals and boundaries

- **Editor builds.** The default `full` Editor links ARPG, Puzzle, G1 and the reference capabilities. The `light` and `authoring-min` build profiles offer reduced project capabilities without stock games. One package table drives the stock Cargo and registration wiring. The CLI lists installed templates in `--help` and creates projects through `--new <template>`. The [composition contract](editor-extensions.md#r41-editor-extensions) describes build flags and package registration.
- **World.** R1.8 completed the Bevy-backed ECS storage change within its accepted performance bounds. Core owns stable IDs, the fixed-tick schedule and rollback. Object remains a compatibility provider. The Editor world controls resolve installed defaults from the registry and operate on the connected world. An explicit replacement records `world.store@1` in the [Engine profile](engine-profiles.md). ARPG can borrow the native `actor` projection while authored and portable values remain exact JSON. Its [native tick frame](shared-game-host.md#native-module-data) can stay typed across Rapier and Custom Rust. GameHost extracts the retained render scene from the accepted world. R1.9 supports [batch edits of transforms and one named JSON component](ecs-world.md#r19-batch-motion). See the [R1 record](product-roadmap.md#rebuild-r1) and [ECS contract](ecs-world.md).
- **Game snapshots.** The [worker](shared-game-host.md#worker-publications) shares an immutable copy of the last committed world and a separate accepted document across frame and status updates. After a tick with no entity writes it can also reuse detached ECS rows still held by a reader while refreshing the clock, control and module data. A halted session keeps its last pose and no longer schedules fixed steps until the world resumes.
- **Long games.** [Module data](optional-gameplay.md#module-data) shares immutable records. Replacing one record preserves the others without copying their JSON. Garden reuses accepted state validation on idle ticks and checks a single blocked direction against the current position. Changed profiles still pass through the contribution's current-state checks. Restore also checks the saved chain of moves.
- **Renderer.** R2.4 is accepted on the recorded reference. The stock path uses retained GPU scene data, frustum culling and indirect draws on qualifying Vulkan devices. With a sampled D32 attachment, a current-frame depth seed also enables Hi-Z rejection. The measurements and their limits are in the [R2.4 receipt](evidence/r24/README.md). R2.5 derives image barriers and shares memory across disjoint transient lifetimes. In the [matched S4 check](evidence/r25-s4/receipt.md), Forward and Deferred match the reference pixels and use 43.48% and 51.85% less graph image memory per slot.
- **Review follow-up.** RV-A, RV-B and RV-C are complete in the roadmap. Scene and Play follow the connected provider. History retains opaque authored data while checking required files. Linked-template drafts survive selection changes. The [ARPG tick trial](evidence/rv-c-arpg/README.md) with 20 live enemies supports the recorded [R6 decision](decisions.md#rv-c-arpg-tick). [RV-D scope](product-roadmap.md#rebuild-rv-d) records separate maintenance criteria.

<a id="реализовано"></a>

## Implemented

- **Scene changes and Restart.** If a [stop hook fails](scenes.md), teardown and subsequent recovery writes cannot replace the last accepted system state or resources. A tick committed before the refusal stays committed.

- **Project files.** Concurrent edits to the same generation cannot both replace the same [authored sources](scene-files.md) through ProjectTools. A late target check failure triggers rollback of earlier writes. Recovery after a process crash across several files remains unconfirmed.
- **Inspector.** A rejected [scene component edit](component-schemas.md) retains the draft and leaves the document and history unchanged.
- **Scene editing.** Redrawing Inspector with the same selection avoids copying other scenes. [Cancelling a transform](scene-files.md) restores the authored pose even when preview preparation fails.
- **Document publication.** [GameHost](shared-game-host.md) and its script bindings share the accepted document with Preview. A settings lock failure preserves the previous document and render controls.
- **Editor JSON and history.** Duplicate object keys block File Apply and Save, raw component edits, node parameters and execution graph drafts. A rejected in-memory [Undo or Redo](history-assets.md) keeps the cursor and reports the reason.
- **Gameplay Systems.** Interactive [graph Apply](editor-game.md) waits for the selected Scene to be prepared. A failed build or a late policy rejection preserves the current graph, preview and editable draft.
- **[Checkpoints](history-assets.md).** The Saved versions panel lists readable checkpoints alongside errors for broken entries. Restore respects pending drafts. Files are synchronized before publication without replacement.
  Duplicate JSON keys invalidate the affected checkpoint. Restore, Merge and file jobs finish validation before acknowledging a revision.
  [Three-way merge](history-assets.md) preserves the order of graph nodes and edges. Ambiguous reorders require an explicit choice for the affected graph.
  Edits to different scene objects can merge by ID. Separate system parameters can merge on an unchanged schedule.

- **Team export.** The [support files](distribution.md) copied from Full are limited to six pinned bootstrap and platform helpers. Engine development scripts stay in Full.

- **Minimal audio delivery.** Player selects playback from actual requests. A registered owner can prove the exact stock controller does not read files, allowing unused cue WAVs to be omitted. Unknown or changed code retains the declared library. Authored data and Team rights remain intact. See [audio delivery boundaries](player.md#minimal-audio-package).

- **V0.5.2.** In checked Full, [Engine Overview](engine-overview.md#composition-edit-v052) searches across groups and links declared service requests to their exact authored nodes where known. The module card supports preview recovery, checked library changes, cancellation and Undo. Team retains read-only discovery.

- **Capability usage.** Project Settings provides a read-only map of direct consumers and dependency consequences in Full and Team. It shares the Overview inventory and actual declared service requests. It does not grant Engine editing or remove capabilities. See [usage boundaries](engine-overview.md#capability-usage-v051).

- **Saved configuration.** [Saved pins](engine-overview.md#saved-pins) in Full compares the last accepted project with applied module, profile, schema and SDK pins. It excludes pending drafts and external file edits.

- **Implementation choice.** In checked Full, [Engine Overview](engine-overview.md#alternatives) lists world and renderer options, post-effect package versions, and pose providers for the selected model. The connected world switches in the catalog. Graph and Inspector remain the authoring tools for post effects and pose providers.

- **Editor.** Full with verified sources can change Engine and Project. Team freezes the architecture and allows only the exposed Project changes. Scene, Hierarchy, Inspector and Assets edit the authored project. Game runs a separate Play copy. History / Merge rejects a prepared result after the source document or its revision changes, before changing authored data or history. See [editor workflow](editor-workflow.md) and [distribution](distribution.md). Unchanged Inspector frames reuse the prepared scene and draft sources. Personal pane changes are detected in memory.
- **Asset registry.** Assets, the catalog and the import picker share the stock type and importer table. Import uses the existing file transaction and Undo/Redo. See the [asset workspace contract](asset-workspace-api.md#asset-type-and-importer-registry).
- **New projects.** Creating Two Arenas in New Project or with `--new two-arenas` indexes the template resources before saving. Reopening an unchanged copy keeps their IDs. Installed shaders remain protected when the project shares the Engine directory.
- **[glTF loading](content.md).** File reads are bounded. The loader checks repeated scene geometry before opening dependencies and limits the expanded payload of a single model to 512 MiB. Assets Import checks the 128 MiB limit before reserving a destination for a model, texture, audio clip or panorama.
  Model import verifies the exact bytes of every copied input against the loader's fingerprints.
  Derived texture blocks survive the removal of private staging in builds with texture baking.
- **Panel registry.** Personal and named workspaces save stable string panel IDs. The Editor reads old layout files and retains their arrangement even when a panel is unavailable. See [editor extensions](editor-extensions.md).

- **Mesh shader experiment.** On the fixed S5 view, the original Tier B prototype reduced the median run mean GPU graph time from 4.552 to 2.461 ms. Meshlet preparation took 15.93 seconds. R2.4 is the production path. See the [source-bound comparison](r81-s5-meshlets.md#r81-result) and [decision](decisions.md#r81-meshlet-prototype).
- **Vulkan editor prototype.** Both painters drew the Editor root on an R2 device and met the timing and text criteria at native 100% and 150% DPI on the Windows reference machine. The Editor and Player use the library painter. Reproduction uses the [historical R3.1 checkout](editor-vulkan-spike.md#r31-reproduce). See the [measurements and captures](editor-vulkan-spike.md#r31-results).
- **ARPG damage.** Melee damage preserves every untouched health field, including numeric representation and unknown nested data; scheduled regressions cover downstream observation and late rejection/retry. See the [health payload contract](shared-game-host.md#arpg-health-payload).
- **Physics.** An optional [Rapier step](physics-rapier.md) supplies `physics.step@1` and `physics.queries@1` at 60 Hz. The solver reads native rigid body and collider projections and restores rejected ticks from periodic checkpoints. Scene projects the scheduled provider's lines over the accepted preview through `SceneOverlayProvider` and shares camera perspective settings with the renderers. Player selects its native feature from the authored schedule. Editor can be built with all three games and without Rapier. Two Arenas uses the installed physics option or planar obstacle checks. The planar controller retains physics-authored height and continuously blocks complete crossings of fallback obstacles. Crate Garden keeps its grid rules. An opt-in [axis-aligned box provider](physics-rapier.md#axis-aligned-box-physics) uses the same step and query contracts with a separate native feature and schema.
- **Audio.** The optional [audio service](../crates/host-services/README.md#concurrent-wav-music-and-effects) keeps legacy `audio.wav` requests and uses Kira with CPAL output on Windows and Linux. Service manifests declare versions, peer dependencies and slots. Player preferences use the installed storage provider, currently the versioned JSON service. The windowed Player opens the output during game loading when cues are configured and enabled. WAV, OGG/Vorbis, MP3 and FLAC clips support independent bus gains, fades and spatial emitters. Each service shares decoded frames across cues resolving to the same path.
- **Persistence.** The [JSON storage service](../crates/host-services/README.md#versioned-json-persistence) leases a writable slot to one process and rejects stale write/reset candidates. Instances inside that process share ownership for transactional replacement; source bytes and the version-1 envelope remain protected. A committed game tick and a successful save publication are separate results.
- **Math and dialogs.** CPU matrix operations use `glam`, with the existing row-major renderer/SDK boundary. The editor's native file and folder pickers use `rfd` on Windows and Linux. See the [editor workflow](editor-workflow.md) and [desktop check](verification.md#native-pickers).
- **Resident geometry.** When stale mesh ranges exhaust a storage buffer, the Vulkan renderer retries with live geometry once. The previous generation stays usable until the new submission succeeds.
- **Repeated meshes.** On a layout change, Vulkan can [compact sparse instance rows](gpu-hlsl.md) while keeping shared mesh data. Small changes keep stable slots.
- **Transparency.** With compatible indexed materials and no skin poses, stock Forward and Deferred [expand only the blended triangles](gpu-hlsl.md) for sorted transparency. Opaque and masked geometry stays resident.
- **glTF animation.** GameHost evaluates the selected native pose provider. Compatible retained Vulkan graphs deform skinned glTF meshes in compute and publish current bounds and opaque caster vertices before drawing. CPU deformation serves neutral snapshots and compatibility rendering. Existing scenes loop the first applicable glTF clip. Full can select installed providers and Player uses the saved selection. The Khronos playback check covers CesiumMan, Fox and the static crystal. See [content and verification](content.md#gltf-animation).
- **Surface materials.** Stock Vulkan paths support metallic/roughness factors and maps, alpha mask and blend. Selecting a material opens its editable properties and a live draft sphere in Assets Details. Pending material drafts participate in the project unsaved-work guard and require explicit Apply or individual Discard, including when Assets is hidden. Vulkan Player exports the source maps and derived BC7/BC5 mip chains. Retained comparison reuses shared texture identity and compares separate images by value. [Material contract](content.md#surface-materials). The indexed Vulkan cache borrows base pixels from the source and retains no extra decoded mip chain after upload.
- **Lighting.** Vulkan publishes directional, point and spot lights through the shared ECS schema. Stock Forward and Deferred use clustered culling for local lights. The Engine author can choose Lambert for direct surface lighting. Existing graphs use GGX by default. [Light contract](gpu-hlsl.md#punctual-lighting).
- **Shadows.** The optional Vulkan `light_shadows` component enables four sun cascades and a local-light atlas with PCF. The Engine author can choose a shorter directional range for the graph. Retained frames reuse unchanged tiles and caster vertex ranges, including static buildings alongside a posed character. Atlas updates appear in GPU timings. [Shadow contract](gpu-hlsl.md#shadow-maps).
- **Environment.** Stock Vulkan paths can shade the scene from a Radiance HDR panorama or a physical sky, using diffuse spherical harmonics and prefiltered specular IBL. [Environment contract](gpu-hlsl.md#environment-lighting).
- **HDR and antialiasing.** Vulkan supports optical exposure, automatic exposure, bloom and ACES or AgX. The optional temporal graph reprojects camera and rigid-object motion. The existing FXAA profile remains available. [Render contract](gpu-hlsl.md) and [S4 motion check](bench.md#r55-checks).
- **Module contracts.** Core validates named contract majors and ABIs with shared manifest types during module registration and post-effect loading. File Apply and Save validate draft bindings before changing authored state. Existing project and package formats retain their exact pins. See [installation and activity](editor-extensions.md#installation-and-activity).
- **Batch work.** Systems can submit independent work through [`jobs@1`](module-execution.md#jobs). The native composition binds the provider. The stock provider works sequentially and ARPG uses it for target selection.
- **System access.** ARPG, Rapier and Puzzle declare their ECS access at registration. An opt-in verification build checks bound write ports and component writes inside each system node and rolls back a rejected tick. [Execution contract](module-execution.md#system-access).
- **Post-effect packages.** A verified Full Editor can replace a compatible HDR color compute pass in place with an exact asset-folder version. The authored shader snapshot follows the Vulkan export path into Player. [Post-effect contract](gpu-hlsl.md#post-effect-packages).
- **Editor renderer selection.** The Editor gets render paths and material preview from installed renderer adapters. The connected renderer and pass manifests determine the scope of Project render controls. [Render contract](gpu-hlsl.md#редактирование-в-engine).
- **Stock Vulkan passes.** Build-time JSON manifests supply pass registration, plan preparation and the runtime roles for renderer-owned shader conventions. Full and Team inventory the manifests, and Player embeds them. [Render contract](gpu-hlsl.md#редактирование-в-engine).
- **Vulkan shaders.** Runtime pipeline preparation and Player export use the same stock sources and fixed entry points. Export derives shader variants from prepared passes. The versioned SPIR-V key is stable across compatible Rust builds. [Shader cache and sealed Player](gpu-hlsl.md#заранее-скомпилированный-player-и-кеши).
- **Delivery.** Installed renderers declare the shader cache, baked textures and tools used in export. Host resolves the installed `script.runtime@1` provider for scheduled Custom, Player packages the selected workers, and the Windows Release Editor shipped in Team uses reproducible linking. Player uses built game logic and SPIR-V. Crate Garden has ten levels and a Windows acceptance record on the reference machine. Two Arenas is the technical ARPG example. See the [Crate Garden receipt](archive/g1-verification-20261101.md), [game authoring](editor-game.md) and [Player](player.md). New interactive and exported Custom workers use Cargo dev with `opt-level = 1` by default. On Windows, Custom program reuse checks the default Cargo configuration under an absolute user profile. [Custom program store](custom-program-store.md)
- **Reference deliveries.** The [content check](player.md#reference-delivery) inspects First Seed, Native Garden and external Counter packages, including decoded source maps and known embedded markers. The [Native Garden packager](../examples/native-game/README.md#ship-one-executable) preserves the original First Seed export and creates a separate ZIP with one game executable and its prepared content. Existing Custom exports can contain author-written Rust in JSON.

Custom Rust builds wait up to one second in total for both output readers after a command exits. The [Cargo dependency lookup](custom-rust.md) uses the remaining build time. The gameplay call limit in the Editor stays at 150 ms.

A [scheduled Custom Rust Update](custom-rust.md#ecs-inputs-for-scheduled-rust-update) can declare the ECS inputs it reads. Existing sources without a declaration receive the full ECS view. The generated Two Arenas controller and empty scheduled Update slots in new Team projects declare that they need no ECS inputs.

Scheduled Custom can separately declare exact resource IDs or an empty resource list. Existing declarations retain dynamic resource access. Oversized static path tables fail during preparation with the field identified; export selection is unchanged. Worker diagnostics retain the actual error kind and budget, and timeout acceptance requires `Timeout(150)`. See the [Custom input contract](custom-rust.md#ecs-inputs-for-scheduled-rust-update).

<a id="открыто-и-не-подтверждено"></a>

## Open and unconfirmed

The rebuild roadmap records planned renderer, editor, physics/audio and animation work. A clean-machine G1 delivery and independent author handoff remain open. Linux CI uses software Vulkan. Hardware Linux, physical input/scanout, new cold-start measurements and the ARPG frame-rate target each need their own evidence. See [Linux support](linux-support.md) and the [owner check cards](product-roadmap-checks.md).

<a id="как-выбирать-доказательства"></a>

## Choosing evidence

Use the source SHA, artifact hashes, target, features and limits in each receipt. The [status archive](archive/status-archive.md) preserves the dated historical reports and original paths of local evidence.

<a id="маршруты-проверок"></a>

## Verification routes

The [local Windows queue](local-queue.md) records verification against a committed snapshot and serializes heavy jobs on the shared stand. The [perf-cpu profile](verification.md#perf-cpu) records native Release timing probes. The [module data baseline](verification.md#mf-02-baseline) compares the JSON and typed routes on the same counter graph. The [MF-3b receipt](evidence/mf-3b.5/README.md) records the paired S2/S3 and CPU results. The [Vulkan baseline](bench.md#mf06-vulkan-baseline) records native S4, R5.2, R5.3 and standalone renderer workloads. The [MF-5.9 measurements](bench.md#mf59-vulkan-recording) locate the pipeline-key cost during frame recording.

Documentation-only PRs run link and bilingual roadmap checks and build both map pages. Code PRs run formatting, static analysis and selected CPU tests on Ubuntu. At a stage boundary the protected queue runs the [full CI matrix](ci.md#stage-boundary) on the proposed merge, including the workspace, minimal Player, Editor and Player feature subsets, native checks and packaging on Windows and Linux. The push to main records the result without repeating these builds. For local work, start with the [verification profiles](verification.md#profiles) and inspect the plan for the affected contract.
