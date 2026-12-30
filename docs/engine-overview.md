# Engine Overview

[English](engine-overview.md) | [Русский](ru/engine-overview.md) | [Documentation](README.md)

Engine Overview implements tasks 2.1–2.5 of the
[editor clarity plan](editor-clarity-plan.md#stage-2). It is the entry point for
understanding **one configurable ModuleEngine and the current game project**.
It reads the [source capability inventory](engine-capabilities.md); it does not
introduce another executor, an Engine catalogue or a new authored document format.

## Opening the overview

With Full Engine authoring available, choose **Windows → Composition → Engine Overview** or
select **Engine Overview** in an area's type selector. A fresh Engine layout
starts with this pane. Existing saved personal layouts keep their areas, types
and graph navigation. The Project default remains Scene/Hierarchy/Inspector/Assets.
The window command reuses an existing matching area or adds one beside the active
area under the [existing navigation rules](editor-workflow.md).

Overview retains the existing Engine boundary: Full and checked matching sources
are required. Team does not acquire Engine access or an editable gameplay schedule
through semantic gameplay ownership. This stage does not change source checks,
Project exposure, native features, package bindings or SDK/lock rules.

## Reading identity and state

The header shows the project, unsaved changes, editing rights and the ID and
version of the selected profile. Hover over the project name for the path.
The working configuration includes the current Engine graph and exposed
settings. Local Full edits can differ from that profile. Missing or invalid
profile data stays unknown.

Under **Capabilities**, browse **Technical systems**, **Gameplay packages**
and **Game project**. **Unknown owner** appears for missing metadata. Counts
include installed options that the project does not use. The connected renderer
is selected initially when its description is available. An ambiguous root
viewport connection cannot identify an active renderer.

**Search all groups** matches names, IDs, purpose and declared dependencies
across the groups. Both `audio.wav` and `audio.playback` find the playback
service. A filtered-out card has no actions. **Clear** restores the selected
group. In narrow areas, editing the query shows results and **Back to systems**
returns from a card to its list.

Read three facts separately. **Installed** describes the installation.
**Allowed in project** or **Available in project** describes the project's
access to the capability. **Authored participation** reflects the applied
configuration, including declared requests. An installed example may be unused.
**Unknown** means the evidence is insufficient. None of these facts proves
that Play works, a device is ready or a Player contains the capability.

Use **Technical details and evidence** for the implementation, contract version,
dependencies, component contracts and reasons behind the reported states.
Activation alternatives retain their “any of” meaning. Static component
consumption cannot establish what a particular native system instance reads.

<a id="saved-pins"></a>

## Compare saved and working pins

In a checked Full installation, open **Engine Overview → Saved pins**.
**Saved** is the document accepted by the last successful open or project save
in this session. **Working** is the applied document. Pending JSON and tool
drafts stay outside the comparison. The view uses the existing unsaved-work
baseline and never rereads the project or changes its history. Another process
can change the disk copy after the baseline was recorded.

The view compares the profile ID, version and fingerprint, lock fingerprint,
SDK version and data API fingerprint, component schema owners, versions and
contract hashes, system state schema versions and all `module_versions`,
including inactive entries. **Not pinned** marks a missing entry on one side.
Expand **View matching pins** for shared values. A new project without a saved
file, unavailable source evidence and a missing Engine lock are distinct cases.

After applying a library change, inspect both profile identities before saving.
A failed Save keeps the previous baseline. Successful Save moves it to the
applied document. Undo can then make the working pins differ again. Matching
pins say nothing about other edits, activation, build compatibility or runtime
readiness. The view adds no persistent project or layout fields.

## Capability usage (V0.5.1)

**Project Settings → Capability usage (read-only)** is available in Full and
Team. It uses the same cached source inventory as Overview without granting
Engine access. Expand a capability to see its direct consumers, their authored
participation and the consequence of losing the declared dependency. The same
explanation appears in Overview details. Refresh updates the map from the current document.
Pending refresh is explicitly marked. Reading the map never changes the project,
schedule, history, permissions or active Play copy.

Host contribution service edges come from their actual `service_requests`
callbacks for this project. Player preferences show their own storage request.
Audio lists the authored `Sound.cue` resources when audio is requested. Input
remains owned by the installed gameplay implementation; this map does not add a
key-binding editor or claim audio-device readiness. An installed service in a
project without a request is distinct from a requested one.

Required modules, services and libraries are distinguished from ordering and
“activated by any” alternatives. The latter do not assert that losing a single
alternative breaks a consumer. Unknown participation and inspection diagnostics
remain visible. A missing declared consumer does not prove that removal is safe.
This is a direct source relationship map, not a transitive removal validator, runtime
trace or capability-removal command. Engine changes remain Full-only.

<a id="composition-edit-v052"></a>

## Changing the Engine library (V0.5.2)

In Full with verified sources, select a module contract in **Engine Overview →
Capabilities**. The **Engine library** section lets you change which modules
this project's Engine profile offers.

1. Stop Play. Apply or explicitly discard any pending edits, including hidden
   material drafts.
2. Choose **Prepare removal** or **Prepare addition**. This leaves the document,
   files and history unchanged. The editor blocks removal if a scheduled or
   connected consumer, a declared active dependency or the Engine default
   schedule needs the module. It also blocks removal when it cannot establish
   usage. The message identifies the scheduled node and stage where available
   and lists related service requests from the same callbacks as the usage map.
3. Choose **Cancel composition** to keep the document unchanged, or **Apply
   composition** to update the profile and its exact lock in one Undo step.
   Apply checks Full permissions, source availability, profile, lock, resources
   and document validity again. Use **Save Project** to write the file.

A prepared change belongs to one module, document instance, revision and path.
Use **Review pending change** to return from another card or a filtered list.
Cancel before preparing a different module. After an edit, Undo or Save As,
choose **Prepare again**. Opening another document clears the previous choice.
A failed new preparation leaves no applicable candidate.

If the Scene still uses an older execution structure, choose **Rebuild preview**
on the module card. This prepares the current authored project with the existing
library. A failed rebuild keeps the previous preview. The library, history and file
stay unchanged until their respective actions. When the Scene is ready, review
the choice and click **Apply composition**. Play and unresolved drafts block edits.

### Two Arenas walkthrough

1. In the active example search for `audio.wav`. Select **Audio playback
   service**. Under **Requested by**, follow the **Show** button with the
   stage, node ID and `game.audio`. **View ARPG sound events** opens the module
   card directly. The service itself stays installed.
2. In **Gameplay Systems**, check the selected node, then choose **Delete selected
   node** and **Apply graph draft**. Wait for preparation to finish. The applied
   graph stops requesting playback and keeps the cue resources. If several nodes
   are present, inspect each remaining consumer before removing the module.
3. Choose **Back to Engine Overview**. The editor returns to **ARPG sound events**
   even when the service request has disappeared. Choose **Prepare removal**.
   Try **Cancel composition**, then prepare again and apply.
4. The first **Undo** restores the library. The second restores the graph and its
   request. Use **Save Project** to persist the state you want to reopen. Existing
   Player exports remain unchanged.

Disabling an explicitly enabled feature moves its property values into the
existing inactive archive. Other JSON fields, cue references, schema and state
pins and the SDK identity are preserved. To enable an excluded feature through
Engine Exposure, first add its contract back. Adding a contract leaves it
inactive and does not recreate a request.

Team retains read-only access to the usage map. Changing the library leaves
the installed native services, linked code and Cargo features in place.
Building a minimal Player is outside this operation.

## Alternatives

Choose **Alternatives** to see replacements for the working configuration.
The world and renderer sections follow the registered viewport and renderer
roles. They show the connected provider and build-installed modules, including
those outside the project's module library. **Use** switches
the connected Objects/ECS world through the existing checked operation. Use the
root graph for renderer wiring and **Project Settings** for prepared variants.

For each compatible pass in the connected Vulkan graph, the catalog shows its
current package version or inline HLSL. **Open pass** selects that exact node.
Use **Post effect package** in its node inspector (**Selected node** in a narrow
graph pane). The catalog checks discovered package inputs and reports the reason
for rejection. Shader preparation is part of the selection itself. Use
**Refresh** after adding or changing package files under `assets/gpu/passes`.

Select a model object in **Hierarchy** to see its current pose provider and the
installed providers' compatibility with that model. **Open Inspector → Animation**
opens the ordinary Inspector for the same object. Use **Animation → Solver**
there, including **Off** for the rest pose. Provider-specific settings remain in
the mesh when switching providers. Stop Play before an effect or pose change.

Changes use the existing Full source checks and authored selection. Save and
reopen the project to see the retained choice. Build-time and singleton
capabilities remain discoverable under **Capabilities** and use their existing
configuration routes.

## Navigation and limits

The detail offers only existing tool categories from source metadata, resolving
them against the current project. Graph actions name the exact root/nested scope
and node; renderer actions open its actual internal graph. Equal local pass IDs
in alternative renderers remain separate targets. A missing pass can lead to the
active Vulkan graph for placement; missing renderer/source/schedule evidence is
explained rather than creating a replacement.

HLSL actions select the assigned shader source ID. Gameplay Systems, Project Settings,
Inspector and registered module tools use their existing availability and editing
rules. Inspector navigation explicitly requires selecting a scene object; it does
not guess a component instance. Native-source-only capabilities explain the need
to edit the implementation package and rebuild; no fake live toggle is offered.
Disabled actions explain missing targets or permissions. Applying/discarding a
Project File draft remains necessary before navigating from the overview.

Navigation is deferred until the dock's pane-memory swaps finish. It reuses/opens
the target area, then updates that area's own scope, selection or source. It does
not replace the Overview pane or alter authored data/history. A vanished target
is rechecked before navigation and leaves the document and layout intact.

Inventory construction is lazy and cached, with no renderer/system/service/tool
factory or callback execution. Author changes/history invalidate the cache; a
150 ms quiet period avoids repeatedly inspecting the entire configuration during
a continuous edit, and the pane marks pending refresh. **Refresh** updates it
immediately. Project adoption clears the previous inventory and queued navigation.
The game/path, rights and action validation use current data; the configuration
basis is refreshed with the inventory. No per-frame project JSON
serialization or capability inventory rebuild is added. Group, search and selection are
transient per-area UI state, not new project fields.

Existing graphs and tools still own validation and edits. The catalog does not
establish live renderer readiness or performance.

<a id="stage2-verification"></a>

## Stage-2 verification — 13 November 2026

Tasks 2.1–2.5 are implemented in the existing checkout at base HEAD
`120910656383e2579c87de1fd2d7119ee1c91ba5`. The recovered regressions use source04
`f4441deb7d482934d0f95ea8e5e9d766c8fc78d2d315fd2957f3b7a943366afc`.
Current code is source05 `41e4f457c5e498ac037cdf669c2f716ee359f68f37f9f99c45996a242a504218`:
its only subsequent code change clarifies the game-specific group caption; the
seven Overview tests, formatting, Clippy, normal build, native capture and Linux
compile were repeated. Final documentation rebinding and the independent conclusion are retained in
`outputs/reviews/editor-overview-stage2-20261113/`. The independent report governs
the exact final source snapshot. Existing stage-1/prior work and authored data are
preserved. No commit, publication or later stage is part of this delivery.

The table preserves its original source-bound observations. Rust graph navigation in that snapshot belonged to the retired Custom editor and is not a current tool or acceptance check. Current native source changes use [native game code](native-game.md); HLSL and ordinary graph navigation remain separate capabilities.

| Check | Actual result and scope |
| --- | --- |
| Historical Windows Overview snapshot | 7 passed, including actual egui clicks, a real multi-pane `Editor.draw` graph/Rust navigation route, exact nested scope/source targets, repeat reuse, fresh/saved layouts, cache/history/project refresh, unknown evidence and Full/Team/missing-source/draft guards. |
| Historical Rust navigation | Changing source clears the previous code-node selection/pending state; repeating navigation to the same source preserves its selection. Authored data stays unchanged. |
| Broad ordinary Editor run | Initially 243 passed, 20 failed, 6 ignored. Old checkout-root fixtures hit the stale Full inventory; the frozen-template assertion followed its locked inheritance branch. This remains a failed run, not a clean full-suite result. |
| Recovered scenarios | All 20 original failures passed together on source04 from a normally checked isolated Full fixture as working directory, using existing tools. Three stale FXAA/SSAO test captions were updated to the existing friendly descriptors; add/wire/render/history assertions remain. An intermediate missing-caption panic caused a texture-output destructor panic during unwinding; it was not a demonstrated GPU-driver fault. Original failures/logs are retained. |
| Static checks and normal build | Formatting and strict Windows workspace/all-target/all-feature Clippy pass; normal `module-engine-editor` build passes. Current EXE SHA-256: `80dd1a8a58ed26be35130c8f6796ece0ad5a5800fe93f065459b79b48ccbe40e`. |
| Native Windows UI | `native04/native-ui.png` captures the actual current EXE at 1580×940, checked Full sources, pinned ownership groups, selected renderer and real graph actions. Actual GUI is WGPU/DX12 on Windows; it exits naturally. Fixture JSON/source hashes are unchanged. No Computer Use session was opened. |
| Diagnostic wrapper | 11 Python tests pass after adding the `overview` capture view; existing views remain supported. |
| Linux compile | Existing Ubuntu/WSL Rust/Cargo 1.99.0 `cargo check --offline --locked --target x86_64-unknown-linux-gnu -p module-engine-editor --all-targets` passes. No tools were installed. This is compilation, not Linux UI/GPU/hardware acceptance. |
| Documentation/preservation | English/Russian contracts, plan, workflow, architecture, indexes and status are aligned; local links/anchors and the complete tracked/untracked source snapshot are checked. The final report records exact results and unchanged code inputs for the documentation-only closure. |

This is stage-2 discovery/navigation acceptance. The six ignored native tests were
not credited; the broad run plus targeted recovery are separate runs and sources.
There is no new complete workspace/package, clean-machine, FPS/cold-start or
hardware-Linux certification. Tests use owned verification packages; the old
working checkout's package manifest, personal layouts and authored JSON are not
resealed or replaced to make checks pass. Normal render execution, exported game
performance and future render controls retain their previous contracts.
