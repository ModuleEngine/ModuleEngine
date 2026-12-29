<a id="архитектура-04"></a>
<a id="architecture-04"></a>

# Architecture

[English](architecture.md) | [Русский](ru/architecture.md) | [Documentation](README.md)

The [approved 1.0 target](decisions.md#native-sdk-10) records the future external-game/SDK boundaries separately from the implemented architecture below. Delivery status and owner acceptance belong to the [single roadmap](product-roadmap.md#transition-10).

The project stores its architecture, authored scenes, and source code in editable JSON. `ModuleRegistry` describes root world/render modules; `SystemRegistry` installs executable gameplay subsystems. Neutral snapshots and scene updates separate world storage from rendering. Owned commands and state separate Rust Custom from specific storage implementations and Vulkan.

[Modularity today](modularity.md) describes the available installation and replacement routes.

Technical engine capability, reusable gameplay and concrete game rules have
different owners. Combat, health, equipment and victory remain gameplay even
when reusable or registered through shared infrastructure. The accepted
[composition/editor direction](engine-composition-direction.md) clarifies this
boundary and graph roles. Current scope is one configurable engine with multiple
game projects; independent Engine management is deferred.
[Engine Overview](engine-overview.md) reads the capability inventory and navigates
to existing tools.

<a id="пакеты-и-границы"></a>

## Packages and boundaries

| Package | Purpose |
| --- | --- |
| module-engine-core | GraphDocument, registries, Object/ECS, WorldObject/commands, SceneSnapshot/Material, authored scenes and prefabs, SystemExecutor, and GameSession. Does not depend on Vulkan, UI, image import, or rustc. |
| module-engine-content | glTF/GLB geometry, skins and clips, PNG/JPEG, decoded cache, materials, and asset dependencies of the selected project. |
| module-engine-vulkan | Raster/compute GPU graph, resource contracts, HLSL/DXC and SPIR-V validation, actual textured Forward/Deferred passes. |
| module-engine-custom | Partial visual representations of Rust, source-span edits, and preservation of opaque text. |
| module-engine-script | Rust worker compilation, persistent process, bounded JSON-lines IPC, and explicitly declared state with validate/commit/reject. |
| module-engine-project | Document history, checkpoints, diff/merge, migration, asset manifests, and dependency export. |
| module-engine-game-kit | Independently selected pure grid, history, campaign and action features. No Core, window, renderer or game dependency; consumers own their rules and payload validation. |
| module-engine-host | Shared GameHost/GameWorker, content, Custom, renderer and explicitly requested services; independent of Editor and game packages. |
| module-engine-host-services | Optional owned audio and versioned persistence services. The application chooses the writable state root; games own opaque save payloads. |
| module-engine-player | Separate feature-selected native game application, UI contribution dispatch and composition-root native package metadata. No production dependency on Editor. |
| module-engine-editor | Native egui/eframe UI, scene/execution editor and Full/Team policy; uses shared Host and Player presentation contracts. Registered immutable tools propose validated authored edits. |

The [G1 module plan](g1-modular-plan.md) distinguishes helper-library features,
registered executable systems, optional native services and source-installed UI/tools.
They are different extension contracts, not interchangeable graph nodes. Native
export resolves required owner/presentation/service metadata through a shared
catalog; generic export does not identify games by their presentation names.

<a id="r41-editor-extensions"></a>
<a id="game-owned-editor-extensions"></a>
<a id="installation-and-activity"></a>
<a id="what-the-package-registers"></a>
<a id="omission-and-export"></a>
<a id="verification-routes-for-the-split"></a>

See [installation and verification of Editor extensions](editor-extensions.md#r41-editor-extensions).

<a id="implementation-slots"></a>

## Implementation slots

The saved connection selects an installed world or renderer. An explicit world
replacement records a `world.store@1` binding in the Engine profile and pins
the implementation.
A model selects its installed `animation.pose@1` provider in the scene, and the
authored schedule selects the physics step. The composition binds `jobs@1`
and supplies the service factories that Host resolves from project requests.
Contract majors and ABIs govern compatibility, while implementation versions and
schema pins identify the exact saved dependencies. See [module registration](editor-extensions.md#installation-and-activity)
and [Engine profile locks](engine-profiles.md).

A versioned HLSL folder can supply a compatible `render.post_effect@1` pass.
Native providers use static registration and must be built into the application
before selection. General third-party native package building and dynamic
binary loading remain deferred. See [Adding a module](extending.md) for the
supported routes.

<a id="два-маршрута-исполнения"></a>

## Two execution paths

Editor opens projects with a `game` section containing scenes and the system schedule. Even an empty project has an initial scene. Play, `--check` and `--render` use GameHost. Opening a graph without a game reports an error and leaves the source untouched. There is no automatic conversion of these graphs.

Internal blueprints and decoder fixtures may contain only a graph. `Runtime` supports Engine graph previews, reference checks and object tools. The preview runs no simulation of its own. Scalar and graph command checks are available in verification builds.

Core selects the connected viewport, renderer, scene source and supported script
node shapes through roles on installed module descriptors. Registered roles also
decide whether a connected renderer needs the extended render component schemas.
Saved graphs and exact locks still identify their modules by stable IDs and versions.
Module roles are installation metadata and do not enter serialized locks.

The game path uses `GraphDocument.game`: GameProject, scenes/prefabs, and ExecutionGraph. `SystemRegistry` registers a descriptor together with an `ExecutableSystem` factory. `SystemExecutor` creates instances and executes saved stages/nodes in the specified order. Resource types, required ports, `requires`, and `after` are validated before execution; the executor does not gain a branch for each new module name. `GameSession` owns the Play copy, a fixed 1/60 clock, and the canonical `GameState.world: EcsWorld`. The ECS path has no second provider; Object and explicitly connected third-party providers serve as compatible projections. `module-engine-host` connects the session, content, persistent Custom, a registered `FrameRenderer`, and explicitly requested services. It is shared by the Game / Scene window and Windows Player; the shared crate does not depend on the editor, Vulkan, or gameplay packages.

Game order lives in `game.execution`; it is not inferred from node positions or the legacy Scalar chain. In the new `game-project.json`, scene components define actor speed; the old scalar controller is not its game loop. A shared native-system API does not mean that a universal scheduler already executes all root Graph modules.

The same viewport route can use Vulkan or the installed Software3D renderer. Software3D consumes CPU scene snapshots and immediately returns an
RGBA8 frame. Its fixed internal route exposes no authorable pass graph or native
presentation tickets. The slot tests exercise diagnostic, Scene and Game frames
through GameHost. See the [Software3D contract and checks](modularity.md#software3d-in-the-renderer-slot).
The [shared Host](shared-game-host.md) also runs headless.

Interactive `GameWorker` now has separate simulation and presentation schedules:
fixed 60 Hz gameplay and a 120 Hz render target using genuine interpolated poses
between completed states. Core provides safe renderer-neutral pose interpolation.
For the retained ECS path Host keeps current object poses and the changed
endpoints from the preceding tick. Compatibility paths use two raw snapshots.
Both attach content after interpolation. This leaves
authored/state data discrete, requires explicit lifetime/discontinuity boundaries,
and adds about one tick of visual delay. Extra renders never execute gameplay or
Custom. Static sub-tick samples are suppressed. Frame provenance and the actual
camera stay attached to completed pixels. Native evidence is source- and
scope-bound. See the [October presentation evidence](archive/gpu-presentation-20261018.md),
[Host contract](shared-game-host.md) and [worker schedule](game-worker.md#interpolated-presentation).

<a id="мир-и-контент"></a>

## World and content

In the old Runtime, Object stores an actual recursive hierarchy, while ECS uses independent component tables. In the game path, mutable transforms, parents, colors, references, and dynamic components belong to one ECS. Native systems use column queries, and object DTOs are extracted for UI, IPC, and checks; see the [contract and lifetime](ecs-world.md). `from_objects` creates both stores from the resolved authored scene without demo angular velocities. Their commands and snapshots are equivalent for identical data. The renderer receives vertices/UVs, matrices, color, and Material; it does not query ECS or object storage. Matrices are row-major, and vectors are column vectors.

CPU matrix operations use `glam`. The Core adapters preserve row-major matrices for the renderer and SDK. Authored `Transform` separates translation, XYZ Euler radians and scale. The operation order is `T * Rz * Ry * Rx * S`. The editor rejects a world gesture that cannot be represented by its local transform.

ContentLibrary attaches imported primitives by stable object ID. It applies the authored object's transform to imported or sampled geometry and shares TextureImage between snapshots through Arc. Import and export are restricted to the selected project/package root. Stock Vulkan passes consume glTF metallic/roughness materials and the active Surface Material asset override. Indexed Vulkan devices use BC7/BC5 mip chains where supported. The [content contract](content.md) covers import and materials.

The selected [native pose provider](content.md#animation-pose-contract) evaluates the
pose on the CPU. Host and Content resolve the joint palette. Eligible retained
Vulkan paths use it to deform vertices in compute and publish current bounds
and opaque shadow geometry. Renderer-neutral snapshots and compatibility paths
use CPU deformation. See [Vulkan skinning eligibility](gpu-hlsl.md#gpu-skinning).

<a id="авторство-и-сохранённые-данные"></a>

## Authoring and saved data

Engine defines the active modules, exposed settings and render variants. Project
stores authored values. Play uses a separate copy. Full can change architecture
with verified sources. Team uses the pinned composition and limits edits to
permitted Project data and exposed parameters. Export resolves the native features for the saved project.
Full can build the matching Player, and Team uses a verified prebuilt variant.
The standalone Player gets the required assets and compiled workers and shaders
for its selected path. It runs without Editor, SDK or compilers. See [Full, Team
and Player](distribution.md) and [feature selection and package pins](engine-profiles.md#windows-player-export).

<a id="gpu-и-измерения"></a>

## GPU and measurements

The Vulkan graph connects passes through resource contracts. The renderer publishes an RGBA8 image to the window after GPU completion. A rejected frame leaves the previous image visible. [GPU architecture and measurements](gpu-hlsl.md#gpu-architecture) covers admission, resource lifetimes and the separate historical checks.

The R7.2 comparison used an uncapped Windows Release Player with three
50-Fox animation loads. Evidence for sustained 144 FPS and physical scanout
requires separate measurements. See [the comparison
and its source binding](https://github.com/ModuleEngine/ModuleEngine/pull/158).

<a id="кандидаты-состояние-и-отказ"></a>

## Candidates, state, and failure

Rust compiles in the background. A compatible version transfers explicitly declared state; an incompatible one remains a candidate until reset or migration JSON is provided. Legacy Preview and game instances have separate owned state. A persistent worker eliminates process startup on every tick; after a timeout/panic/invalid packet, it restarts with the last accepted JSON. Globals are not a persistence/migration contract and are not portable between versions.

The game executor runs initialize/step for all systems and validates all staged outputs; the host transaction then validates and applies the world command batch, and only then are system commit hooks run. An error invokes rollback in the participating systems and host transaction, restoring world/resources/events/owned state. GameSession retains one ECS between fixed ticks and direct commands. Its [fixed-tick journal](ecs-world.md#lifetime-and-transactions) is applied to canonical storage after all commit hooks succeed. If a compatible external WorldProvider is selected, its instance is retained too; a new instance is created on scene entry, transition, or Restart. The provider must implement validate_commands without side effects and apply_commands atomically. To roll back after publication, the host applies an inverse portable batch; hidden state and external native effects require their own transactional hooks. Writing a file does not automatically become reversible, and rollback failure is reported explicitly. After a scene transition, scene systems are recreated; the persistent player carries components across while using the destination's local transforms/references.

Applying a compatible render graph/HLSL or permitted Project controls preserves the live game. Changing the native ExecutionGraph requires Stop; ordinary native world/renderer/UI source code requires a build. Legacy Runtime separately carries its provider across when world ID/type/parameters match, and clears incompatible renderer controls. These mechanisms should not be confused with saving game progress to disk.

<a id="история-и-объединение"></a>

## History and merging

Undo/redo and checkpoints preserve GraphDocument, including scenes, prefabs, graphs, source code, and parameters. They do not preserve live objects, timers, GPU resources, or Custom runtime state. Restoring a document does not rewind Play.

Merge normalizes ordinary Graph nodes by ID and edges by input. It tracks the authored sequence at each level and requires a choice for the entire graph scope when concurrent ordering changes are incompatible. Scene objects merge by unique ID with whole-record semantics. The result must match an input order and link structure. Parameters of distinct systems can merge on an identical schedule. Ambiguities retain the entire array with base, ours and theirs. The preview keeps the base at each conflict.

More detail: [format](graph-format.md), [module execution](module-execution.md), [scenes](scenes.md), [game editor](editor-game.md), [content](content.md), [Custom state](custom-state.md), [history](history-assets.md).

The precise format 4 contracts, explicit profile publication, migration into a copy, and separate feature-selected Players are described in [Engine profiles](engine-profiles.md). The shared Host does not depend on the editor; Player and the editor install the same source contracts through composition.

Authored scene bodies are hydrated in Core; versioned source IO belongs to
ProjectTools. [Separate scene files](scene-files.md) define project bindings,
accepted disk generations, copy independence, source trash/history and the
embedded Player projection. UI selection never defines runtime ownership.
