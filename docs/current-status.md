<a id="текущее-состояние-moduleengine"></a>

# Current ModuleEngine Status

[English](current-status.md) | [Русский](ru/current-status.md) | [Documentation](README.md)

**29 November 2026.** The [Cargo workspace version](../Cargo.toml) is `0.4.0`. The owner closed milestone 0.4.2 on 17 November. The current priority is the [R engine rebuild](product-roadmap.md#rebuild). R1–R5 and the [recorded R6 scope](product-roadmap.md#r5-r6-acceptance) are accepted. No later roadmap task has started. The 0.5 technical checkpoint has passed. Implementing 0.5 still requires the owner's separate approval. The [roadmap](product-roadmap.md#map) tracks stage decisions separately from the version printed by Editor and Player.

The Release Player provides an uncapped preset benchmark with Immediate window presentation and real-time fixed-step simulation. See the [Player command and measurement boundaries](../crates/player/README.md).

Editor and Player use the shared Vulkan shell. The root and detached windows present Scene and Game graph images on the same device. On CPU Vulkan, the interactive shell lets the UI submit a completed image before more work from its producer. The [Player contract](player.md) describes the wait limit, image lifetime and diagnostic checks. The [Windows startup benchmark](bench.md#editor-first-frame) compares the first visible Editor frame with a rebuilt reference. The [paired S1/S2 result](evidence/r26-player/README.md) records the effect of native window pacing against R0.6.

<a id="цели-и-границы"></a>

## Goals and boundaries

- **Editor builds.** The default Editor links ARPG, Puzzle and G1. The same shell builds without games or with a selected game. One package table drives the stock Cargo and registration wiring. The CLI lists installed templates in `--help` and creates projects through `--new <template>`. The [composition contract](editor-extensions.md#r41-editor-extensions) describes build flags and package registration.
- **World.** R1.8 completed the Bevy-backed ECS storage change within its accepted performance bounds. Core owns stable IDs, the fixed-tick schedule and rollback. Object remains a compatibility provider. The Editor world controls resolve installed defaults from the registry and operate on the connected world. An explicit replacement records `world.store@1` in the [Engine profile](engine-profiles.md). ARPG can borrow the native `actor` projection while authored and portable values remain exact JSON. Its [native tick frame](shared-game-host.md#native-module-data) can stay typed across Rapier and Custom Rust. GameHost extracts the retained render scene from the accepted world. R1.9 supports [batch edits of transforms and one named JSON component](ecs-world.md#r19-batch-motion). See the [R1 record](product-roadmap.md#rebuild-r1) and [ECS contract](ecs-world.md).
- **Renderer.** R2.4 is accepted on the recorded reference. The stock path uses retained GPU scene data, frustum culling and indirect draws on qualifying Vulkan devices. With a sampled D32 attachment, a current-frame depth seed also enables Hi-Z rejection. The measurements and their limits are in the [R2.4 receipt](evidence/r24/README.md). R2.5 derives image barriers and shares memory across disjoint transient lifetimes. In the [matched S4 check](evidence/r25-s4/receipt.md), Forward and Deferred match the reference pixels and use 43.48% and 51.85% less graph image memory per slot.
- **Review follow-up.** RV-A, RV-B and RV-C are complete in the roadmap. Scene and Play follow the connected provider. History retains opaque authored data while checking required files. Linked-template drafts survive selection changes. The [ARPG tick trial](evidence/rv-c-arpg/README.md) with 20 live enemies supports the recorded [R6 decision](decisions.md#rv-c-arpg-tick). [RV-D scope](product-roadmap.md#rebuild-rv-d) records separate maintenance criteria.

<a id="реализовано"></a>

## Implemented

- **Implementation choice.** In checked Full, [Engine Overview](engine-overview.md#alternatives) lists world and renderer options, post-effect package versions, and pose providers for the selected model. The connected world switches in the catalog. Graph and Inspector remain the authoring tools for post effects and pose providers.

- **Editor.** Full with verified sources can change Engine and Project. Team freezes the architecture and allows only the exposed Project changes. Scene, Hierarchy, Inspector and Assets edit the authored project. Game runs a separate Play copy. See [editor workflow](editor-workflow.md) and [distribution](distribution.md).
- **Mesh shader experiment.** On the fixed S5 view, the original Tier B prototype reduced the median run mean GPU graph time from 4.552 to 2.461 ms. Meshlet preparation took 15.93 seconds. R2.4 is the production path. See the [source-bound comparison](r81-s5-meshlets.md#r81-result) and [decision](decisions.md#r81-meshlet-prototype).
- **Vulkan editor prototype.** Both painters drew the Editor root on an R2 device and met the timing and text criteria at native 100% and 150% DPI on the Windows reference machine. The R3.2 shell starts with the library painter. See the [measurements and captures](editor-vulkan-spike.md#r31-results).
- **Physics.** An optional [Rapier step](physics-rapier.md) supplies `physics.step@1` and `physics.queries@1` at 60 Hz. The solver reads native rigid body and collider projections and restores rejected ticks from periodic checkpoints. Scene draws geometry through the scheduled provider and Player selects its native feature from the authored schedule. Editor can be built with all three games and without Rapier. Two Arenas uses the installed physics option or planar obstacle checks. Crate Garden keeps its grid rules.
- **Audio.** The optional [audio service](../crates/host-services/README.md#concurrent-wav-music-and-effects) keeps legacy `audio.wav` requests and uses Kira with CPAL output on Windows and Linux. Service manifests declare versions, peer dependencies and slots. Player preferences use the installed storage provider, currently the versioned JSON service. WAV, OGG/Vorbis, MP3 and FLAC clips support independent bus gains, fades and spatial emitters.
- **Math and dialogs.** CPU matrix operations use `glam`, with the existing row-major renderer/SDK boundary. The editor's native file and folder pickers use `rfd` on Windows and Linux. See the [editor workflow](editor-workflow.md) and [desktop check](verification.md#native-pickers).
- **glTF animation.** The importer loads joint hierarchies, inverse binds, skin weights and TRS tracks. GameHost evaluates the selected native pose provider and deforms vertex positions on the CPU. On supported indexed Vulkan paths, Player retains static meshes and rewrites the vertex range of each changed CPU pose. Existing scenes loop the first applicable glTF clip. Full can select installed providers and Player uses the saved selection. The Khronos playback check covers CesiumMan and Fox alongside the static crystal. See [content and verification](content.md#gltf-animation).
- **Surface materials.** Stock Vulkan paths support metallic/roughness factors and maps, alpha mask and blend. Selecting a material opens its editable properties and a live draft sphere in Assets Details. Vulkan Player exports the source maps and derived BC7/BC5 mip chains. Retained comparison reuses shared texture identity and compares separate images by value. [Material contract](content.md#surface-materials).
- **Lighting.** Vulkan publishes directional, point and spot lights through the shared ECS schema. Stock Forward and Deferred use clustered culling for local lights. The Engine author can choose Lambert for direct surface lighting. Existing graphs use GGX by default. [Light contract](gpu-hlsl.md#punctual-lighting).
- **Shadows.** The optional Vulkan `light_shadows` component enables four sun cascades and a local-light atlas with PCF. The Engine author can choose a shorter directional range for the graph. Retained frames reuse unchanged tiles and caster vertex ranges, including static buildings alongside a posed character. Atlas updates appear in GPU timings. [Shadow contract](gpu-hlsl.md#shadow-maps).
- **Environment.** Stock Vulkan paths can shade the scene from a Radiance HDR panorama or a physical sky, using diffuse spherical harmonics and prefiltered specular IBL. [Environment contract](gpu-hlsl.md#environment-lighting).
- **HDR and antialiasing.** Vulkan supports optical exposure, automatic exposure, bloom and ACES or AgX. The optional temporal graph reprojects camera and rigid-object motion. The existing FXAA profile remains available. [Render contract](gpu-hlsl.md) and [S4 motion check](bench.md#r55-checks).
- **Module contracts.** Core validates named contract majors and ABIs with shared manifest types during module registration and post-effect loading. File Apply and Save validate draft bindings before changing authored state. Existing project and package formats retain their exact pins. See [installation and activity](editor-extensions.md#installation-and-activity).
- **Batch work.** Systems can submit independent work through [`jobs@1`](module-execution.md#jobs). The native composition binds the provider. The stock provider works sequentially and ARPG uses it for target selection.
- **System access.** ARPG, Rapier and Puzzle declare their ECS access at registration. An opt-in verification build checks bound write ports and component writes inside each system node and rolls back a rejected tick. [Execution contract](module-execution.md#system-access).
- **Post-effect packages.** A verified Full Editor can replace a compatible HDR color compute pass in place with an exact asset-folder version. The authored shader snapshot follows the Vulkan export path into Player. [Post-effect contract](gpu-hlsl.md#post-effect-packages).
- **Stock Vulkan passes.** Build-time JSON manifests supply pass registration, plan preparation and the runtime roles for renderer-owned shader conventions. Full and Team inventory the manifests, and Player embeds them. [Render contract](gpu-hlsl.md#редактирование-в-engine).
- **Vulkan shaders.** Runtime pipeline preparation and Player export use the same stock sources and fixed entry points. Export derives shader variants from prepared passes. The versioned SPIR-V key is stable across compatible Rust builds. [Shader cache and sealed Player](gpu-hlsl.md#заранее-скомпилированный-player-и-кеши).
- **Delivery.** Installed renderers declare the shader cache, baked textures and tools used in export. Host resolves the installed `script.runtime@1` provider for scheduled Custom, Player packages the selected workers, and the Windows Release Editor shipped in Team uses reproducible linking. Player uses built game logic and SPIR-V. Crate Garden has ten levels and a Windows acceptance record on the reference machine. Two Arenas is the technical ARPG example. See the [Crate Garden receipt](archive/g1-verification-20261101.md), [game authoring](editor-game.md) and [Player](player.md). New interactive and exported Custom workers use Cargo dev with `opt-level = 1` by default. On Windows, Custom program reuse checks the default Cargo configuration under an absolute user profile. [Custom program store](custom-program-store.md)

A [scheduled Custom Rust Update](custom-rust.md#ecs-inputs-for-scheduled-rust-update) can declare the ECS inputs it reads. Existing sources without a declaration receive the full ECS view.

<a id="открыто-и-не-подтверждено"></a>

## Open and unconfirmed

The rebuild roadmap records planned renderer, editor, physics/audio and animation work. A clean-machine G1 delivery and independent author handoff remain open. Linux CI uses software Vulkan. Hardware Linux, physical input/scanout, new cold-start measurements and the ARPG frame-rate target each need their own evidence. See [Linux support](linux-support.md) and the [owner check cards](product-roadmap-checks.md).

<a id="как-выбирать-доказательства"></a>

## Choosing evidence

Use the source SHA, artifact hashes, target, features and limits in each receipt. The [status archive](archive/status-archive.md) preserves the dated historical reports and original paths of local evidence.

<a id="маршруты-проверок"></a>

## Verification routes

The [local Windows queue](local-queue.md) records verification against a committed snapshot and serializes heavy jobs on the shared stand. The [perf-cpu profile](verification.md#perf-cpu) records native Release timing probes. The [module data baseline](verification.md#mf-02-baseline) compares the JSON and typed routes on the same counter graph. The [MF-3b receipt](evidence/mf-3b.5/README.md) records the paired S2/S3 and CPU results. The [Vulkan baseline](bench.md#mf06-vulkan-baseline) records native S4, R5.2, R5.3 and standalone renderer workloads. The [MF-5.9 measurements](bench.md#mf59-vulkan-recording) locate the pipeline-key cost during frame recording.

Documentation-only PRs run link and bilingual roadmap checks and build both map pages. For source changes, [CI](ci.md) runs the full workspace, a separate minimal Player build and test, and the Editor/Player feature-subset builds on Windows and Linux. Strict Clippy also covers the default Release Editor, where CI checks that `--self-check` reports the feature requirement. Changes to executable sources add native and package checks. For local work, start with the [verification profiles](verification.md#profiles) and inspect the plan for the affected contract.
