<a id="профили-engine-совместимость-и-самостоятельный-player"></a>

# Engine profiles, compatibility and a standalone Player

[English](engine-profiles.md) | [Русский](ru/engine-profiles.md) | [Documentation](README.md)

An Engine profile defines the published configuration and available module library.
A format 4 project saves the profile itself and exact contract versions in `engine_lock`:
module implementations, component-schema owners and structure, system
state schemas and the native SDK data/API identity. `module_versions` remains the sole map
of module versions.

In Full, [Saved pins](engine-overview.md#saved-pins) compares these records
with the last document opened or saved successfully in the session.

A module's availability in a profile does not enable it automatically. Activity is determined
by connected nodes, settings and the system schedule. Inactive pins are preserved
as an archive; they do not by themselves require enabling the module in the native Player build.
Inspector uses active component contracts.

An explicit world replacement in Full saves `engine_profile.bindings.world_store`
with contract `world.store@1`. The connected world node chooses the implementation,
and `module_versions` pins its exact version. The profile and lock fingerprints
cover the binding. Scene, Play and Player use the connected selection. A conflicting
headless world request fails. An older reader rejects the new field on Open. A
project without the field keeps its previous format and pins on a no-op Open/Save.

<a id="новый-проект-и-смена-контрактов"></a>

## New project and contract changes

In **File → New Project**, select **Inherit current Engine** or, in Full,
**Choose Neutral Engine**, **Choose ARPG Engine** or **Choose Puzzle Engine**.
Then select **Empty scene**, **Two arenas example** or **Crate puzzle example**.
The template contents must be compatible with the selected profile.

In Full, a new Empty uses the profile's saved schedule; stock profiles
publish an empty schedule without ARPG. Inheritance preserves the current Engine
graph and its settings. Team preserves the pinned native Engine schedule and permits only the supplied Project data. It neither creates nor compiles a Rust `update` node.
If pinned systems require a particular scene, an incompatible template
is rejected before the project is created. For example, Team with Puzzle Engine does not create
an empty scene without the required board/pawn/crate.

Ordinary Open, Save, Play and export validate contracts and do not update them silently.
In Full, **Tools → Publish Engine profile / update contracts** explicitly accepts
the installed active contracts and creates a new profile version in the working document.
**Save Project** saves this change. Local edits to the Full graph and settings
are allowed within available modules and pinned contracts. In Team, the Engine
architecture is frozen by the delivery. These are authoring rules, not isolation of untrusted code.

<a id="two-games"></a>

**Checking two inherited projects.** Give A and B separate project folders
and [separate test profiles](g1-game.md#progress-and-service-errors). The test
`inherited_games_keep_separate_scenes_progress_and_render_choices_across_rollback`
creates two Crate Garden projects in Full. It wins in A and leaves a move in
progress in B. It changes B's tone mapping from ACES to Reinhard, reopens each
project and restores B using the accepted file generation. It checks a rejected
variant, a busy writer and a stale rollback. It compares engine pins, selected
features, authored bytes, asset hashes, render commands and resumed gameplay.
On Windows a reader also blocks replacement of B's project file while a scene
and the tone mapping are changing. The test verifies the previous files and both
saved games before it retries the rendering change. It rebuilds a headless host
on each visit.

**Checking fresh exports.** In [Linux Release CI](ci.md), Full uses the G1 preset
to create two projects with the same Engine lock. It exports both games before
the change, with Reinhard in B and after restoring B. Each export gets a new
folder and the same prebuilt Player. The test changes only B's temporary JSON
fixture. The editor test above exercises the save transaction.

The exported executables load distinct profiles through Continue. A keeps its
one-move win and B keeps a game in progress. To test the image independently
of these saves, a small consumer of the Player library opens each sealed package
with services off. It plays the first move east and renders tick 3 at 960×540
on software Vulkan. The test requires visible geometry and stable geometry counts,
game view and assets. Only the edited B must have different render commands
and RGB values. Rollback must restore the original RGBA frame exactly.
The comparison applies to this fixed input and device within one run.
It does not measure window presentation or require identical pixels across drivers.

<a id="миграция-существующего-проекта"></a>

## Migrating an existing project

Formats 1–3 cannot be opened with an automatic update. Create a separate copy,
explicitly specifying the target profile `neutral`, `arpg` or `puzzle`:
Commands are shown for the repository root; in a Team delivery, the EXE is at its root.

```powershell
.\outputs\ModuleEngine.exe --migrate-copy .\game-project.json projects/migrated-arpg/project.json arpg
```

Migration compares known source contracts against the shipped snapshot of target
contracts, checks resources and validates the selected native composition before publication. Nonempty legacy Custom sources or retired Rust node IDs reject the copy without altering the original.
The source file is not overwritten. The command prints a report with a hash of the source bytes
and a list of changes; save it with the project history.

The destination must be a distinct project file. On a case-sensitive Linux
filesystem, `project.json` and `PROJECT.json` can be separate source/copy names;
Windows retains case-insensitive path comparison. A true source alias or an
occupied destination is still rejected by path/publication checks. Migration
preserves the original JSON, Engine binding and resource bytes.

Unknown fields of typed records are preserved in `legacy_archive`, and unknown
inactive component JSON in authored data. An unknown active contract
or invalid known field rejects migration. The adapter supports known
first-party versions, not arbitrary third-party plugin formats. For
formats 1–3, it uses a common set of known fields, without a separate table
of the version in which each field appeared.

For the known old `boss` contract, migration preserves the previous behavior:
a missing `victory_on_death` becomes explicit `true`, while an authored `false`
is preserved. In the new reusable ARPG, the default is `false`;
the project selects the victory condition. Unknown inactive versions are not interpreted.

<a id="экспорт-windows-player"></a>

## Windows Player export

Use **File → Export → Windows Player…** or the command:

```powershell
.\outputs\ModuleEngine.exe --export-game projects/migrated-arpg/project.json .\outputs\my-game
.\outputs\my-game\Player.exe
```

The destination must be a new or empty folder. Full separately builds
`module-engine-player` with the required native features. Stock Puzzle uses
`ui,puzzle,vulkan`, and Two Arenas uses `ui,arpg,vulkan,audio`. Owners of
active native component schemas are also considered, even without an ARPG/Puzzle schedule. The editor
exe is not used as Player. Team takes a verified prebuilt variant; when
`game.audio` is pinned, the delivery contains variants with and without audio so
allowed changes to sound cues do not require Engine sources.

`player.json` v2 pins the exact native feature set, SDK data/API identifier
and hashes of resources, `spirv.json`, SPIR-V and `Player.exe`. Export validates the copied
Player and performs a trial run with rendering before publishing the folder. Running
the finished game requires no Rust/Cargo, DXC, SDK or source checkout; graphics
mode requires a compatible GPU driver.

```powershell
.\outputs\my-game\Player.exe --verify-package .\outputs\my-game .\outputs\player-check
.\outputs\my-game\Player.exe --headless-check .\outputs\my-game .\outputs\headless-check
```

`--verify-package` checks the package, execution and rendering. `--headless-check` executes
the world without creating a GPU or native audio. Choose a report folder separate from the package.
The Player library with default settings does not depend on UI, Vulkan, ARPG or audio.

Native export keeps resources required by active schemas and selected services. Native source dependencies must be declared; arbitrary dynamically computed file paths are not discovered by analyzing Rust. Without an audio-service request, audio is not created and cue files are not added. A dependency is absent from a build only when its Cargo features/dependency graph prove it; a hidden panel, inactive pin or unscheduled system is insufficient.

<a id="custom-sdk-и-фоновые-задачи"></a>

<a id="custom-sdk-and-background-tasks"></a>

## Native SDK and background tasks

The current native SDK data/API identity is `module-engine-data-api/v5`. Removing the old source-backed runtime APIs is a breaking SDK change: stale v4 source consumers require an explicit SDK update and rebuild. Exact SDK source/package and schema pins remain independent checks. The fingerprint does not promise a stable Rust binary ABI. Existing issued packages and historical fixtures retain their recorded identities; opening them does not silently repin. See [native game code](native-game.md).

A clean native Engine profile published with an empty legacy `custom_sources` map may retain its original identity: validation proves the exact old fingerprint with only that empty-map framing reconstructed. Serialization omits the map, and a subsequent reload verifies the same identity. Nonempty source text is always refused. Any actual blueprint change still requires explicit publication and a new fingerprint.

Cancellation of stale preparation or compilation is requested without waiting in the UI.
Background owners finish and release processes and their temporary files
outside the window loop. Therefore, after the window closes, the process may still wait for
cancellable work or a GPU task and cleanup to finish; this wait does not block a running UI.
Cancellation does not guarantee an immediate stop of an operation with no cancellation point.

Manual cleanup of old reproducible artifacts is described in
[artifact-maintenance.md](artifact-maintenance.md). It does not run during ordinary
project opening or saving; inspect the dry run first.
