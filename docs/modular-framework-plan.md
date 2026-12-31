# ModuleEngine modular framework plan, version 4

[English](modular-framework-plan.md) | [Русский](ru/modular-framework-plan.md)

**Document scope.** The [product roadmap](product-roadmap.md#map) owns stage status and acceptance. The technical requirements, accepted decisions and historical estimates below are retained. Estimates and initial observations describe their recorded revision and do not schedule or launch new work. The [index](README.md) lists current contracts.

**Implemented results.** The initial inventory in sections 3–4 is historical. Typed actor and ArpgFrame access, Rapier snapshots with replay, AABB physics and game packages are delivered. MF-1.7 supplies sequential jobs.inline. MF-3.5 reuses identical deformation and buffers, with GPU skinning selected when available. Shared Arc<Mesh> ownership and an inter-frame palette cache need separate evidence. See [modularity](modularity.md), [typed ticks](shared-game-host.md#native-module-data), [physics](physics-rapier.md) and [measurements](bench.md).

**Superseded execution model.** References to script dispatch, worker packaging and worker caches below describe the 2026 inventory. Use [native projects](native-game.md) for current game code and [verification](verification.md) for current test commands.

29 November 2026. Baseline: `main` at `f14470f`, after R5/R6 and PR #85. The original plan proposed changes. It included no implementation or pull request.

Version 4 retains the inventory, delivery decisions and engineering tasks from version 3. It changes their order. Acceptance of the first two milestones takes place in the editor and a separate Player. Sections 7.2 and 7.3 give the acceptance procedures. [Post-effect walkthrough](#accept-post-effect) · [Two-solver walkthrough](#accept-animation). Section 3 describes the baseline snapshot. Section 10 records how much of it the original authors read.

## 1. Modularity goal

The design goal is to make replacing a supported component or solver as straightforward as adding an asset, while preserving performance and capabilities. Each task has an observable acceptance criterion. Changes to a hot path require paired measurements.

## 2. Summary

The engine already has renderer, world, system and service contracts, registries and `gpu.custom`. Core, Host, Editor and the exporter still choose several implementations by name. Delivering native modules requires coordinated build settings. After a short P0, first deliver a post-effect that the user can replace from a folder. Then move existing glTF animation behind a native contract and demonstrate replacement with a second solver. Both milestones include persistence and export. Use those working examples to guide generalization.

## 3. Replaceability inventory

**A** means configurable through data or a manifest without rebuilding. **B** requires compile-time selection (feature/install). **C** has a trait boundary but the caller hardcodes the implementation. **D** has a hardcoded implementation without a replacement boundary.

| Subsystem | Grade | Current contract | Limitation at the baseline |
| --- | --- | --- | --- |
| Gameplay ECS world | D by design | `GameState.world: EcsWorld` on `bevy_ecs =0.20.1` | Other worlds are compatibility projections. Components use JSON values and reads call `decode_component` (`world.rs`). |
| World providers | B | `WorldProvider`, `register_world` | Literal selection of `world.objects` or `world.ecs` in `game_host.rs:120`, `app.rs` (switch_world), `runtime.rs:806`. |
| Render route | C | `viewport.output ← renderer ← scene.extract ← world` | Route shape fixed in `runtime.rs:104-135,247-286,941-978`. No factory for `scene.extract`. |
| Renderer | A for the ID, C internally | `FrameRenderer` and `RendererAdapter` | Over ten `render.vulkan` references, including `composition.rs:170`, `engine_lock.rs:267`, `host.rs:152`, `app.rs:872/1070`, `game_package.rs:778`, `distribution.rs:1266`, `package.rs:252` and `native_features.rs`. |
| Render passes (`gpu.*`) | A for `gpu.custom`, B/C for stock | `PassManifest` with serde `deny_unknown_fields` | Twelve-pass array in `graph.rs:691`, `builtin_manifest` match at 416, HLSL `include_str!` at 1339. IDs determine `resident_geometry`, `with_transparency`, `with_environment` (84–305) and jitter (`vulkan.rs:3843`). |
| Lighting, shadows, materials, environment | D | No slot | `#define` and fixed descriptors (`compiler.rs:712-780`), GGX BRDF in `surface_material.hlsli`, one sun (`shadow_projection.rs:53`), fixed `u32[16]` material row (`materials.rs:49`). |
| TAA and auto exposure | D/C | `temporal::State`, `exposure::Meter` | State by ID (`vulkan.rs:2156`). Custom GPU passes cannot own history. |
| Shader compiler | B | `compile_hlsl_at` | DXC subprocess without a trait. `DefaultHasher` in cache and sealed Player `.spirv` keys depends on the rustc version (`compiler.rs:545`). |
| Retained scene and deltas | C | `SceneSync`, `SceneUpdate::Delta` | Any animated entity disables deltas for the entire scene (`retained_presentation.rs:276,375`). |
| Physics | B, query contract A | `ExecutableSystem`, `PhysicsQueries` | Rapier is the only provider. ARPG reads `physics.collider` (`systems.rs:298`), Editor imports Rapier (`scene_view_ui.rs:17,309`, `scene_workspace.rs:203`), and each tick clones `Space` (`simulation.rs:66`). |
| Animation | D | None | First clip on CPU at `snapshot.time` (`engine-content/lib.rs:265`, `game_host.rs:1888`). No component, settings or feature. All meshes cloned each frame. |
| Model, texture and HDR import | D | `ContentLibrary` | Extensions and limits are constants, `AssetKind` is closed (`assets_ui.rs:12`, `asset_workspace.rs`), import uses a match (`editor_workflow.rs:2038`). |
| Audio | B | `HostService` (`audio.wav`) | The name says WAV but the service also plays OGG, FLAC and MP3. Depends on `project-tools`. Codecs and buses are hardcoded. |
| Persistence | B | `HostService` (`persistence.json`) | No storage trait. ID hardcoded at `player_settings.rs:218`, `game_host.rs:1300`. |
| Executable systems | A for data, B for code | `SystemDescriptor`, factory, `bind_factory`, `replace` | The authored graph controls order. No role/slot. |
| ARPG | B–C | Eight systems and `ArpgFrame` | Shared frame couples all eight. Systems own their schemas. |
| G1 | B | `g1.rules` | A single indivisible system with a static level array in code. |
| Puzzle | B–A | `puzzle.turn/result` via a resource | Example of resource-based communication. Duplicates some `game-kit` code. |
| Custom Rust | B−, delivery format A | `ScriptCompiler`, `script.json` | Separate process, JSON over pipes, 150 ms budget. `custom.rust.update` is hardcoded in Host (`game_host.rs:593…1467`) and five Core files. Commands are a string table (`command.rs:492`). |
| Component schemas | B | `ComponentSchema` and registry | Built-in render schemas live in Core (`component_schema.rs:603-822`). |
| Contributions, UI, authoring | B–C | `GameContribution` (function pointers), `UiContribution`, `AuthoringRegistry` | Per-game `#[cfg]` installers in `composition.rs`, `presentations.rs`, `native_features.rs` and `editor-composition`. |
| Editor panels | D built-in, B extensions | `EditorType` (19 plus `Extension(u32)`) | Closed enum and a match (`panes.rs:1080`). Numeric IDs include 100, 110 and 620. |
| Render graph UI | D | — | `panels.rs`, `properties.rs` and `render_settings_ui.rs` know `gpu.*` and `module_engine_vulkan::*` directly. |
| Scene viewport | C | `render` closure | Imports Rapier and `player::gpu_presentation`. Camera constants 55°/0.08/2000 appear in three places. |
| Material preview | D | — | Uses `VulkanRenderer` directly (`material_preview.rs:226`). |
| Export and packages | A for data, B for code | `player.json`, `.module-engine-package.json` | Manual SDK `NATIVE_FILES` (`distribution.rs:881-1233`), fixed Team feature variants (`game_package.rs:64`), exact Player feature match. |
| Build and CI | B/D | Features, `verification.json` | Game feature chain in three Cargo manifests. Editor includes Vulkan, audio, persistence and Rapier directly. CI omits G1-only and Puzzle-only builds. No CPU performance profile. |
| Native UI | D | `NativeApp` | Vulkan/ash only. `FrameBridge` converts `GpuFrame` to `WindowFrame`. |
| Benchmarks | D | ID match in `bench/mod.rs` | S1/S2 depend on games. Some scenarios fail on GPUs other than the RTX 4080 SUPER. |

## 4. Findings across subsystems

1. Core selects behavior by implementation name (`render.vulkan`, `mesh/material`, `custom.rust*`, `viewport.output`, `scene.extract`). These hardcoded choices are the main obstacle to dropping in a replacement.
2. Four or more copies of the module/feature list can drift. See `compiled_features()`, `KNOWN_NATIVE_FEATURES`, `installed_native_features()`, `presentations::installed()`, `editor-composition::authoring()`, the three `Cargo.toml` files, `NATIVE_FILES` and `ci_workspace_tests.py`.
3. `CapabilityMetadata` describes modules. Engine Overview already labels `NativeSource` as requiring a package rebuild.
4. Dynamic boundaries operate once per node per tick (`dyn ExecutableSystem`), once per frame (`dyn FrameRenderer`), per event batch (`dyn HostService`) or per render pass per frame. The inventory found no per-entity dynamic boundary. Measure the new contract at its tick/frame boundary with paired runs.
5. JSON components, cloning `Space` per tick, cloning `GraphDocument` in `RustSystem::step` (`game_host.rs:401`), deep copies in `GameWorker::publish` (`game_worker.rs:1520,1568`), JSON-derived `pipeline_key` per pass and frame (`vulkan.rs:5954`) and animated mesh copies can mask the cost of the boundary. Measure and address them separately (section 8).
6. One animated entity disables scene deltas (`retained_presentation.rs:375`). Extracting animation gives us an opportunity to reduce that cost. Establish the missing baseline with animated enemies first.
7. At the recorded snapshot, `architecture.md:139` promises extension without editing `crates/editor` although the feature table requires an edit. Lines 133 and 137 describe Puzzle-only and G1-only builds that CI does not build.

## 5. Target architecture

### 5.1 Common module contract

A manifest (`module.json` or generated from Rust) declares `id, version, owner, provides[contract@version], requires[contract], components, settings, assets` (types), `editor` (panels and templates), `export` (SPIR-V, baking, external tools and source needs), `cost` (hot/cold) and `impl` (builtin/data/crate/process). The Rust interface is `trait EngineModule { manifest(); install(&mut InstallContext) }`. `InstallContext` delegates to existing registries (`ModuleRegistry`, `SystemRegistry`, `HostServiceRegistry`, `AuthoringRegistry`, `UiRegistry` and the native feature catalog). Keep current `install(...)` calls as adapters and derive metadata from the manifest.

### 5.2 Slots and contracts

Target slots include `render.frame@1`, `world.store@1`, `physics.step@1`, `physics.queries@1`, `audio.service@1`, `persistence.service@1`, `animation.pose@1`, `script.runtime@1`, `content.import@1` and `export.backend@1`. Introduce each when it has a consumer. Pin the selection in the profile using existing exact-version machinery. Profiles without `bindings` keep their behavior. MF-4.1 checks compatibility in both directions.

### 5.3 Delivery tiers (correction to the first draft)

| Tier | Delivery | Runtime cost | Drop-in use |
| --- | --- | --- | --- |
| T0 builtin | Compiled feature in binary | Zero delivery overhead | Rebuild required |
| T1a data | HLSL pass packs and manifests, schemas, animation clips/graphs, shader libraries | Target parity with built-ins after R5.x | Drop in without rebuilding |
| T1b crate | Rust crate included in Editor/Player through a generated composition crate and `cargo build --features` | Static linking has zero delivery overhead | Folder plus a build measured in minutes, using Full with a toolchain. Team uses a prebuilt variant. |
| T1c process | Existing Custom process, JSON, up to 150 ms | High, suitable for cold logic | Compiled on demand |
| T2 dylib | cdylib with a C ABI function table | Small at coarse boundaries | Drop-in use requires strict ABI discipline. The plan recommends deferring this tier. |

Install post-effect files and re-export the game with prepared shaders. The second solver uses a static Full build. The project saves the choice between compiled solvers. Team uses data packs and prebuilt Players. Dynamic libraries and a general third-party crate builder remain deferred.

### 5.4 Hot paths

1. Cross module boundaries per tick, frame, pass or batch. Keep per-entity loops inside modules.
2. Exchange ECS columns and tick data without JSON or copies on the hot path. P3b implements typed hot data immediately after the animation work (decision 6).
3. An absent module costs nothing and starts no service or system.
4. Resolve the implementation at installation. Avoid string-ID lookups in tick/frame loops.
5. Pair every hot-path change with an A/B measurement (section 8).

## 6. Decisions adopted on 29 November 2026 and execution rules

### 6.1 Decisions

1. Deliver T1a data modules first, followed by T1b native crates built by Full. Defer T2 DLLs. Design a narrow, versioned interface now. Keep generics, lifetimes, closures and non-serializable types inside the module. Give contracts versions such as `animation.pose@1`. The manifest's `abi` field starts with `rust-static@1` and can later distinguish `c-abi@1`.
2. This plan incorporates V0.7.2 and V0.7.3. Milestone 1 checks preservation of neighbors and parameters on a compatible replacement and a named input on rejection. Milestone 2 exercises the native contract. MF-8.1 links roadmap rows to accepted work. Full V0.7.1 still requires both examples and a developer unfamiliar with them following the MF-7.4 instructions.
3. Engine profiles may include an optional `bindings` section. Keep the document format version and give each contract its own version.
4. Start with short P0, then accept the post-effect, followed by animation with two working solvers. Section 7 describes the acceptance steps.
5. `autoplay_first_clip` is default policy owned by `animation-gltf`.
6. P3b follows animation and implements typed hot data using the R1.1 hybrid design (`docs/ecs-storage-decision.md`).
7. Team uses data modules and prebuilt Players. Revisit crates for Team once signing and sandboxing exist.

### 6.2 Rules for every task carried out by Codex

These rules build on `AGENTS.md`, `docs/verification.md` and the project rules.

1. Use one PR per task from current `main` on a descriptively named branch. Push only that branch. Record `git status` and `git diff` before starting. Reread each file in full before editing and preserve concurrent changes. Stop and report any conflict before proceeding.
2. Read every file being edited or whose behavior is being changed in full. List the files read in the PR and explicitly identify any skipped files.
3. Work in the existing checkout. Avoid development copies, worktrees and clones. `scripts/bench.py --compare` creates its own baseline checkout.
4. Update `docs/*.md` and `docs/ru/*.md` in the same PR. Verify links and anchors with `scripts/check_doc_links.py`. Preserve commands, paths and identifiers in translation. Update `docs/current-status.md` on a behavior change.
5. Keep each folder on one CI route (`.github/ci-routes.json`). Keep docs, site and code in their own folders. Give any new top-level folder a rule. `scripts/test_ci.py` fails for unclassified files. Documentation and site changes take the light route, code the full route.
6. Register new `#[ignore]` tests in `scripts/verification.json` under a profile or `excluded` with a reason. `scripts/test_verify.py` discovers them without manual counters. Until MF-0.5 derives profiles from JSON, add the new profile to `choices` in `scripts/verify.py` around line 398 as the only necessary change there.
7. Inspect `verify.py --profile <p> --plan`. Serialize heavy native/GPU/timing runs and avoid competing builds. Use the shared Windows queue (`docs/local-queue.md`, `plans/local-check-queue-pueue.md`). Rerun failed checks by scope and avoid repeating an unchanged successful suite.
8. Preserve exact authored JSON keys, null, unknown payloads and stable IDs. A no-op Apply must preserve inheritance. Respect Full/Team restrictions. Absent optional modules must remain inactive (see the change invariants in `AGENTS.md`).
9. Substantial changes need independent review tied to HEAD and a source digest per `docs/review.md`. Record an unavailable review explicitly and leave full acceptance open.
10. Preserve failed results, determine whether the cause is in the product, fixture or stand, and correct it within scope. Changes to user-facing behavior, scope or acceptance criteria require a separate product decision. Set the tolerance before the scored run.
11. Choose checks by affected contract (section 8). Attach paired A/B results, both SHAs, comparable inputs and run conditions for hot-path changes. Use `perf-cpu` once available. Put the report in the PR and original artifacts in `outputs/`.
12. For each task state what changed, the commands/features/sources tested and the remaining limits. Distinguish product failures from stand failures.

### 6.3 Narrow, versioned module interface (MF-1.1)

- A contract is `ContractId@N` and a set of structs, enums or bytes. Keep generics, lifetimes and closures out of the interface.
- The manifest declares `id, version, owner, abi, provides[], requires[], components, settings, assets, editor, export, cost`.
- `@N` denotes the contract major. `requires: render.frame@1` accepts only `@1`. An incompatible replacement must name the failing input and retain the previous result.
- A future T2 `c-abi@1` would expose the same set through a function table, keeping Core unchanged.

## 7. Sequence and work items

**Acceptance order:** short P0 → replace a post-effect → extract animation and add a second solver → P3b and the broader framework. Each of the first two milestones delivers a working build, an example project and a short walkthrough for independent acceptance.

### 7.1 Short P0 — a reproducible baseline

On accepted `main`, prepare two small scenes. The first has a colored object, a postprocessing chain and two neighboring passes with recognizable settings. The second has one visibly moving character, an identified bone and a stock glTF clip. Record the SHA, input files, settings, camera and clip time. On one stand save Game and exported Player frames and capture baseline frame times through the usual route. Record the applicable tolerance before changing the hot path. Keep an old project copy for open/save checks.

P0 ends when the author can reproduce the initial picture and measurement from a short instruction. The baseline part of MF-0.6 is sufficient. The larger animated MF-0.3 scene is needed for animation acceptance. The expanded build matrix, shared CPU profile and all-scene measurements remain in the catalog.

<a id="accept-post-effect"></a>

### 7.2 Milestone 1 — replace a post-effect from an asset folder

**Outcome.** A developer places a manifest and HLSL pack in the project, selects the effect in the editor and exports the game. The same Rust Editor and Player executables can be used throughout. Full prepares the shaders at export. The shipped Player uses sealed SPIR-V.

**Implementation**

1. Use the parts of MF-1.1, MF-4.1–4.3 and MF-5.6 required for one post-effect. Specify the color input/output, stable shared parameter key, package ID and exact version. Use the existing custom GPU pass path. Supply effect A, compatible B version 1, a visibly different B version 2 and a pack with an incompatible input.
2. Allow selection of the implementation of the existing pass. Validate ports and prepare the shader before applying the change. Preserve node identity, compatible parameters and links. On failure keep the last working frame and authored document. Persist the exact version in the project.
3. Exercise save, reopen and export. Open an old project in the new editor. For the reverse direction, open a copy of a new project in the previous editor. The current strict `EngineProfile` makes explicit rejection and preservation of the original file important when the old editor cannot understand the binding.
4. Prepare a folder with a scene copy, the packs and a one-page card listing exact paths, the actions as labeled in the delivered build, the shared parameter value and the expected frame for each effect. Prepare an environment without DXC for the Player check.

**Manual acceptance**

| Step | Action | Expected result |
| --- | --- | --- |
| 1 | Open the copy with A, inspect its neighbors and enter the shared value from the card. Copy B v1 into the assets folder. | B becomes available. The graph and the picture keep their previous appearance until selected. |
| 2 | Select B for the same pass. | The object shows B's characteristic effect. Neighboring settings and links are intact and the shared parameter retains its value. |
| 3 | Save, close Editor and reopen the project. Export and launch the separate Player without DXC. | B v1 is selected. Game and Player show the same effect on the same scene. |
| 4 | Put B v2 alongside v1, reopen the project, explicitly select v2 and switch back to v1. | Installing v2 alone leaves the game on v1. Selecting v2 changes the image. Restoring v1 restores the previous appearance and settings. |
| 5 | Try the incompatible replacement and reopen the saved project. | The message names the input and expected type. The working effect, connections and saved version survive. |

The author supplies frames and a project comparison before and after rejection. If frame execution changes, compare the same effect before and after the refactoring on identical inputs. Exclude the deliberate artistic difference between A and B from the estimate of refactoring cost.

<a id="accept-animation"></a>

### 7.3 Milestone 2 — extract animation and add a second native solver

**Outcome.** One character obtains its pose through `animation.pose@1` from either a glTF clip or a separate procedural solver. Both use the same skeleton and mesh deformation path. GPU skinning remains a separate R7.2 task.

**Implementation**

1. Use the parts of MF-1.2 and MF-3.1–3.4 required for one slot. Specify skeleton, time and playback parameters as inputs, the bone pose as output, and behavior when disabled. Move the existing algorithm to `animation-gltf`. Preserve automatic playback of the first clip and playback of old scenes in the new editor without reconfiguration.
2. Route selection, persistence and export through the shared contract. Compare the stock solver against P0 at a fixed time in Game and Player. Run the MF-0.3 load series on the baseline before extraction and on the candidate. Report frame time and scene-update volume. Commit the working interface, registration and UI separately.
3. Starting at that commit, add a real procedural solver from a separate crate, for example oscillating one named bone with adjustable amplitude. The solver's own source and its Full composition declaration may change. Core, Host and Editor, including their registration tables, special UI and Cargo manifests, must remain byte-identical in this step. If the shared interface needs correction, fix it first and repeat integration from a new recorded starting commit.
4. Build Full with both implementations. Adding a native Rust crate can require a rebuild. Switch between installed solvers in the editor. Team receives a prebuilt configuration. Supply the scene, build, short instructions and the diff specifically between the two commits for adding the second solver.

**Manual acceptance**

| Step | Action | Expected result |
| --- | --- | --- |
| 1 | Open the old control scene, launch Game and compare the pose at the specified reference time. Choose the clip and memorable speed from the card. | Stock glTF playback matches the baseline. The chosen clip and speed are visible. |
| 2 | Select the procedural solver on the same character's animation slot and launch Game. | The indicated bone moves on the same model as in the example. Changing amplitude visibly changes the motion. |
| 3 | Save, close Editor completely, reopen, export and launch the separate Player. | The solver and amplitude persist. The bone moves the same way in Player and Game. |
| 4 | Switch back to glTF, save, reopen and export. | The original clip, speed and motion return. The exported Player gives the same result. |
| 5 | Open the supplied diff from “contract ready” to “second solver added”. | The diff shows the solver crate and its composition declaration. Core, Host and Editor have no changes. This verifies replaceability separately from visual correctness. |

A stationary stub checks the disabled case. Accept the second solver only when its own algorithm produces visible motion. MF-3.6 records both the editor behavior and the actual file changes.

### 7.4 After both acceptances

Start with P3b under decision 6.1.6. Measure hot components, move demonstrated bottlenecks to typed storage and verify saved data. Extend the proven contracts to physics, audio, storage, world selection, more passes and editor features. P7 separately demonstrates provider replacement and GPU skinning. In P8 reconcile results with the roadmap and English/Russian documentation.

The catalog below keeps the original IDs and groups tasks by subsystem. Each milestone uses only the specified portions. Full P1, P2, P4, P5 and P6 migrations are outside the prerequisites of the first two examples. Reuse accepted portions of tasks. Card estimates are historical. Revise the calendar forecast after milestone 1 acceptance.

### P0. Measurement catalog

**MF-0.1 CPU performance profile `perf-cpu`.** No prerequisites. Performance tests currently use `excluded` and there is no automatic CPU “not worse” check. Read `docs/verification.md` and the comparison rule in `docs/bench.md`. In `scripts/verification.json` and `scripts/verify.py` (choices), register `r14_s3_tick_cost`, `r19` and `g1-cpu-timing` from `crates/game-host` and `crates/project-g1` in the new profile. Emit `MODULEENGINE_PERF\t<id>\t<metric>\t<value>` like `MODULEENGINE_TEST_SKIP`, collect it in `result.json`, and compare a Git worktree of baseline main with the working tree using the `bench.py` paired approach and max(5%, 2×spread). Accept when A/A reports no difference. Document it in both versions of `docs/verification.md`. The profile tests itself. 3–4 days / ~0.3 day.

**MF-0.2 Boundary microbenchmark.** Requires MF-0.1. Add an `#[ignore]` test in `crates/game-host/src/` or `engine-core` and register it in `verification.json`. Use neutral counting systems as in `module-execution.md`. Time ticks with 8, 64 and 512 nodes via `dyn ExecutableSystem` with JSON envelopes and via `register_tick_data`. Emit `MODULEENGINE_PERF` rows and record the baseline independently of the games. 2–3 days / ~0.2 day.

**MF-0.3 S2 with animated enemies.** No prerequisites. The baseline lacks animation under load. Add an S2 variant with 20 enemies using pinned glTF Fox/CesiumMan from `assets/models`. Work in `crates/editor/src/bench/fixtures.rs`, `examples/bench/` and `docs/bench.md`. Report frame time, `enrich_animated_items`, delta upload bytes and full snapshot count. Before extracting animation obtain three baseline runs with ≤5% spread. 3 days / ~0.3 day.

**MF-0.4 Parity profile `module-parity`.** No prerequisites. In `scripts/verification.json` combine `r62-gameplay-collisions`, Windows `r15-event-replay` (`scripts/r15-replay-baseline.json`), `r23-host-vulkan` and Game/Player golden frames. Specify platforms. Pass the Windows profile on main and identify the Linux subset. 2 days / ~0.2 day.

**MF-0.5 CI feature subsets and job table.** No prerequisites. Update `.github/workflows/ci.yml`, `scripts/ci_plan.py` (`CORE_JOBS` and `check_gate`), `scripts/ci_workspace_tests.py:23-29`, `scripts/test_ci.py` and the `choices` in `scripts/verify.py`. Build G1-only, Puzzle-only and ARPG-only Editor/Player and Player `--no-default-features` with/without `audio`, `persistence` and `rapier-physics`. Derive forbidden packages from `cargo metadata` in place of `GAME_PACKAGES`. Source the jobs, profile choices and `required.needs` from one JSON table. Demonstrate that a temporary dependency leak fails the job, keep the gate fail-closed and record CI duration. 3–4 days / ~0.3 day.

**MF-0.6 Record the baseline.** Begin with section 7.1 on the current stand. Two small scenes and standard measurements suffice for its first part. Add S1–S5, boundary cost and animation under load as MF-0.1–0.4 become available for changes that need those results. Record commit, inputs, commands, conditions and spread.

### P1. Contract and slots

**MF-1.1 Core contract types.** After short P0 define the minimal manifest and input compatibility for a single post-effect. Extend it to select `animation.pose@1` in milestone 2. Sections 5.1 and 6.3 describe `ModuleManifest`, `ContractId`, `ContractRef{id,major}` and `abi`. Cover version checks, empty IDs and rejection of incompatible inputs.

**MF-1.2 `InstallContext` facade.** At milestone 2 provide shared pose-provider registration. Core declares the contract and application composition connects modules to existing registries. After both milestones wire up all seven packages (ARPG, Puzzle, G1, physics, audio, storage and Vulkan). Preserve `install(...)` adapters, module versions and pins. Verify `module_versions()` and `assets/engine-contracts/v0.4.0.json` when widening registration.

**MF-1.3 Core role lookup.** Requires MF-1.1. Core currently selects by name. Add renderer, scene-source, script-runtime and render-components roles to `ModuleDescriptor` and replace implementation-string comparisons with role queries. Inspect `engine-core/src/composition.rs:161-189`, `engine_lock.rs:236,267`, `runtime.rs:104-286,748,806`, `graph.rs:96,207,292-431`, `settings.rs`, `systems.rs:643`, `world.rs:15` and `backend.rs:112`. New fields must preserve old canonical `engine_lock` hashes. Verify absence of the literals `render.vulkan`, `custom.rust` and `gpu.` in `engine-core/src`, green composition/engine_lock/runtime tests and identical golden Software3D pixels. Gate: `module-parity`. High risk. 1–1.5 weeks / ~1 day.

**MF-1.4 Single package table.** Requires MF-1.2. Derive `compiled_features()`, `KNOWN_NATIVE_FEATURES`, `installed_native_features()`, `presentations::installed()` and `authoring()` from one list. Declare the game feature chain once. Locations include `crates/player/src/composition.rs`, `native_features.rs`, `presentations.rs`, `capabilities.rs`, `crates/editor-composition/src/lib.rs` and the Editor, editor-composition and Player Cargo manifests. Compare default `cargo tree` for Editor and Player, run `independent.rs` and MF-0.5 subsets. 3–4 days / ~0.3 day.

**MF-1.5 Narrow Core API.** Requires MF-1.3. Replace `pub use *` in `engine-core/src/lib.rs` with an explicit list and mark internals `pub(crate)`. Build the workspace. Low priority. 2 days / ~0.2 day.

<a id="mf-16-system-access"></a>

**MF-1.6 System access contract.** Start this stage after the Sponza S4 investigation finishes. Deliver the implementation in its own PR. Keep the [authored system order and transactional tick](module-execution.md). A background task may compute from an immutable snapshot. The owning system applies its result on a defined tick under the usual validation and rollback rules. Parallel execution, job pools and frame allocators are outside this stage.

**Registration and permissions.** Register ECS component reads and writes separately from the existing `SystemDescriptor`. Keep its fields and the existing registration signature source-compatible. A legacy registration has unspecified ECS access and emits one warning per system in verification mode. An explicit `writes: []` forbids all ECS component writes. For a bound resource, `Write` and `ReadWrite` permit writes. A `Read` port permits reads only. Migrate ARPG, Rapier and Puzzle in this stage.

**Verification mode.** Attribute each write to the executing node as it happens, so a later node restoring the old value cannot hide the violation. An undeclared component write or a write to resources, game state or events that bypasses a port rolls back the tick. The diagnostic identifies the node and the affected component, resource, state or events. The port rule also applies to legacy registrations. If a mutable field of `SystemContext` bypasses verification, close that access path and route writes through a checked interface. This stage checks writes only. Compile the instrumentation out of normal Release builds.

**Acceptance.**

- Exercise one real system with a permitted component write and an undeclared write. Verify rollback and the node and component IDs. With `writes: []`, a component write fails and a resource write through a bound `Write` port succeeds.
- In a dedicated regression, a node bound to a `Read` port attempts to change that resource through `ctx.resources`. Verify that the tick rolls back, the original value survives and the diagnostic identifies the node and resource.
- Compile an unchanged external module that uses a `SystemDescriptor { … }` literal and the original registration call. Run multiple ticks and verify one warning. Separately open an old saved project and compare its source files byte for byte.
- Run the Core and affected package tests and the paired [S1–S3 benchmarks](bench.md) against the baseline. Apply the existing no-regression criterion. List the systems with declared and unspecified ECS access in the PR.

### P2. Migrate existing modules

**MF-2.1 Physics slot.** Requires MF-1.2. Declare `provides physics.step@1, physics.queries@1`. Replace the `physics.collider` literal with a neutral solid component/query. Supply debug lines through a trait and let ARPG discover the contract. Inspect `physics-rapier/src/{lib,schema,debug_draw}.rs`, `gameplay-arpg/src/systems.rs:298`, `engine-core/src/physics.rs`, `editor/src/scene_view_ui.rs:17,309` and `scene_workspace.rs:203`. Verify collisions with/without physics, `acceptance.rs` at ≤1 ms/tick, replay parity and an Editor build without `physics-rapier`. Gates: `perf-cpu` and `module-parity`. 1 week / ~0.6 day.

**MF-2.2 Audio and persistence.** Requires MF-1.2. Add service manifests with versions and dependencies, retain the `audio.wav` alias, move context behind `HostServiceContext` to remove the `project-tools` dependency, and provide a preferences-storage slot. Files include `host-services/src/*`, `game-host/src/game_host.rs:1300`, `player_settings.rs:218`. Run `audio_tests` and persistence tests, and verify that Player without audio does not pull `kira`. 4–5 days / ~0.4 day.

**MF-2.3 Export capabilities.** Requires MF-1.2. Declare SPIR-V, baking, DXC and source requirements in the manifest. Generate `NATIVE_FILES` from manifests/Cargo metadata. Inspect `editor/src/game_package.rs:64,778`, `distribution.rs:643,881-1233,1266`, `player/src/package.rs:252` and `runtime_delivery.rs:163`. Compare staging-tree hashes for existing exports. Build the Team SDK from the generated list. 1 week / ~0.6 day.

**MF-2.4 Gameplay manifests.** Requires MF-1.2. In `gameplay-arpg`, `project-g1`, `project-puzzle` and `example-two-arenas/src/lib.rs` find nodes by role in place of `"system-7"`, `"game.collision"` and ID `1`. Remove the `#[path]` inclusion of `content.rs` and reverse physics-to-ARPG dev dependencies. Run the example tests and `complete_example_validates…`. Gate: `module-parity`. 3–4 days / ~0.3 day.

**MF-2.5 Script runtime slot.** Requires MF-1.3. Register a `script.runtime@1` provider and resolve it by role in Host. Inspect `game_host.rs:593,635,647,1173,1467`, `player/composition.rs` and `runtime-script/src/lib.rs`. Run compatibility/presentation tests and a package round trip. Gate: `perf-cpu` with a Custom node. 1 week / ~0.6 day.

**MF-2.6 World selection through the registry.** Requires MF-1.3. Update `game_host.rs:109-127` and `switch_world` in `editor/src/app.rs`. Run `world_selection_tests`. 2 days / ~0.2 day.

### P3. Animation as the milestones' first native contract

**MF-3.1 `animation.pose@1` and its component.** After post-effect acceptance, use the MF-1.2 pose registration. `PoseProvider` takes a skeleton and playback settings and returns a pose. The module owns the `animation.player` schema. The shared inspector shows the selected implementation and its settings.

**MF-3.2 `animation-gltf` crate.** Requires MF-3.1. Move `sample`/`resolve` into `crates/animation-gltf` from `engine-content/src/animation.rs`. Keep import/`Rig` in `engine-content` and `autoplay_first_clip` in the module. Require pixel parity in `tests/gltf_playback.rs`.

**MF-3.3 Host uses the contract.** After MF-3.2 select a pose via the shared interface. An absent provider yields the rest pose. Retain default first-clip autoplay in `animation-gltf`. Compare Game/Player at a fixed time and run paired MF-0.3 against the baseline.

**MF-3.4 Build composition.** After MF-3.3 build Full with the selected providers and minimal Player without `animation-gltf`. A targeted check of the pair is sufficient for acceptance. Include it in the later MF-0.5 CI matrix.

**MF-3.5 Animation hot path.** Requires MF-3.3. In `engine-content/src/{animation,lib}.rs` and `retained_presentation.rs:276,375` cache `Arc<Mesh>` for static objects, reuse buffers, cache palettes and preserve deltas when one object animates. Verify upload bytes with `render_extraction_tests` and a microbenchmark. MF-0.3 should improve on baseline.

**MF-3.6 Second working implementation.** After MF-3.3/3.4 pin the shared integration commit. Add a procedural solver in a separate crate driving a chosen bone. Complete the five steps in section 7.3 and attach the changed-file list between commits. `animation.none` tests the disabled case and cannot count as the second solver.

### P3b. Typed hot data (decision 6)

Components are named JSON `Value`s and each read calls `decode_component`, an important cost for ARPG, physics and animation. R1.1 selected a hybrid: hot data in native Bevy components, JSON for saves, Editor and scripts. Preserve the document format and schema pins.

**MF-3b.1 Inventory and measurement.** Requires MF-3.6. Measure the `decode_component` share of ARPG/Rapier/animation ticks with a microbenchmark. Inventory hot components in `engine-core/src/world.rs` and `component_schema.rs` and publish numbers and the list in EN/RU.

**MF-3b.2 Typed column API.** Requires MF-3b.1. Add a registered typed component codec with a JSON fallback. Preserve exact keys, null and unknown fields, and existing schema/`engine_lock` hashes. Use `world.rs`, `component_schema.rs` and `crates/ecs-spike/src/{bevy_store,contracts}.rs` for conformance. Round-trip all `examples/` scenes with byte-identical saves. S3 `ecs_tick_ms` and `r14/r19` must be no worse, with improvement the target.

**MF-3b.3 Typed columns for physics and animation.** Requires MF-3b.2 and MF-X.1. Work in `physics-rapier/src/{simulation,schema}.rs` and `animation-gltf`. Run `acceptance.rs` at ≤1 ms/tick with margin and eliminate per-row per-tick JSON decoding.

**MF-3b.4 ARPG components and `ArpgFrame`.** Requires MF-3b.2. Update `gameplay-arpg/src/{state,systems,components}.rs`. Require identical replays and no S2 regression.

**MF-3b.5 Acceptance.** Requires MF-3b.3 and MF-3b.4. Run paired S2/S3 and `perf-cpu`, then record results. P3b estimate: 3–4 weeks / ~2 days.

### P4. Implementation choice and bindings

**MF-4.1 Bindings and versions.** Milestone 1 pins the selected pass package ID/version and milestone 2 the pose provider. Use the existing profile, graph and `engine_lock` mechanisms with one authoritative choice. Extend to other slots after acceptance. With no `bindings`, verify byte-identical old authored documents and pins on unchanged Open/Save. `EngineProfile` uses `deny_unknown_fields`. Check new Editor opening an old project and old Editor opening a copy of a new project. An unsupported binding must cause an explicit rejection that preserves the file bytes.

**MF-4.2 Validation and errors.** Use the MF-4.1 binding in both examples. An error must name the input or contract and preserve the last working result. Apply the pattern to other slots after both milestones.

**MF-4.3 Editor selection.** In milestone 1 replace a pass while retaining links and shared parameters. In milestone 2 select a pose provider in the generic inspector. Extend `editor/src/engine_overview.rs` to the full alternatives catalog after acceptance.

**MF-4.4 Neutral profiles and templates.** Requires MF-1.4. In `editor/src/{engine_profiles,main,game_ui}.rs` change `--new-*` to `--new <template>` and address `"game-controller"` at 2834/3004. Move ARPG names in `engine_profile_verification.rs` to `editor-composition`. Build and exercise the CLI with no game and one game. P4 estimate: 2–3 weeks / ~1.5 days.

### P5. Render data and a larger pass library

**MF-5.9 Frame hot path.** Before migrating the stock passes in bulk, use profiling results from MF-0.6. In `render-vulkan/src/vulkan.rs:5954,4266` cache `pipeline_key` per pass, reuse an unchanged `Plan` and avoid cloning the whole pipeline map per frame. Verify `RendererPerformance` counters and `gpu_benchmark`. Gates: S4, R52/R53.

**MF-5.5 `ShaderCompiler` and stable hash.** No prerequisites. Add the trait, replace `DefaultHasher` in `compiler.rs:545` and test a Player built with a different rustc version. Low risk.

**MF-5.1 Stock pass manifests as data.** Requires MF-1.1 and MF-5.9. Use `graph.rs:416,563`, `compiler.rs`, `adapter.rs` and new `assets/gpu/passes/*.json`. Compare the JSON-derived plan with the code-derived plan. Require `builtins_…become_editable_custom`, identical pixels and no S4/R52/R53 regression.

**MF-5.2 Pass roles.** Requires MF-5.1. Replace implementation-ID selection in `graph.rs:84-305,1154` and `vulkan.rs:3843`. Require identical pixels, `gpu_selfcheck` and `image_quality_check`.

**MF-5.3 Shader library registry.** Requires MF-5.1. Update `graph.rs:1339`, `lighting.rs`, `culling.rs` and `shadows.rs`. Keep DXC compilation counts and `precompile_graph_at` unchanged. Run a sealed Player.

**MF-5.4 Derive variants.** Requires MF-5.2. In `compiler.rs:586-696` derive the same complete set of keys.

**MF-5.6 Pass pack from a folder.** Deliver the first usable pack at milestone 1 using the necessary parts of MF-1.1 and MF-4.1–4.3 on the existing `gpu.custom` route. Each version has a separate `assets/gpu/passes/<id>/<version>/` folder containing `pass.json` and HLSL. Support side-by-side versions, exact export selection and return to the previous effect. Accept under section 7.2. Extend the shared library and migrate stock passes separately under MF-5.1–5.4.

**MF-5.7 Optional state in pass manifests.** Requires MF-5.2. Covers TAA/exposure history. High risk. Requires a separate product decision.

**MF-5.8 Optional lighting model and shadow policy.** Requires MF-5.3. Inspect `surface_material.hlsli` and `shadow_projection.rs:5-10`. Medium/high risk. P5 estimate: 5–7 weeks / ~3–4 days.

### P6. Editor

**MF-6.1 Editor independent of `render.vulkan`.** Requires MF-1.3 and MF-5.1. Inspect `app.rs:872,1070,1534,2207,3229`, `host.rs:152-193`, `game_host.rs:238`, `panels.rs`, `properties.rs`, `render_settings_ui.rs` and `material_preview.rs:226`. Discover passes from manifests and use a trait for material preview. Run `gpu_library_add_wire…` and `switching_render_path…`. Preserve `material_verification` hashes. High risk.

**MF-6.2 Panel registry.** Requires MF-1.4. Use string IDs in `dock.rs:20-122`, `panes.rs:1080` and `workspaces.rs`. Open a golden layout file from a previous version unchanged.

**MF-6.3 Overlays and camera.** Requires MF-2.1. Introduce `SceneOverlayProvider`, consolidate the three copies of the camera constant and test projection. Inspect `scene_view_ui.rs`, `scene_tools.rs:133-168` and `render-vulkan/src/geometry.rs:298-334`.

**MF-6.4 Asset type and importer registry.** Requires MF-1.2. Inspect `assets_ui.rs:12`, `editor_workflow.rs:2038-2135`, `native_dialogs.rs:87` and `project-tools/src/asset_workspace.rs`. Preserve transactional rollback and pass import tests.

**MF-6.5 Editor build profiles.** Requires MF-1.4, MF-3.4, MF-2.1 and MF-2.2. Add `vulkan, audio, persistence, physics, animation, texture-bake` features to the appropriate Editor Cargo manifest (`editor/Cargo.toml:21,25,27`), `editor-composition` and CI. Provide `full` (current default behavior), `light` and `authoring-min`. Build `authoring-min` in CI and preserve the default `cargo tree`.

**MF-6.6 Neutral benchmarks.** Requires MF-0.6. In `bench/mod.rs:44-68`, `editor_benchmark.rs:716` and `player/src/ui.rs` introduce a scenario registry, have the game declare diagnostic keys and read the GPU name from configuration. Preserve the measured numbers.

**MF-6.7 Cheaper editor frames.** No prerequisites. Cache by document revision in `panes.rs:1011,1159` and `game_ui.rs:2201`. Verify `performance` counters do not grow. P6 estimate: 6–8 weeks / ~3–4 days.

<a id="mf-p7"></a>

### P7. Demonstrations

See the [verified status and evidence for P7–P8](product-roadmap.md#mf-p7-p8-status).

**MF-7.1** Add a second physics implementation. **MF-7.2** R7.2 GPU skinning deforms the mesh using the computed pose. Test it separately under the R7.2 load. **MF-7.3** Run the render-slot tests on Software3D. **MF-7.4** Package the external HLSL and Rust examples with a one-page guide. Under V0.7.1, ask a developer unfamiliar with them to follow it. Reuse the accepted examples and results of both milestones.

**MF-7.5 Deferred T1b delivery.** Milestone 2 needs an ordinary static Full build with two crates declared in its composition. A general builder for arbitrary third-party crates, signing and sandboxing require a later plan. Team uses prebuilt variants. T2 DLLs remain deferred.

<a id="mf-p8"></a>

### P8. Closeout

See the [recorded documentation and audit status](product-roadmap.md#mf-p7-p8-status).

**MF-8.1 Documentation.** Update `docs/architecture.md:133-139`, `docs/extending.md`, `docs/engine-capabilities.md`, `docs/module-execution.md` and their `docs/ru/*` counterparts. The roadmap maintainer links the results of 7.2, 7.3 and MF-7.4. **MF-8.2 Legacy removal.** Removing preview `Runtime`/`PreviewBuilder`/`scalar.rs` is high risk and requires a separate decision. The inventory also identified the legacy `register_module_tool` registration. The [R3.1 comparison](editor-vulkan-spike.md#r31-reproduce) runs from its historical revision.

### Performance findings to pursue separately

- **MF-X.1** `RapierStep::step` clones all of `Space` every tick (`simulation.rs:66`) and deserializes JSON rows. Address with MF-3b.3. **MF-X.2** Every Custom tick clones `GraphDocument` and `asset_paths` (`game_host.rs:401-414`), and `GameWorker::publish` does deep copies (`game_worker.rs:1520,1568`). **MF-X.3** `texture_cache` hashes pixels with SHA-256 per `resolve` and `ContentLibrary` caches lack eviction. **MF-X.4** Systems build JSON input/event envelopes per node per tick (`systems.rs`). **MF-X.5** Environment baking is single-threaded and shadows do CPU work (`shadows.rs:170`).

The historical estimate for the whole catalog is 25–34 single-developer weeks. Revise the calendar forecast for the first two milestones using observed development, CI, review and owner acceptance times, first after milestone 1. Higher-risk items are MF-1.3, MF-6.1, MF-3b.2 and optional MF-5.7/5.8.

## 8. Preserving performance

**Available tools.** `scripts/bench.py --compare <commit>` interleaves paired Release builds (≥3 runs, default 5) and compares candidate and baseline medians. Tolerance is max(floor, 2×spread), with floors of 5% for time and 1% for peak memory. There is one automatic repeat for borderline results. Blocking metrics include mean and p95 frame interval, S2 `game_step_ms`, CPU submit, S3 `ecs_tick_ms` and peak working set. `r61-s2-physics` has an absolute 1 ms/tick limit. `r62`, `r15` and `r23` replays check parity.

**Missing at baseline.** All performance tests were `excluded`. There is no automated CPU performance profile, isolated measurement of boundary cost, animation load scene or hardware GPU performance measurement on Linux CI. Manual GPU timing uses the Windows RTX 4080 SUPER. Some scenarios fail on another GPU. This motivates starting with P0.

**Selecting checks.** Changes to loading, persistence and selection exercise the affected operations and export. A change to frame execution requires paired timing under the same load. Animation path changes need MF-0.3 and a frame check at fixed clip time. At a milestone run the accumulated regressions for the affected paths. Bind results to the SHA and source snapshot. Use a broad catalog profile where it checks the task's criterion.

### Findings that can distort the baseline

- MF-X.1: `RapierStep::step` clones `Space` each tick (`simulation.rs:66`) and deserializes JSON per row.
- MF-X.2: `GraphDocument` clone and `asset_paths` rebuild each Custom tick (`game_host.rs:401-414`), deep copies in `GameWorker::publish`.
- MF-X.3: per-resolve SHA-256 over texture pixels and unbounded `ContentLibrary` caches.
- MF-X.4: JSON components and repeated serialization of inputs/events per node each tick (`systems.rs`).
- MF-X.5: single-threaded CPU environment baking and CPU shadow rebuilding upon scene changes (`shadows.rs:170`).

Take X.1 and X.2 after the two owner acceptances when supported by profiling. A physics optimization must preserve rollback of a late-rejected tick and retry with the same result.

## 9. Decisions that remain

Sections 6.1 and 7 record the decisions for the first two milestones. For a failed criterion use rule 6.2.10. Request a separate decision to change scope, loosen acceptance or start deferred work.

## 10. Original inspection scope

The plan's author and ten parallel readers recorded which files they read. Line counts are from `wc` at the time of inspection.

**Read in full, including tests unless qualified below.** `engine-core` (26 files, 22,035 lines) and `assets/engine-contracts/v0.4.0.json`. `game-host` (15 files), `host-services`, `engine-content`, `runtime-script` except the generated `freshness/audited_dependencies.rs` table, `custom-rust`, `ecs-spike` except `Cargo.lock`. `gameplay-arpg`, `project-g1`, `project-puzzle`, `example-two-arenas`, `game-kit` and `physics-rapier` including their READMEs. `player`, `editor-composition`, `game-ui`, `native-ui` and `project-tools` except the test portion of `asset_workspace.rs`.

For Editor, part 1 covered `game_ui.rs`, `app.rs`, `main.rs`, `host.rs`, `game_host.rs`, `engine_overview.rs`, `engine_profiles.rs`, `engine_profile_verification.rs` and smaller files. Part 3 covered `game_package.rs`, `distribution.rs`, `project.rs`, `authoring.rs`, `properties.rs`, `assets_*`, `material_*`, `render_settings_*`, `bench/*`, all verification files, `editor_benchmark.rs` and `ui_capture.rs`.

For `render-vulkan` the inventory covered `lib.rs, adapter.rs, compiler.rs, graph.rs, capabilities.rs, presentation.rs, exposure.rs, graph_memory.rs, graph_record.rs, lighting.rs, temporal.rs, materials.rs, environment_bake.rs, frames.rs, memory.rs, retirement.rs, shadow_projection.rs, profiling.rs, staging.rs, transfer.rs, meshlet_probe.rs, editor_spike.rs, window_diagnostic.rs` and four examples. The heads and tails of `resident.rs, geometry.rs, shadows.rs, environment_gpu.rs, culling.rs` were read in two passes. All HLSL in `assets/gpu` was covered (21 files in the second pass, with `custom_*`, `fullscreen` and `tonemap` read in the first). Build/CI covered all workspace `Cargo.toml` files, `ci.yml`, `claude-pr-review.yml`, `roadmap.yml`, `ci-routes.json`, `verification.json`, `verify.py`, `ci_plan.py`, `verify.sh`, `toolchain-manifest.json` and `engine-sdk.json`. The nine docs were `architecture`, `module-execution`, `engine-capabilities`, `optional-gameplay`, `shared-game-host`, `component-schemas`, `ecs-world`, `bench` and `product-roadmap-checks`.

**Production code read, test bodies sampled or omitted.**

- Editor part 2 skipped the test tails of `editor_workflow.rs` (3300–4185), `scene_view_ui.rs` (1505–3849), `panes.rs` (2200–3360, 3375–3490), `workspace_files.rs` (1202–2760), `dock.rs` (1385–2312), `canvas.rs` (860–1680), `area_drag.rs` (638–1124), `scene_tools.rs` (836–1366), and the test tails in `window_navigation.rs`, `native_windows.rs`, `native_dialogs.rs`, `editor_ui.rs`, `hierarchy_ui.rs`, `node_drafts.rs`, `inspector_drafts.rs` and `app_icon.rs`. `workspaces.rs`, `panels.rs`, `layout.rs` and `scalar.rs` were read in full.
- `project-tools/src/asset_workspace.rs` lines 2260–4913: test names only.
- `render-vulkan/src/vulkan.rs` (7,339 lines): 1–4850, 5700–6340 and 6840–7020 covered all production code. Test ranges 4850–5700, 6340–6840 and 7020–7339 were skipped.

**Other omissions.** For `runtime-script/src/freshness/audited_dependencies.rs` (114 repetitive generated entries), the author read the structure and first 80 lines. Excluded `crates/ecs-spike/Cargo.lock`, Russian README translations for Player, native-ui, host-services, physics-rapier and game-kit, `crates/render-vulkan/src/meshlet_probe.hlsl`, manifests under `crates/vendor/*` (vendored egui-ash-renderer and rfd, excluded by workspace decision), `crates/editor/src/r31_spike/` (feature only, no such directory) and binary audio fixtures. `examples/bench/s3_ecs.rs` is included via `#[path]` and was read only at the call site. `.agents/`, `.codex/`, `site/` and `tools/dxc` were out of scope. For `scripts/*.py` the inventory covered `verify.py`, `ci_plan.py` and part of `ci_workspace_tests.py`. Other documentation outside the nine listed docs and the earlier pass was omitted. The earlier pass included `AGENTS.md`, `engine-composition-direction.md`, `modular-runtime-progress.md`, `engine-profiles.md`, `extending.md` and selected R4–R7/V0.7 rows of `product-roadmap.md`.

Conclusions on the skipped test ranges rely on test names and production code. The original planning inspection included no builds or test runs.
