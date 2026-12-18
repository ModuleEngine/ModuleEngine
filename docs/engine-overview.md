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

The header shows the current game name and project path, pending author edits,
the retained profile's ID/version as the **configuration basis**, the renderer
connected to the unique root viewport and the installed package/editing rights.
The working configuration is the current project's Engine graph and exposure;
local Full edits can differ from the published basis. An absent or invalid profile
is reported as unknown rather than inferred from a crate or game name. No unique
viewport/connection means no unique connected renderer, not an assumed default.

The pinned **Technical / Gameplay / Game project** selectors keep the ownership
groups visible without scrolling through render passes; **Unknown owner** appears
when needed. Their counts include installed/unselected capabilities, not only
participating ones. Search uses label, ID and purpose within the selected group.
The participating renderer appears first in its group. Ownership is source-owned:

- Technical engine subsystems.
- Reusable gameplay packages.
- Game-specific rules and tools.
- Ownership not described, when metadata is absent.

An installed optional package can be listed without participating in this game.
This includes concrete rules/tools from other installed example games: project
ownership identifies game-specific code, while participation identifies its use here.
The initially selected capability is the connected renderer where its description
exists. The detail shows purpose, implementation package, kind, declared contract
version, dependencies and component contracts. Host activation alternatives remain
“any of”; static component consumption is not dynamic per-instance Custom data.

Installed, available and participating are separate evidence-backed states.
Unknown is preserved. Participation describes authored configuration or declared
usage/request relationships, **not execution, compilation or readiness**. For
example, an installed audio implementation does not certify an output device,
and a participating helper library is not an executable graph node.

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

In checked Full, select a module contract in **Engine Overview → Capabilities**.
Its **Engine library** section offers **Prepare removal** or **Prepare addition**,
then **Apply composition** and **Cancel composition**. Preparation changes no
authored document, file or history. Apply changes the offered module library in
this project's existing Engine profile and its exact lock as one Undo step;
**Save Project** remains the explicit file publication operation. This does not
uninstall native code, change installed Cargo features or build a minimal Player.

Removal refuses a scheduled/connected consumer, an active declared dependency,
an Engine default-schedule consumer or unknown inspection evidence. The diagnostic
names the actual scheduled node and stage where available, and reports related
service requests from the same callbacks as the read-only map. An explicitly
included feature can be inactivated; its property values move through the existing
inactive-property archive. Unrelated JSON, cue references, schema/state pins and
the SDK identity are retained. Re-adding a contract offers it without activating
it or recreating an authored request. Engine Exposure refuses to enable a feature
that is excluded from this library before changing its values or history; add the
contract to the library explicitly first.

For audio, an installed **Audio playback service** is distinct from the
**ARPG sound events** module and the authored request. **Edit service request in
Gameplay Systems** opens the existing schedule tool. Select the actual audio
system node, **Delete selected node**, then **Apply graph draft** to remove that
request explicitly; cue resources remain authored. Return to **ARPG sound events**
in Overview to prepare removal from the Engine library. The two accepted changes
have separate Undo steps. Removing the native service or its linked library is
not exposed as a live toggle.

Stop Play and apply or explicitly discard authoring drafts before composition
changes, including hidden material drafts. A candidate belongs to its document
instance, revision and path; edits, Undo or Save As require fresh preparation.
Adopting another document clears it. Switching capability cards neither applies nor
retargets a change; its actions and refusal stay with the original module. A failed
preparation replaces no old candidate,
and Cancel changes no document. Apply rechecks Full/source rights, profile/lock,
resources and authoring validity before publication. Team retains the read-only
usage map and cannot gain Engine editing through this route.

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

Rust/HLSL actions select the assigned source ID. Gameplay Systems, Project Settings,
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

| Check | Actual result and scope |
| --- | --- |
| Current Windows Overview tests | 7 passed, including actual egui clicks, a real multi-pane `Editor.draw` graph/Rust navigation route, exact nested scope/source targets, repeat reuse, fresh/saved layouts, cache/history/project refresh, unknown evidence and Full/Team/missing-source/draft guards. |
| Rust navigation consistency | Changing source clears the previous code-node selection/pending state; repeating navigation to the same source preserves its selection. Authored data stays unchanged. |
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
