<a id="авторские-сцены-и-граф-игровых-систем"></a>

# Authored scenes and the gameplay system graph

[English](editor-game.md) | [Русский](ru/editor-game.md) | [Documentation](README.md)

Open **File → New Project → Empty scene** or **Two arenas example** and choose a separate new/empty folder. The authoring windows are **Scene / Hierarchy / Inspector / Assets**; for Play, open **Windows → Game**. The folder may be inside the engine installation's `projects/` or `outputs/`, but not inside copied assets. A new game project uses the current Engine architecture; choosing **Don't save** for New uses its last saved version. New projects keep scenes in independent [scene files](scene-files.md), referenced by the project. Ordinary Save preserves an old inline project until explicit conversion. Play changes never enter authored source. See [Scene and Assets workflow](scene-assets.md) and [menus and saving](editor-workflow.md).

Save As transfers the authored scene, prefabs, overrides, disabled data, and the entire `assets/` library with declared dependencies. Confirmed replacement of an existing destination file retains backups of its metadata; conflicting assets are not replaced. Cancelled or failed opening/creation of another project preserves the current work. **Check Project** and export after **Use saved version** use the on-disk version, while the unsaved scene and drafts remain in the editor.

On first launch, Project creates the Scene / Hierarchy / Inspector / Assets layout. An old personal layout migrates while retaining splitters and views; former Project Viewport/Tree/Components become authoring windows, and a single old Game becomes the new default layout. Windows activates an open area of the required type or adds it next to the active area. Personal layout is not part of exported architecture. An empty scene uses the existing preview camera and renderer lighting; this template creates no separate authored Camera/Light components.

<a id="сцены-и-объекты"></a>

## Scenes and objects

Hierarchy selects the authored scene by its display name. The **…** menu and **File → Scene** own New/Open/Duplicate, entry selection and source-file rename/move/delete/conversion. Assets opens registered scenes with a double-click. Duplicate preserves local IDs, references and prefabs; its scene/source identity is new. Selected and entry scenes may differ.

Select an object in Hierarchy or Scene. Search includes matching ancestors; disclosures fold actual children. The **+** icon adds an empty object with a new nonzero ID. **F2**/context Rename edits its display name; an unnamed object uses its prefab identity or `Object <id>`. IDs and component details are in hover help. **Delete** on a focused object row or the context menu removes it and descendants as one validated Undo and clears remaining references to removed IDs. Text fields retain their keys. Transform/parent/color editing stays in Inspector and gizmos; invalid parent cycles reject as a whole. Gameplay actors remain roots.

**Play** starts a copy. The selected source game supplies its controls and help;
the generic Game pane only explains viewport focus. **Pause** retains and suspends
the runtime and source HUD; **Play** resumes. Authored changes and applying a new
graph require **Stop** — pausing does not replace stopping. Stop restores authored
positions and objects, showing the 3D author preview with `Press Play to run the
game`. It does not invoke an uninitialized live HUD or run a game tick to prepare
one.

**Restart** uses the shared `GameHost::restart`: the entry scene and native system states
are restored, accumulated render commands/overrides and asset-operation queues
are cleared, and current audio stops. A source key such as **R** may select a
game-owned action instead; follow that game's controls. The Game camera targets
the installed follow point again even when restarting while paused; its
yaw/pitch/distance are retained. Rebuilding the game or recreating the GPU is
unnecessary. This restart stays inside the game copy; returning to authored
editing requires **Stop**.

<a id="поля-компонентов-и-шаблоны"></a>

## Component fields and prefabs

The ordinary inspector uses the same installed module and component-schema catalog as project validation, execution, and export. It displays components of active systems, components declared by installed native system descriptors, and mesh/material when a renderer with the `Scene3D → Frame3D` contract is connected. Fields of an absent component do not appear as object settings. **+ Component from active modules** creates a draft from its schema defaults, including in an empty scene without examples or prefabs. Change fields and click **Apply fields**.

The source module's schema defines fields: numbers use its range, bool uses a checkbox, enum uses a list of allowed values, and text uses a length limit. A vector is edited through individual index fields. Object references offer objects in the current scene with required components; asset references offer Assets entries with allowed extensions, including extensions from third-party modules. An optional reference can be cleared to `null`. Fields account for declared dependencies on active modules and attached components. A new schema automatically enters this form; no separate Inspector branch per component is needed. The catalog and forms are created without GPU initialization.

Field names may contain the complete component namespace, such as `example.spin.speed`. Inspector writes actual component fields that the executable system reads after saving and reopening. The source-installed `example.spin` component is an example: its **Radians per second**, **Axis**, and **Enabled** control object rotation.

Inactive data remains in the authored project. Open **Advanced: components / overrides / references** to edit entire maps, add custom fields or add object references. **Apply raw JSON** validates the candidate before replacing the authored scene.

**Create template from selected** creates a linked prefab from the object's current resolved fields and color. Position, parent, ID, and references remain with the instance. The name field is optional: when empty, the editor chooses an available name. Other objects receive the prefab through the **No template / template name** list.

<a id="linked-template-drafts"></a>

**Linked template source** keeps a draft per template when you switch objects.
**Apply template defaults to instances** validates and publishes the selected
draft for all linked instances. A rejected edit remains available in Inspector.
If the authored template changed since editing started, discard the draft before
editing the new version. **Discard Inspector drafts** also clears drafts for
templates that are out of view. Saving, switching projects and closing require
you to apply or discard pending Inspector drafts.

Individual instance edits go into `overrides`. This instance sets its own health.

~~~json
{
  "prefab": "small-monster",
  "components": {},
  "overrides": {"health.maximum": 80.0},
  "references": {}
}
~~~

A new prefab maximum health therefore affects the other instances, while this one retains 80. Vector overrides use indexed paths, such as `material.base_color.0`: changing one coordinate preserves inheritance for the rest. **Inherit defaults** removes overrides and local fields of the selected component, restoring prefab defaults. Switching or removing a prefab preserves explicitly specified instance data; on removal, the current resolved appearance becomes ordinary object components.

<a id="свои-ресурсы"></a>

## Your own assets

Open **Windows → Assets**. The browser displays folders and files and supports search, filtering, previews, import, and file management. A model dragged into Scene creates a new object. A texture dragged onto an object's geometry assigns `material.base_color_texture`, preserving tint and other fields. Replacing an existing object's model is an explicit Inspector action.

**File → Import Asset…** or **Import…** in Assets opens the native picker for glTF/GLB, PNG/JPEG, or WAV. Models are copied with dependencies. Import does not assign an asset automatically: use drag-and-drop or Inspector. Import refreshes the index and previews. WAV is for game audio cues and is not a mesh/texture.

Import uses a separate folder to avoid overwriting existing assets. New assignments store `asset://ID`; old relative paths are compatible. **Refresh** rereads files and updates caches. Rename/move preserve IDs and known references. Saving, deletion, Undo, and trash rules are in [scene-assets.md](scene-assets.md).

Example data:

~~~json
{
  "mesh": {"path": "assets/models/demo_crystal.glb"},
  "material": {"base_color": [0.8, 1.0, 1.0, 1.0], "base_color_texture": "assets/textures/stone.png"}
}
~~~

Actual glTF, texture, and GPU-material ABI limitations are described in [content.md](content.md) and [gpu-hlsl.md](gpu-hlsl.md).

<a id="порядок-систем-и-typed-pins"></a>

## System order and typed pins

The **Gameplay Systems** window, titled Executable systems, is available to the Engine author. **Stages, order and declared resources** lists stages and nodes in exact execution order. **Earlier / Later** changes order; dragging a node on the canvas changes only its screen position. New stages, stage/node deletion, and typed resources are created here too. Palette adds an actually installed module to the last stage.

`after` consists of separate explicit constraints by instance ID. Moving does not erase them. Correct constraints in JSON or explicitly click **Replace after constraints with displayed linear order**: this command replaces the entire `after` set with a sequential chain. Type checking and checking resource reads before their first producer remain mandatory even after this command.

The canvas displays external resources and actual descriptor ports. A connection assigns a named resource to an input. Input reads the latest preceding value of that resource in authored order; ReadWrite then publishes a new one. This is a graph of named resources rather than a separately saved copy for each line. Create different resources for independent values. Incompatible types, missing ports, and attempts to connect an output to an earlier node are rejected.

The game schedule executes installed native `ExecutableSystem` implementations. Registered `SystemDescriptor` metadata declares ports, resource access, components and dependencies; an arbitrary `params.source_id` does not load code. Develop and build logic in a [separate native Cargo project](native-game.md); Editor edits permitted data and the schedule. Editor has no visual or text Rust source editor.

The selected node displays its JSON parameters and compatible resources for each
binding. While editing parameters, the node stays selected, even when following a
link from Engine Overview. **Update draft params** parses the text into the local
draft. **Reset params** restores just that field from the draft. In a narrow panel
open **Execution settings and text draft** to reach these actions.

**Text graph: resources / stages / bindings / params** exposes the complete
`ExecutionGraph`, including `initial`, bindings and `after`. Finish the parameter
edit before using **Load JSON into draft**. **Apply graph draft** stays disabled
while either text field has unapplied edits. **Discard draft** clears both fields
and all other pending graph changes.

~~~json
{
  "resources": [{"name": "input", "data_type": "GameInput", "external": true, "initial": null},
                {"name": "world", "data_type": "GameWorld", "external": true, "initial": null}],
  "stages": [{"name": "Controllers", "nodes": [{"id": "controller", "module": "game.input",
    "params": {}, "bindings": {"input": "input", "world": "world"}, "after": []}]}]
}
~~~

Changes initially live in a local draft: a required pin may be temporarily disconnected, a resource renamed, or several nodes restructured. **Apply graph draft** validates the full graph, source scenes, and whether an execution candidate can be created. Only a successful candidate replaces the document and runtime. An invalid candidate remains editable; the previous graph continues working. **Discard draft** restores the saved graph. Save/Export requires applying or discarding the draft before proceeding; an unfinished draft is not retained between editor launches. Opening another project and exiting treat it as unsaved work.

In the interactive editor, **Apply graph draft** prepares the selected Scene in the background. The current graph and its preview stay available until preparation and a final project policy check both succeed. The editor records the accepted graph as one Undo step and keeps the authored entry scene. If preparation fails, fix the draft and apply it again. Editing the draft, changing the project or stopping preparation cancels the pending application. A late result cannot replace a newer edit.

A link from [Engine Overview](engine-overview.md#composition-edit-v052) checks
the document, stage, node and module before selecting the target. **Delete
selected node** sits beside the selection even in a narrow area. **Back to
Engine Overview** opens the module card. Navigating preserves a compatible
draft. Resolve incompatible graph or text edits before following a link.

The installed-module list explains exclusions from the current Engine profile.
Excluded modules cannot be added from the list, canvas or draft JSON. Existing
nodes and unknown payloads stay intact. A malformed profile blocks additions.
A legacy project without a profile keeps the previous draft behavior and shows
unknown availability. Apply still validates the complete graph.

Undo/Redo, JSON application, checkpoints, and merge do not replace the document over an unfinished Gameplay Systems draft. First use **Apply graph draft** or **Discard draft**. Save checks for this draft before applying JSON so that another graph cannot destroy unsaved work.

Canvas coordinates are personal settings, written separately into `.user/full/game-systems-positions.json`; they are not part of the game's ExecutionGraph.

<a id="rust-custom-во-время-play"></a>
<a id="native-play"></a>

## Native execution during Play

Game logic belongs to a [native Cargo project](native-game.md). Editor has no Rust source selector, Apply Rust, Custom compilation consent or script-worker state migration. Projects containing executable legacy Custom Rust are rejected before opening, checking, migration or publication; original data is retained. Updating native code requires an explicit application rebuild and a new launch, rather than an implicit conversion of an old project.

In interactive Game and Player, one persistent `GameWorker` owns the actual `GameHost`: it runs native systems, commands, render submission and nonblocking GPU polling outside the UI. Editor reads the latest completed `Arc<GameSnapshot>` with game state, camera and `Frame`. Normal Vulkan uses an opaque GPU lease with empty `rgba`; software and explicit diagnostics retain CPU/readback pixels. Pending submission retains the last good image and its metadata but is not a completed frame. UI does not wait for the game tick or substitute an approximate world. The last image’s tick/revision and completion time remain separate from a new render error. The [historical GPU report](archive/gpu-async-20261018.md) applies to its own snapshot and does not establish current acceptance.

The worker checks commands between fixed updates and runs at most one tick per iteration; unprocessed time retains the total 0.25 s cap. A slow native tick slows simulation. Pause, Restart and Stop may await an already started tick on its owner, but UI does not join that thread. A failure retains the last accepted state and stops retries until explicit Restart. The former 150 ms Custom-call limit no longer exists: native code is trusted and does not run in a sandbox.

The input queue is bounded: movement/aim retain the latest value, while presses receive sequence numbers and are acknowledged after an accepted tick. A full queue returns the unaccepted packet to UI for retry. Restart begins a new epoch and cancels the old press queue. Replacing Game creates a separate actor and snapshot channel; a late result from the previous owner cannot replace the new world. Drop only signals shutdown; the owner retires native resources without a UI join.

After the window closes, `finish_after_ui` signals live owners and waits for them outside the UI loop without holding the registry lock. Completed owners leave the registry. This manages native game resources, not child compilers or script workers.

The Windows WAV endpoint has a separate owner ID. Late retirement of the old actor stops only its current voice and does not mute the new Game. Stop also sets an atomic retirement flag: an old tick checks it under the endpoint lock before starting late audio.

Synchronous `GameHost::step` and `GameSession::step` remain for CLI/tests with up to 15 catch-up updates. `--game-worker-check` uses an isolated registered native system for slow ticks, input ordering, Pause/Restart/Stop and retaining the last good frame on failure. This checks the actor/client contract, not FPS, OS presentation or input latency.

<a id="проверка-авторских-действий"></a>

## Verifying authoring actions

`cargo test --locked -p module-engine-editor game_ui::tests` checks scene duplication, linked-prefab creation, overrides after save/reopen, preservation of inactive data and tint when assigning a texture, restoration of a disconnected typed pin, and rejection of invalid order. A headless egui test draws the actual graph UI with an incomplete draft and checks that the saved document stays unchanged. This verifies UI behavior without claiming visual quality at every window size.
