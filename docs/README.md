# ModuleEngine documentation

[English](README.md) | [Русский](ru/README.md) | [ModuleEngine](../README.md)

<a id="overview"></a>

## What is ModuleEngine?

ModuleEngine is a Rust engine with a native editor and a standalone Player. Engine defines the modules and authoring rules, and Project configures a game within them. [Modularity today](modularity.md) shows which implementations you can select or replace.

<a id="start-here"></a>
<a id="с-чего-начать"></a>

## Quick start

On Windows, use PowerShell, compatible Python, MSVC with the Windows SDK, and a Vulkan driver. Check the tools from the repository root as shown below. Follow the [setup guide](toolchain.md) to restore missing tools. On Linux, see the [host requirements](linux-support.md).

~~~powershell
.\scripts\bootstrap.ps1 -Json
cargo run --locked -p module-engine-editor
~~~

For a packaged Windows Editor, run `ModuleEngine.exe` from its directory. Choose **File → New Project → Empty scene** and an empty folder. Save and reopen its `project.json`. In Full, `ModuleEngine.exe --new empty <path-to-project.json>` creates the same template from the CLI. [First project and launch routes](editor-workflow.md#первый-рабочий-маршрут)

<a id="runtime-modules-and-rendering"></a>
<a id="runtime-модули-и-рендеринг"></a>

## Module authors

- [Choose an extension route](modularity.md)
- [Register a native implementation](extending.md)
- [Register systems and declare their access](module-execution.md)
- [Define authored data and fields](component-schemas.md)
- [Package an HLSL post effect](gpu-hlsl.md#post-effect-packages)

<a id="game-authors"></a>
<a id="editor-and-authoring"></a>
<a id="редактор-и-авторские-данные"></a>

## Game and content authors

- [Place objects and manage assets](scene-assets.md)
- [Compose a game and its schedule](editor-game.md)
- [Import models, textures and animation](content.md)
- [Choose Full, Team or standalone delivery](distribution.md)
- [Build and run Player](player.md)

<a id="contracts"></a>

## Contract reference

### Composition and runtime

- [Architecture and package boundaries](architecture.md)
- [Native module installation and Editor extensions](editor-extensions.md)
- [Engine and game responsibilities](engine-composition-direction.md)
- [How Editor classifies installed capabilities](engine-capabilities.md)
- [Inspect and select implementations](engine-overview.md)
- [World storage and commands](ecs-world.md)
- [Why Core uses Bevy ECS](ecs-storage-decision.md)
- [Shared tick and presentation](shared-game-host.md)
- [Optional physics step and queries](physics-rapier.md)
- [Game execution outside the UI](game-worker.md)
- [Root and nested graph format](graph-format.md)

### Authoring data

- [Scene files and hierarchy](scene-files.md)
- [Templates, authored scenes and Play copies](scenes.md)
- [Engine and Project settings](settings.md)
- [History and merge behavior](history-assets.md)
- [Asset identity and file operations](asset-workspace-api.md)

### Rendering and scripting

- [Vulkan paths and device coverage](hardware-tiers.md)
- [Programmable gameplay and render commands](custom-rust.md)
- [Custom state and Player workers](custom-state.md)
- [Reuse compiled Custom programs](custom-program-store.md)

### Game packages

- [Reusable gameplay contracts](gameplay.md)
- [Build and select optional game packages](optional-gameplay.md)
- [The independent puzzle example](puzzle-project.md)
- [Crate Garden authoring and play](g1-game.md)
- [Game-provided actions and editor tools](game-ui-tools.md)
- [Visual feedback for melee combat](combat-feedback.md)
- [Audio and persistence services](../crates/host-services/README.md)

### Editor interface

- [Reference for windows and dialogs](editor-ui-catalog.md)
- [Layouts for composition, Inspector and Assets](editor-ui-hierarchy.md)
- [Design research and open interface choices](editor-ui-design.md)
- [Geometry, input and design tokens](editor-ui-spec.md)
- [UI design and review workflows](editor-ui-skills.md)
- [Plan for clearer editor workflows](editor-clarity-plan.md)

### Build, delivery and benchmarks

- [Linux dependencies and verification scope](linux-support.md)
- [Profiles and project compatibility](engine-profiles.md)
- [Player build and feature options](../crates/player/README.md)
- [Licenses and attribution for packages](licensing.md)
- [Game acceptance scenarios](game-verification.md)
- [Benchmark scenes and comparison procedure](bench.md)
- [Diagnostics for normal Editor builds](editor-diagnostics.md)
- [Preserve and compare verification artifacts](artifact-maintenance.md)

### Status and plans

- [Implemented features and open checks](current-status.md)
- [Version and rebuild stages](product-roadmap.md#map)
- [Owner acceptance by stage](product-roadmap-checks.md)
- [Interactive roadmap and its source](roadmap-map.md)
- [Plan for native module contracts](modular-framework-plan.md)
- [Scope and gates for the game portfolio](portfolio-roadmap.md)
- [Agreed scope and gates for Crate Garden](g1-modular-plan.md)
- [Authoring and delivery goals for games](next-stage.md)
- [Accepted decisions and assumptions](decisions.md)
- [Open design choices](questions.md)

<a id="contributors"></a>
<a id="build-delivery-and-verification"></a>
<a id="сборка-поставки-и-проверки"></a>

## Contributors and agents

- [Repository working rules](../AGENTS.md)
- [Pick a verification profile](verification.md)
- [Understand which CI checks run](ci.md)
- [Independent review and evidence](review.md)
- [Record the review and results](review-template.md)
- [Run checks on the shared Windows stand](local-queue.md)
- [Work with the ModuleEngine assistant](assistant-workflow.md)
- [Reproduce and diagnose an engine defect](../.agents/skills/moduleengine-debug/SKILL.md)

<a id="stage-reports-and-historical-evidence"></a>
<a id="отчёты-этапов-и-исторические-свидетельства"></a>

## Archive

- [Dated status snapshots and evidence](status-archive.md)
- [Assistant workflow pilot](assistant-efficiency-20261017.md)
- [R0.2 benchmark series](bench-r02-20261121.md)
- [0.4.2 Player image and docking plan](release-042-plan.md)
- [0.4.1 anti-aliasing plan](release-041-plan.md)
- [0.4.1 verification](release-041-verification.md)
- [Editor UI implementation and checks](editor-ui-rollout.md)
- [P0 stabilization](p0-stabilization-20261017.md)
- [P0 finalization report](p0-finalization-20261018.md)
- [Initial GPU presentation](gpu-presentation-20261018.md)
- [Asynchronous GPU checks](gpu-async-20261018.md)
- [P0 continuation before asynchronous GPU](p0-continuation-20261018.md)
- [G1 foundation checks](g1-foundation-20261027.md)
- [G1 delivery checks](g1-delivery-20261027.md)
- [G1 foreground delivery checks](g1-verification-20261101.md)
- [G1 engine assessment](g1-engine-assessment.md)
- [Game stage 0.4](release-v04.md)
- [Menu and project workflow milestone](release-ui.md)
- [Scene and Assets milestone](release-scene-assets.md)
- [0.4 stability audit](stability-audit.md)
- [Modular runtime migration](modular-runtime-progress.md)
- [Early Linux verification](linux-support-20261015.md)
- [Desktop stalls during launch](desktop-stalls-20261015.md)
- [Review and Custom fixes](review-fixes-20261016.md)
- [Follow-up review fixes](postfix-p2-fixes-20261016.md)
- [PropertySchema and Inspector fixes](remaining-authoring-fixes-20261016.md)
- [File-dialog and Save As fixes](dialog-path-fixes-20261016.md)
