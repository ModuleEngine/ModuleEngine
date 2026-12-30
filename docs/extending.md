<a id="добавление-модуля"></a>

# Adding a module

[English](extending.md) | [Русский](ru/extending.md) | [Documentation](README.md)

Choose an installed provider or add a new one in a native source build.
Full with verified sources can change the Engine's bindings and schedule.
Team can author permitted Project values against the frozen composition.
Both export the selected game through the [matching Player variant](engine-profiles.md#windows-player-export).

A compatible HLSL post-effect package can be applied in Full without rebuilding
the application. A native Rust provider, such as Bone sway, needs static
registration and an application build. Game-owned code uses a separate pinned
Cargo project; see [native games](native-game.md). No source-backed Custom
compiler or visual Rust execution path is installed.

## Where to start

| To add | Contract or example |
| --- | --- |
| Pose solver | [`animation.pose@1`](content.md#animation-pose-contract) |
| Post effect | [HLSL and `pass.json` package](gpu-hlsl.md#post-effect-packages) |
| Executable system | [System descriptor and factory](#общая-исполняемая-подсистема) |
| Physics provider | [Step and query contracts](module-execution.md#physics-provider), [Rapier](physics-rapier.md), [axis-aligned boxes](physics-rapier.md#axis-aligned-box-physics) |
| World | [World provider](#третий-мир) |
| Renderer | [Factory registration](#другой-renderer) |
| Service | [Service registration](../crates/player/src/install.rs) |
| UI tool | [Editor extension installation](editor-extensions.md#r41-editor-extensions) |

The [two extension samples](extension-samples.md) show how to enable, save,
reopen, export and disable an external HLSL post effect and the statically
installed Rust Bone sway provider. The Windows reference package checks passed.
V0.7.1 still requires a developer unfamiliar with the samples to follow the
guide unaided. See [MF-7.4 verification](https://github.com/ModuleEngine/ModuleEngine/pull/157).

<a id="общая-исполняемая-подсистема"></a>

## Shared executable subsystem

Implement ExecutableSystem::step and, when needed, initialize/stop/validate_tick/commit_tick/rollback_tick. Register SystemDescriptor together with a factory through SystemRegistry::register. The descriptor defines state_schema, typed ports, preceding requires and components consumed by the system. Add a SystemNode instance to game.execution with explicit bindings/after and authored stage order. The executor itself does not check the new module's name in a special branch.

Instance state resides in the supplied JSON, and access to world/input/events is checked by the corresponding SystemContext helpers. Other data uses typed named ResourceStore envelopes. Connect the registry to GameSession::new_with_registry; Player/editor receive their native registrations through the composition root. GameSession::new_with_world_factory is provided for a third independent authored-game store. Compilable example, lifecycle and transaction boundaries: [module-execution.md](module-execution.md); scene format: [scenes.md](scenes.md).

[Declare the system's ECS access](module-execution.md#system-access). Submit independent work through [`jobs@1`](module-execution.md#jobs). The stock provider runs jobs sequentially, and the authored graph determines system order.

<a id="третий-мир"></a>

## A third world

A ready standalone example is [`examples/third_world.rs`](../examples/third_world.rs):

~~~powershell
cargo run --locked -p module-engine-core --example third_world
~~~

The command matches the target declared in Cargo. Verification of this guide did not include running it.

The example registers world.pyramid and replaces the world node's module in the legacy demo_document. The renderer receives the same SceneSnapshot: a new storage model does not require changing the software renderer. A saved game needs an editable world store with portable WorldObject/commands; a read-only demo snapshot alone is not yet an authored GameSession.

For your own world:

1. Implement WorldProvider::step(dt, speed) and snapshot(). The provider owns the state and storage model; the renderer receives only a snapshot.
2. Create a descriptor through world_descriptor(id, label, description) and call registry.register_world(descriptor, factory). The factory receives node.params.
3. Replace the existing World node's module, preserving its external connections.
4. To support native game updates, implement WorldObject reading and transactional WorldCommand application. The default implementation explicitly rejects editing while retaining rendering support.
5. Assign an implementation version through set_module_version for an independent release and check old projects.

Standard boundary: optional speed:Scalar/commands:WorldCommands → world:World. Object IDs must be stable; their local Transform and parent retain a shared meaning for both world models.

<a id="другой-renderer"></a>

## Another renderer

`FrameRenderer::render` takes a `SceneSnapshot`, `Camera`, dimensions and
`RenderOverrides`, and returns `Result<Frame, RendererError>`. `backend_name`
describes the active backend, and `validate_overrides` checks the commands.
`Frame` provides an RGBA8 image and measured `RenderStats`.

`ModuleRegistry::register_renderer(descriptor, factory)` uses the default
adapter. Use `register_renderer_with_adapter` to declare additional renderer
capabilities. The factory has the signature
`Fn(&Node, &GraphDocument) -> Result<Box<dyn FrameRenderer>, RendererError>`
and must be `Send + Sync + 'static`. The descriptor requires a `scene:Scene3D`
input and one `frame:Frame3D` output. It can declare `commands:RenderCommands`
for control. The factory receives the node and the entire document, including
the nested graph and sources.

The adapter declares the supported optional operations. See the [Software3D example](modularity.md#software3d-in-the-renderer-slot)
for a CPU snapshot renderer with a fixed pass route. Its integration tests cover
frame parity, unsupported operations and preservation on rejected pass edits.
See [MF-7.3 verification](https://github.com/ModuleEngine/ModuleEngine/pull/155).

Editor and Player use the [same catalog](../crates/player/src/composition.rs). The stock [`install_vulkan`](../crates/player/src/install.rs) installs a factory, adapter and pass descriptors. In a custom native application, register the factory with `composition_with` before metadata synchronization. For a stock build, wire the renderer into the shared catalog. [`scripts/native-packages.json`](../scripts/native-packages.json) defines native features and adapters. [`editor-composition`](../crates/editor-composition) installs editor extensions. Check consistent renderer selection and `module_versions` enforcement in CLI, UI and export.

<a id="новый-gpu-проход"></a>

## A new GPU pass

For a custom effect, gpu.custom is usually sufficient, without a new Rust package:

1. Copy a similar shipped HLSL template into shader_sources under a new source_id.
2. Declare PassManifest: stage, entry, inputs/outputs, parameters and, when needed, vertex_entry/raster_mode/workgroup.
3. Connect only matching format/semantic/extent/samples. For example, an HDR filter must precede tone map, and an LDR filter must follow it.
4. Follow the descriptor/push constant/vertex ABI and reflect any new resources in the manifest.
5. Apply HLSL, check the effect in the frame and a compilation error that preserves the last working version.
6. Register external files/includes, export and rebuild the package.

For a permanent built-in pass, add the source to assets/gpu, the descriptor and builtin_manifest/source to module-engine-vulkan, then scheduler execution/validation. A contract change without a new ID requires explicit graph migration.

<a id="новый-вид-визуального-rust"></a>

<a id="a-new-visual-rust-construct"></a>

## Native source changes

Implement new native behavior in its owning Cargo package, register its exact
system/schema contracts and rebuild the selected application. There is no
text-to-command-graph editor or hot compiler. Keep authored documents separate
from code and use explicit compatibility/rebuild decisions when APIs change.
See [native games](native-game.md).

Useful extension checks: effects on real snapshots/pixels, rejection of an invalid contract before state changes, text/position preservation and export without dependence on the original absolute path. General tests do not replace this verification.

<a id="вклад-typed-настроек-модуля"></a>

## Contributing typed module settings

`ModuleDescriptor.properties` contains `PropertySchema`. The `motion_property_module` function in [`engine-core/src/settings.rs`](../crates/engine-core/src/settings.rs) declares `game.motion.speed` as a `Number` with range `0..=8`, default `1` and scope `Component {component:"game.motion"}`. The retired demo controller read this property. In an authored game, components with a [`ComponentSchema`](component-schemas.md) are stored separately in the scenes and templates in `game`. Game system descriptors determine which components are active.

For your own contribution:

1. Define stable namespaced module/field/component IDs, PropertyType, default and scope. Number bounds are inclusive; Text is limited by UTF-8 bytes.
2. Declare requires_modules/components. Do not tie visibility merely to a descriptor's presence in the palette: a field needs an actual active module and participant.
3. Register the descriptor through register_module; a field-only feature may have empty inputs/outputs. Provide a real implementation for runtime behavior; the descriptor does not create it itself.
4. Add the feature to engine.enabled_modules or connect an executable module. attach_component(document,registry,object_id,component_id) adds participation; reconcile_properties moves disabled values into the archive and restores compatible ones.
5. Native applications call `resolved_properties(document, registry, live_ids)` for active values/defaults. Game systems use their registered `SystemContext` component/resource access; inactive archives stay outside the runtime projection.
6. For Project renderer control, Engine defines ExposedParameter targets/ranges and VariantGroup. Native Host settings requests must pass the same renderer policy; limiting only a widget is insufficient.
7. Verify the actual gameplay/GPU effect, absence of the field for a nonparticipant, detach/restore, bad value refusal and Team export without inactive data. Rebuild native sources and deliberately update the source manifest/implementation pin.

The dynamic Number/Boolean/Enum/Text UI is shared and needs no separate panel for each field. The Networking descriptor in tests checks participation/dependencies; it is not a networking implementation.
