# Native modules and Editor extensions

[English](editor-extensions.md) | [Русский](ru/editor-extensions.md) | [Documentation](README.md)

<a id="r41-editor-extensions"></a>

## Game-owned editor extensions

[R4.1](product-roadmap.md#rebuild-r4) defines the registration contract. R4.2
moves the existing game-specific adapters to their owning packages. R4.3
selects which game packages are linked into each Editor build.

### Installation and activity

Game packages own their rules, schemas, presentation and authoring callbacks,
verification fixtures and assertions. An example project also owns its
content and tuning.

Editor and Player use the application layer's `InstallContext` to route the
selected source adapters to the existing registries. ARPG, Puzzle, G1 and
Rapier contribute to `SystemRegistry`. Vulkan contributes to `ModuleRegistry`
with the application's resource root. Audio and JSON persistence contribute
factories to `HostServiceRegistry`. The application supplies the persistence
root. Registration runs without opening a device or creating a save directory.
The native feature catalog uses the same wiring. System, renderer and
presentation IDs come from the adapters' runtime registrations, and service
IDs come from their owning package.

Stock package wiring is declared in [native-packages.json](../scripts/native-packages.json).
A game row selects its runtime, presentation and Editor authoring adapters,
including any separate example and compile-selected libraries. A row also
declares participation in the default Editor build and any verification feature.
Run `python scripts/ci_native_packages.py` after editing the declarations. It
updates the marked Cargo feature and dependency sections and the Rust assembly
tables. CI checks the generated sections. Cargo uses the checked-in files when
building Editor and Player.

Core's `ModuleManifest` describes a module's exact version, owner, ABI,
provided and required contracts, and source metadata for schemas, tools and
delivery. A `ContractRef` pairs a `ContractId` with an exact major. Post-effect
packages and the pose, physics, service and gameplay adapters form this
metadata in their existing load or installation paths. A slot and the module
that provides it have separate versions. The declarations are installation
metadata. Authored graphs, component schemas and engine-lock pins still use
their existing formats.

Editor Game and standalone Player use the same game-owned entries in
`UiRegistry`, validated against the installed runtime catalog. Editor
composition selects its own authoring adapters for `AuthoringRegistry` and
owns the verification entry points. The [pose registry](content.md#gltf-animation)
continues to select glTF and Bone sway independently of the game packages.

Registration types and callbacks used by both applications belong to a
game-independent contract layer using egui and Core data. The game `ui`
features and the two shells depend on that layer. Core and GameHost keep their
UI-free runtime contracts.
The generic Editor and Player dispatchers resolve registry keys independently
of the selected game's crate, title, and content directory. Registration
happens during application assembly, before callbacks run. Validate each
registration against its installed owner and reject duplicate keys without
replacing existing entries. IDs remain stable across builds and independent of
display labels. Existing personal layouts retain their pane identities.

Installation makes an entry available for selection. Authoring checks the
canonical `CompositionContext::activity` for the current document and the
current Full/Team permissions. A consumed schema can bring its owner into
authoring activity. A Play presentation is selected by the scheduled
activation modules of its runtime `GameContribution`. The shared Host permits
zero or one primary control presentation. Selection preserves the authored
execution order.

### What the package registers

| Entry | Key and owner | Callback and application boundary |
| --- | --- | --- |
| Panel or tool | Stable pane ID, installed module ID, display metadata and Project or Full Engine scope | Read the authored document and composition. A tool can keep a local draft and return a candidate using the `ModuleToolContext` and `ModuleToolResponse` contract. Editor owns docking, draft acknowledgement and publication. |
| Inspector | Exact component ID, owning module and schema version | Read the selected authored object and its effective component fields, with the authored values and their origin available separately. Propose edits to that component on the selected stable object ID. Editor uses the schema-generated Inspector when there is no matching adapter. |
| Verification scenario | Stable scenario ID, installed owner, required features/profile and inputs | Run only on explicit request in the verification host. The game supplies the fixture, actions and assertions. The runner checks eligibility, invokes the scenario with isolated inputs and a separate output directory, and reports the result or why the scenario is unavailable. |
| Play hooks | Active `GameContribution.id` and optional presentation callbacks | Read accepted session snapshots and app-provided UI status. Supply input, HUD, controls and optional aim or capture callbacks through the shared presentation contract. Return `GameInput` and any permitted application intent via `GameUiResponse`. Optional enter/leave hooks manage session-local presentation state. |

Personal layouts save a stable string for each panel. The built-in registry uses
`builtin.<name>`; source contributions register a unique `module.<name>` ID
independent of the displayed label. New extensions should qualify the name by
their package or module. Existing layouts still accept the old built-in names
and numeric extension entries (for example, `{"Extension":110}` is
`module.110`). Opening a layout preserves area IDs, split positions and unavailable
panels. The next normal save writes string IDs in standard, named and detached
layouts. Layout files saved with string IDs require an Editor that reads this format.

Panels and inspectors submit drafts or edit proposals through Editor's normal
validation and history. Edition, active owner and compatible schema must
still match when an edit is applied. The Editor checks exact owner/schema/SDK
pins, sources, asset references, and Project policy. Apply requires Stop.
Rejected proposals and Cancel preserve the accepted authored data. A no-op
Apply adds no history or local prefab override. The normal component edit
path preserves unknown JSON, nulls, exact keys and unrelated owners' data.

Play UI is dispatched against the accepted session. A successful Play start
enters the presentation once. Pause and Resume keep that session. Restart and
scene transitions are reflected in the next accepted snapshot. Stop leaves
the presentation once and releases its session-local state. Failed, cancelled
and superseded preparations never enter Play. The application routes input
through the existing focus and worker rules and owns session and window
controls. Editor sets `can_close_application` to false. Player honors close
requests according to the window capabilities it supplies. Game logic and
transactional tick hooks remain in the runtime installer.

### Omission and export

A composition built without a game leaves its registrations absent. A neutral
or compatible project still has the generic scene tools and schema-driven
Inspector. A persisted pane that lacks its registration is unavailable for
that build. Play with no presentation adapter retains the generic controls,
including Restart. Headless execution uses the runtime contracts alone.

A missing required owner or service or a mismatch in a pinned version fails
validation for the operation that needs the contract. Inactive opaque data
stays in the authored document. Full and Team retain their normal source and
policy checks. Player feature selection resolves required owners (including
active schema owners), presentations and requested services through the
native feature catalog. Full builds the selected set and Team uses a verified
prebuilt variant for that set.

### Verification routes for the split

Use the existing scenarios as reference routes and preserve their CLI entry
points when moving their implementations. For each run, record the fixture
and output path, source or artifact identity, enabled features and result.

| Package | Checks |
| --- | --- |
| G1 / Crate Garden | `g1.rules` owns the registered level palette. Exercise Apply, Undo/Redo and save/reopen under Full and Team. `g1.presentation` provides status-aware controls and menus in Game and Player. `--g1-check` exercises the campaign and its saves. |
| Puzzle | The generic Inspector edits active puzzle schemas. `puzzle.presentation` provides input and HUD. `--puzzle-check` exercises authoring, save/reopen and both world routes. A separately selected Puzzle Player covers delivery without ARPG. |
| ARPG / Two Arenas | ARPG owns mechanics, schemas and `arpg.presentation`, including projected aim, HUD and capture input. Two Arenas owns its content and encounter tuning. The Editor's `--game-check` provides the game-specific progression and defeat scenarios. |
| Neutral and Player | The minimal Player CI build checks the dependency graph with `--no-default-features`. For the Editor split, check the normal/build dependency graphs of the generic Editor and a composed build with an omitted game. In that build, open a neutral project with the usual tools, check that the omitted entries are unavailable, and verify that a project requiring the missing contracts is rejected without changing its data. |

The Editor Cargo profile is independent of the Full/Team distribution and the project's selected Engine profile. Build with `cargo build --locked -p module-engine-editor` for `full`. For the other profiles, add `--no-default-features --features <profile>`.

| Cargo profile | Installed project capabilities | Stock games |
| --- | --- | --- |
| `full` (default) | Vulkan renderer, audio, preferences storage, Rapier physics, glTF and Bone sway pose solvers, texture baking | ARPG, Puzzle, G1 |
| `light` | Vulkan renderer, preferences storage and texture baking for Vulkan Player export | None |
| `authoring-min` | Core authoring and the CPU scene renderer | None |

All profiles use the shared native Vulkan window presenter. The `vulkan` feature installs the project's Vulkan renderer and its passes. The presenter still needs a compatible Vulkan device when the project uses the CPU renderer. Without `texture-bake`, Editor validates and saves source materials and reports a missing capability if the selected renderer requires baked textures for Player export.

The capabilities can be selected individually using `vulkan`, `audio`, `persistence`, `physics`, `animation` and `texture-bake`. Existing `rapier-physics` selections remain valid. The `desktop` feature groups all previous game-free Editor capabilities. Select `--no-default-features --features desktop,g1` to keep these capabilities and add only Crate Garden. CI builds the profiles, audits their normal and build dependency graphs and checks their installed catalogs.

[Editor composition](../crates/editor-composition/src/lib.rs) installs templates and tools in the [authoring registry](../crates/game-ui/src/authoring.rs). File lists the registered templates, and Editor validates and publishes them.

For a stock game, declare its manifest and installation entry points for runtime, presentation and authoring in the owning packages. Add the game row to [`scripts/native-packages.json`](../scripts/native-packages.json) and run `python scripts/ci_native_packages.py`. The generator updates marked `Cargo.toml` regions in Editor, Editor Composition and Player, plus the Rust tables in `editor-composition/src/lib.rs` and `player/src/install.rs`. CI runs the generator with `--check`. When dependencies change, let Cargo update `Cargo.lock` through its normal workflow.

For a game already in the catalog, `cargo build --locked -p module-engine-editor --no-default-features --features desktop,module-engine-editor-composition/g1` selects the dependency feature directly. Substitute the feature name after `module-engine-editor-composition/` for another registered game. The stock `--features desktop,g1` recipe uses the generated Editor feature. Export uses the same catalog and native metadata to select Player.

Both shells use the [presentation dispatcher](../crates/player/src/presentations.rs). G1 and Puzzle supply verification logic, and Two Arenas owns the ARPG progression scenario. The existing Editor CLI commands supply application services and validated inputs.

<a id="authoring-and-package-data"></a>

## Authoring and package data

EngineConfiguration defines active feature modules, exposed ranges, and ready-made rendering variants. ProjectConfiguration stores permitted values/conditions. Legacy PropertySchema filters fields by the actual participation of an active module/component. In Game / Scene, component schemas are registered separately from the systems that consume them. Membership is computed from the selected composition, including explicitly declared Custom `params.components`; the connected renderer activates mesh/material. Fields, defaults, constraints, and references come from the shared schema rather than an arbitrary prefab. Inactive authored values remain in the author's document; the runtime and newly stripped Team/Player data do not receive them.

Full Engine requires a complete compatible native source manifest. Team is always Project-only: its blueprint pins the architecture, game ExecutionGraph, bindings/source IDs, shaders, and versions; scenes, active prefabs, and permitted gameplay Rust remain game data. Modified Full sources remain editable. Team's `.sdk` is required for compiled Custom; the package tools/assets root is separate from the SDK source root. Standalone Player has ready-made workers and `.spirv` and does not require SDK/Rust/DXC. These are delivery policies, not a sandbox for arbitrary native/Rust code.

ARPG, Puzzle and Crate Garden declare their native feature, host contribution and system roles in source manifests. The assembly derives the native feature inventory from these declarations. Template hooks resolve the actual node bound to each role in the schedule. Authored module and instance IDs, their order and saved pins are preserved.

The installed module declares how authored Rust or HLSL sources participate in delivery. Renderer adapters declare Player shader cache, texture baking and Team tools separately. Full uses a required source inventory generated from workspace Cargo metadata. The same inventory supplies the Core sources for the Team SDK.

Personal Engine/Project dock layouts are stored outside the game. The initial Game layout is created only when no saved personal layout exists; an existing layout is retained. Game/Scene can be selected manually from its window list. Legacy Preview areas have independent cameras/selections while sharing a Runtime step. The game scene viewport displays a separate Play copy. Pause preserves the runtime; Stop destroys it and restores authored data. The execution graph is edited in a local draft; Apply requires Stop and validates the entire candidate. Its canvas coordinates are stored separately in `.user/full/game-systems-positions.json`.
