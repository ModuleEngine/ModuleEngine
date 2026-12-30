<a id="формат-проекта-04"></a>

# Project Format 0.4

[English](graph-format.md) | [Русский](ru/graph-format.md) | [Documentation](README.md)

GraphDocument is UTF-8 JSON; the current `schema_version` is **4**. Normal Open
requires the current schema. Versions 1–3 require the explicit **Migrate copy**
route; opening does not migrate or overwrite the original. Unsupported versions
reject. An external authored project additionally uses `scene_storage_version: 1`
and scene bindings instead of embedded bodies; [scene files](scene-files.md)
defines that separate container and the hydrated in-memory representation.

<a id="документ"></a>

## Document

| Field | Contents |
| --- | --- |
| schema_version | Document format version. |
| name | Project name. |
| root | Root Graph. |
| shader_sources | Map of source_id → full HLSL text. |
| asset_manifest | null or a resource manifest with relative paths and SHA-256. |
| module_versions | Map of module ID → exact version of the installed implementation. A mismatch or missing declared module produces an error; this is an implementation pin, not an independent ABI version. Automatic selection of compatible versions is absent. |
| engine / project / properties | Authored module/exposure settings, permitted Project controls, and active/inactive PropertyStore. |
| game | null or GameProject: entry_scene, scenes, prefabs, execution, and audio_cues. Old graph projects are read with game:null. |

An ordinary Graph has nodes and edges arrays. A Node contains id, module, label, position:[x,y], params, and an optional subgraph. A node identifier is unique within its Graph; nested areas have their own IDs. An Edge specifies from_node/from_port/to_node/to_port. Editor geometry does not define legacy/render execution order: connections determine it. A separate game ExecutionGraph defines stages/nodes in explicit order; its after and typed resource bindings are checked against this order, while canvas positions are saved separately.

Unknown fields in fixed document, graph, node, and edge objects are rejected so that typos do not disappear on resave. params stores arbitrary JSON; the executor of a particular module restricts its permitted keys.

<a id="настройки-и-поля"></a>

## Settings and Fields

engine contains initialized, enabled_modules, and exposure {parameters, variants}. It belongs to Engine. project contains parameters, variants, and rules; these are permitted Project values/conditions. properties contains active, inactive, and detached_components. active/inactive have global, modules, objects, and components; the presence of a component map means the object participates. Inactive data is not passed to runtime. See [settings](settings.md) for details.

The personal area layout is outside GraphDocument: it is saved in `.user/<profile>/<workspace>.json`. Rust code and its editor layout belong to the standalone native game project, not to graph parameters.

<a id="контракты-и-проверка"></a>

## Contracts and Validation

The ModuleRegistry contains ModuleDescriptor: ID, name, description, inputs, and outputs. PortDescriptor defines name, data_type, and required. Root port compatibility is based on exact type matching. An input receives at most one connection; required inputs must be connected. Unknown modules/ports, duplicate IDs, cycles, types, and nested interfaces are checked. An unknown module remains in the document with diagnostics.

A composite module declares external ports and internal interface.input/interface.output. Their params specify port and type. Interfaces must match the external contract. Vulkan additionally checks format, semantic, extent, samples, access, and shader implementation. A typed connection alone does not prove the existence of an executor for an arbitrary architecture.

<a id="legacy-и-gpu-маршруты"></a>

## Legacy and GPU Routes

The retained legacy Runtime requires exactly one viewport.output. Its frame must come from a registered renderer; the renderer's scene must come from scene.extract, and the adapter's world from a registered WorldProvider. Built-in worlds: world.objects and world.ecs. The external API allows a third world or another renderer to be added through source code. The current Player GameHost validates this external blueprint and requires an installed render.vulkan with a nested graph; its game simulation runs separately through game.execution.

The scalar graph supports `scalar.value` and `clock.time`. An unconnected branch does not execute; warnings report such fragments. `custom.rust` and `custom.rust.update` are retired: decoding or validating either ID fails, including nested graphs and saved execution schedules. A nonempty legacy `custom_sources` map is refused without changing the original. An empty map is accepted only as reader compatibility and is omitted when serialized. HLSL, unknown parameter/component data and unrelated namespaces are not reinterpreted. See [native game code](native-game.md).

render.software3d executes only the established internal input → render.rasterize → output route. render.vulkan executes supported gpu.* passes in a nested subgraph. The complete pass contract and an example params.manifest are in [GPU/HLSL](gpu-hlsl.md).

<a id="авторские-сцены-и-общее-исполнение"></a>

## Authored Scenes and Shared Execution

game.scenes contains named AuthoredScene entries with AuthoredObject: object (ID/parent/local Transform/color), prefab, components, overrides, and references. game.prefabs contains color/component defaults; field overrides use dot paths, such as health.maximum. Play uses a resolved copy with active components without changing the source. The complete format is in [scenes.md](scenes.md).

game.execution contains resources {name,data_type,external,initial} and stages {name,nodes}. SystemNode contains id, module, params, bindings, and after. This uses SystemRegistry with real ExecutableSystem factories and a state schema; stages execute in saved order. The new game-project.json has no legacy scalar/value/clock controllers: actor fields and game systems define movement. Contract examples: [module-execution.md](module-execution.md); the UI draft behavior is described in [editor-game.md](editor-game.md).

<a id="сохранение-и-совместимость"></a>

## Saving and Compatibility

The file API can save a syntactically valid native document with a nonexecutable graph for later repair; saving does not promise executability. Ordinary Graph/File edits the document itself. The game execution editor keeps an incomplete draft outside Save/Export until Apply succeeds. Authoring rejects an invalid scene as a whole. Retired Custom inputs are refused before following external scene paths or writing project files; they are not migrated by deleting their sources.

The explicit format-1/2 decoder supplies defaults for fields absent from those historical schemas (`shader_sources`, `module_versions`, `asset_manifest`, `engine`, `project`, `properties`). This does not authorize ordinary Open or Save to upgrade a project. Migration works in a copy and keeps the original bytes; it does not replace Software3D with Vulkan or install absent native implementations.

Explicit Migrate copy validates known source versions and the shipped target contracts before publishing a separate format-4 document. Unsupported active modules/versions refuse the candidate; unknown inactive payloads remain opaque. Ordinary Open, Save, Play and export never fill or update missing pins. A format conversion does not install native code or silently change an old project's world/render architecture. Retired Custom sources and node IDs are refused, not converted into an empty native system.

A new incompatible version requires explicit migration or a new ID. A third-party version resolver and dynamic plugin installation are not implemented. Team separately validates the frozen [distribution](distribution.md) blueprint, so editing permitted Project data does not permit rewriting the architecture.
