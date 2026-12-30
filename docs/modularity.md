# Modularity today

[English](modularity.md) | [Русский](ru/modularity.md) | [Documentation](README.md)

The methods and limits below govern their stated checks. Historical series numbers retain their exact source revisions and conditions. Player preset headroom is measured uncapped with actual Immediate presentation. A report-correctness check does not establish a new speed baseline. The [roadmap](product-roadmap.md#map) owns acceptance status.

ModuleEngine lets a project choose implementations through shared contracts. A compatible post effect can come from a folder. A world provider or animation solver can switch among installed native options. Adding a native implementation requires building an application with that implementation. The saved project records the selection.

## What you can replace

**A** selects data or a manifest without rebuilding native code. **B** installs or changes native code at build time. **C** exposes an interface with stock callers that still constrain replacement. **D** has no general replacement boundary.

| Subsystem | Level | What you can do and where the boundary is |
| --- | --- | --- |
| Vulkan post effect | A | Select a versioned HLSL package for a compatible HDR compute node. [Package discovery and Apply](../crates/editor/src/post_effect_packages.rs) |
| Graph world | A installed, B new | Choose an installed world in Engine Overview. New `WorldProvider` factories compile into the catalog. [World selector](../crates/editor/src/engine_overview.rs), [registry](../crates/engine-core/src/registry.rs) |
| Renderer and route | A installed, B new, C route | Wire an installed renderer in the root graph. A new renderer needs a factory and adapter. Viewport route validation still defines the supported connection shape. [Registry](../crates/engine-core/src/registry.rs), [render route](../crates/engine-core/src/runtime.rs) |
| Skeletal pose | A installed, B new | Select glTF or Bone sway on a compatible rig in Full. Player builds carry the required native provider. [Pose catalog](../crates/animation-composition/src/lib.rs), [contract](content.md#animation-pose-contract) |
| Systems and physics | A schedule, B code | Author the order and bindings of registered systems. Install Rapier or [axis-aligned box physics](physics-rapier.md#axis-aligned-box-physics) through a build. [System registry and executor](../crates/engine-core/src/systems.rs), [Rapier installer](../crates/physics-rapier/src/lib.rs) |
| Jobs | B | Supply a `jobs@1` provider in the native composition. The stock provider executes submitted work sequentially. [Stock provider](../crates/engine-core/src/jobs.rs), [jobs contract](module-execution.md#jobs) |
| Audio and preferences | A settings, B code | Configure requests and settings for installed services. A provider for a service slot needs native installation. [Service manifests](../crates/host-services/src/manifest.rs), [installation](../crates/player/src/install.rs) |
| Components and tools | A values, B schemas and tools | Edit authored component values through installed schemas. New typed schemas and game-owned UI are native contributions. [Component registry](../crates/engine-core/src/component_schema.rs), [editor composition](../crates/editor-composition/src/lib.rs) |
| Shader compilation and asset import | D for general replacements | Authoring uses DXC and a finite set of import formats. DXC can be located on the machine. There is no general drop-in compiler or importer registry. [Shader compilation](../crates/render-vulkan/src/compiler.rs), [asset formats](../crates/project-tools/src/asset_workspace.rs) |

Game logic is implemented by statically registered native systems in a standalone Cargo project. The old Custom Rust nodes, node compiler, worker processes and code cache are retired; old authored inputs are refused without deleting their data. See [native game code](native-game.md). HLSL folder packages and installed scalar/world/render providers retain their separate contracts.

## Software3D in the renderer slot

The built-in registry installs `render.software3d`. The viewport route selects its factory through the composition and GameHost. Software3D consumes scene snapshots and produces CPU RGBA8 frames immediately for Scene and Game. Its internal graph uses the fixed input → rasterizer → output route. The adapter advertises no pass presets, material preview, portable render controls or shader precompilation. Retained scene input and polling for native presentation tickets return an unsupported-operation error.

The `contracts` profile runs the [Software3D slot integration tests](../crates/game-host/tests/software3d_slot.rs). They compare the diagnostic, Scene and Game frames byte for byte with direct rasterization of the same authored scene, check the unsupported operations, and verify that rejecting a pass edit preserves the accepted document, world and frame. The separate [Software3D parity check](local-queue.md#submit-and-retrieve-evidence) compares the Objects and ECS frames through Core Runtime after 120 steps.

## Replace a post effect from a folder

1. In a disposable Full project with verified sources, stop Play. Use an HDR `gpu.custom` node with the [post-effect ABI](gpu-hlsl.md#post-effect-packages). To create the same starting graph as the delivery check, use its `--post-effect-baseline` fixture on a verification Editor. [Fixture setup](../scripts/verify-post-effect.ps1)
2. Copy the [`b/1.0.0` and `b/2.0.0` example folders](../examples/modular-post-effect/passes/b) into the project's `assets/gpu/passes/b/`. In **Engine Overview → Alternatives**, click **Refresh**, then **Open pass** for the node.
3. In the node Inspector, choose each version from **Post effect package**. Check the changed effect with the same links and `gain`. Save and reopen to see the version retained. Export prepares SPIR-V for Player.

## Change a model's pose solver

1. In Full with both providers installed, import the [Wave rig](../examples/modular-post-effect/wave.gltf) and assign it to an object. Stop Play, select the object in **Hierarchy** and open **Inspector → Animation**.
2. Change **Solver** from **glTF clip** to **Bone sway** and tune the sway settings. Play to inspect the pose. Stop and switch back to check that each solver retains its settings, then save and reopen to verify the active choice.
3. Team can tune exposed settings on the existing provider. Full owns the provider choice and prepares the matching Player variant. [Editor route](engine-overview.md#alternatives)

The routes above follow the shipped fixtures and UI code. Verification of this page did not include replaying the manual steps in Editor. See [the post-effect and animation verification script](../scripts/verify-post-effect.ps1) for the scripted scenarios.

## Performance and limits

[Bench](bench.md#mf-03-animated-s2) describes the animated S2 baseline and matched inputs. [MF-3b results](evidence/mf-3b.5/README.md) separate the costs of component access, Rapier and typed frame transfer from full-tick timings. These checks characterize specific paths and workloads. Measure another provider with the same project, inputs and build settings before drawing a performance conclusion.

Native extensions use source builds and static registration. Folder packages use the fixed post-effect ABI. The system graph remains ordered, and `jobs@1` is a batch contract within a system. See the [framework plan](modular-framework-plan.md) for capabilities still proposed and [Adding a module](extending.md) for implementation entry points.
