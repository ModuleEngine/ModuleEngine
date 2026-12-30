<a id="full-team-и-отдельный-player"></a>

# Full, Team and a separate Player

[English](distribution.md) | [Русский](ru/distribution.md) | [Documentation](README.md)

Full is the engine author's verified source workspace. Team is the game author's
editor delivery with a selected frozen native architecture. Player is a separate
runtime export without editor windows, source SDK or compilers; see [Player](player.md).
Source availability and compiler availability are separate facts.

`.module-engine-package.json` schema 1 records `engine_version`, `profile`, native
source `files`, `module_sources`, `backend_files` and the Team `blueprint_hash`.
File entries are relative paths with SHA-256 baselines. Connected nodes and
explicitly enabled modules determine the required source inventory. There are no
`gameplay_source_ids` or script `sdk_files` permissions in the native contract.

Engine editing requires Full with the complete Cargo/native Rust/HLSL inventory
and matching `workspace.package.version`. Two Cargo/lib files are insufficient.
Modified sources remain available and are reported modified. Missing Rust or DXC
is diagnosed independently of source completeness. Documentation/examples/tools
do not determine `SourceStatus.available`. `--seal-source-project <folder>`
deliberately records a new baseline; export records its own delivery baseline.

The compiled-in original workspace never grants author rights. A marker near the
executable/project or in the current directory selects the delivery. Team takes
priority and rejects `--profile full`. A stray legacy `.sdk` without a package
marker is rejected rather than borrowing the original installation's sources.

Team copies the ready editor and the selected verified native Player variants.
Release Editor uses one codegen unit. On MSVC it links with `/Brepro` and
`/DEBUG:NONE`. The standard Release Player uses the same linker flags to
avoid a fresh link timestamp and debug identifier in each export. Player
builds that request debug information through the Cargo profile keep it.
The Windows `export-reproducibility` profile builds twice in separate target
directories. It compares the exported Player files, including `Player.exe`
and `player.json`, and the Editor executable in each Team package. It also
checks that each sealed Player persists a different menu selection.

## Frozen blueprint

The hash pins the Engine graph, bindings, exposure/ranges/variants, HLSL sources,
module pins and the complete native game execution graph. Positions/labels of
ordinary graph nodes and gameplay `code_layout`/`code_layout_keys` are excluded.
ExecutionGraph has no coordinates: stages, node IDs, modules, parameters, `after`
and bindings remain frozen in Team. Scenes and active templates remain editable.
Project settings/properties are editable within their schemas; native Rust changes
require a separate source build and do not gain permission through Project data.

Core checks ranges, participation and commands. UI/CLI check the blueprint on
load/apply/save. Local detach archives data for Undo/attach, while runtime sees
only active values. Team and Player share working-graph projection: remove
unconnected nodes recursively, preserve nested interface mappings, and keep every
scheduled native system. Connected disabled passes remain available for allowed
switching. Unused HLSL is excluded before resolving includes. Team retains the
declared authoring asset library; Player follows its selected resource closure.

Validate the source before projection. Preserve the published Engine profile,
archived blueprint, enabled modules and exact module/schema/SDK locks. The Team
stamp pins the resulting working graph; New Project → Inherit Current inherits
it and its shader maps without resurrecting archived nodes. Team cannot change
Engine composition.

Backend pins cover the editor, selected Player variants, tool manifests,
DXC/DLL/licenses, GPU assets and recursive literal HLSL includes. Ordinary game
assets follow their own AssetManifest paths/hashes. This is an editing policy,
not a security sandbox or authenticated publisher signature. Trusted native code
runs with the application's normal OS rights.

<a id="team-custom-rust-permission"></a>

## Native code and Team permissions

Team neither compiles project Rust nor asks for a Custom compilation consent.
The former permission command/menu and source-backed runtime are removed.
Legacy executable nodes and nonempty source maps are refused without modifying
the project. Use a separately built [native game](native-game.md) with exact pins.
This does not bypass the frozen Team blueprint or grant source access.

<a id="экспорт-и-sdk"></a>

<a id="export-and-sdk"></a>

## Export and native SDK

Full export contains the native workspace and a new source manifest. Team contains
`ModuleEngine.exe`, `project.json`, the package marker, `toolchain-manifest.json`,
`run.ps1`, selected `players/` variants, GPU/backend files and bundled DXC with
licenses. It copies only these six support files from Full's `scripts/` tree:
`bootstrap.ps1`, `env.ps1`, `python-runtime.ps1`, `python_runtime.py`,
`linux-toolchain.json` and `linux_prerequisites.py`. Delivered copies are verified
against Full's inventory and pinned in `backend_files`. If any support pin exists,
Team opening verifies the complete support set. Existing packages without these
pins retain their previous support checks. Keep the inventory with the package.
CI, queue jobs, benchmarks and engine development prototypes stay in Full.

Team has no Custom `.sdk`, source compiler, worker cache or per-call child runtime.
It exports using matching installed native Player variants. The separate
[external native SDK](external-sdk.md) is an explicit development product with
its own committed source inventory, Cargo project and locks; it is not copied
into an ordinary Player game.

Export is scoped to the selected source/resource root; registered game assets
resolve relative to the opened project. Never write inside copied trees or over
a nonempty destination. Package marker, executable, project and cache paths are
reserved. A failed Team copy can retain its incomplete destination for diagnosis; it
must not replace unrelated content. Player uses its separate staged publication
contract. Only files owned by the operation may be removed.

Full developers can use the bootstrap environment for explicit native builds.
Cargo restore requires the source workspace and locked dependencies. Portable
Rust and the dependency cache are development tools; the bootstrap does not
install MSVC/Windows SDK or a GPU driver and does not promise a complete offline
toolchain. Team launch and Player launch do not restore Cargo dependencies.

## Verification boundary

Verify source completeness, modified/missing files, exact backend pins, frozen
blueprint refusal, relocated Team and the selected Player variant. Inspect
`verify.ps1 -Profile package -Plan` before the relevant queued checks. Native
source/build tests replace script-runtime tests. Final stage acceptance requires
full Windows/Linux CI on the actual final stage version; fast PR checks alone
are not full acceptance. Historical 0.3 Custom/SDK/Restore runs describe only
their original snapshot and do not verify this native-only distribution.
