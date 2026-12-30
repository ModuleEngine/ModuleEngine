<a id="история-объединение-и-ресурсы"></a>

# History, merging and assets

[English](history-assets.md) | [Русский](ru/history-assets.md) | [Documentation](README.md)

<a id="undoredo-и-контрольные-версии"></a>

## Undo/redo and checkpoints

The **History / Merge** tab works with GraphDocument snapshots: graph, HLSL, parameters, layout, manifests and authored game scenes/templates/execution. Undo/Redo and Ctrl+Z/Ctrl+Y restore the document. The editor retains up to 200 changes; a new edit after undo discards the redo branch. Pending File JSON must first be applied or cancelled. A local ExecutionGraph draft is not saved history until Apply succeeds.

For in-memory Undo and Redo, the editor checks the target document and asset references against the current project before moving the history cursor. On rejection it keeps the current revision and displays the validation error. A repeated key in a File JSON draft blocks both Apply and Save, even when two spellings decode to the same key or the last value matches the saved one. Correct the draft or cancel it before navigating history.

In-memory history belongs to the currently open document and resets when another file opens. Save checkpoint writes a complete snapshot to .history next to the project JSON. The entry name is unique; an existing version is not overwritten. Restore returns the document and itself becomes an undoable change.

The editor writes and synchronizes a temporary sibling before publishing the checkpoint under its final name without replacement. A leftover `.part` file is ignored. This procedure does not guarantee recovery after a power failure.

**Saved versions** shows up to 30 readable checkpoints, newest first. It reports unreadable JSON, non-regular entries and mismatched file names separately. Other checkpoints stay available. Resolve pending File JSON, Gameplay Systems, Inspector, material, module parameter and stateful tool drafts before **Restore**. Finish or cancel an open scene dialog first. The strict `CheckpointStore::list` API still reports a failed scan when any published entry is invalid.

Checkpoints reject repeated JSON keys, even in nested opaque data and when
different spellings decode to the same name. Restore and Merge finish their
admission checks before recording the accepted document. File history and
completed asset jobs validate before acknowledging an edit. A refused job
reports its rollback result and keeps the pending draft.

Assets-window operations, including import, folder creation, rename, move, file deletion and restoration, have their own history boundary even without a JSON change. Undo/Redo restore files and document together, checking current file contents before rollback; the result is saved. If an external tool changed a file after the operation, the editor refuses to overwrite it through history. A completed Move/Rotate/Scale gesture also creates one entry; Escape cancels an unfinished gesture.

A checkpoint or merge contains the document, not a complete historical snapshot of all files. Asset paths, IDs, hashes and dependencies are checked before application. A version with a missing file, old path after a move or deleted ID is rejected before document and history changes. Restore required files first through file Undo or the Assets trash. HLSL sources are not overwritten automatically when restoring a version. Details: [Scene and Assets](scene-assets.md) and [file-transaction API](asset-workspace-api.md).

Time, live object state, GPU resources, native game-process state and globals are not recorded. Restoring an authored document does not rewind Play. Legacy compatible edits may preserve an existing world; changing its contract creates a new one. Changing the authored game scene or shared ExecutionGraph requires Stop; compatible HLSL Apply has a separate live-state preservation contract. Native Rust changes require an explicit game build and the supported restart/update route; see [native game code](native-game.md).

<a id="diff-и-трёхсторонний-merge"></a>

A checkpoint, merge or file restore containing nonempty retired `custom_sources` or a retired Rust node is refused. The original checkpoint/report/files remain available. Replacing needed behavior in a native project is an explicit authoring action, not a history decoder migration.

## Diff and three-way merge

In the **History / Merge** tab, specify a common original version (base) and another branch's modified JSON (theirs); the current document is ours. Compare with current project shows change categories and paths. Prepare merge builds a MergeResult without writing the source files.

The prepared result belongs to the opened file and its authored revision. A later edit, Undo/Redo, successful Open or Save As to another file requires a new Prepare. Apply also checks the exact source document before changing the document or history. A failed Open or unchanged Save (including Save As to the same file) preserves the current candidate. Starting a new Prepare discards the preceding candidate even if the new preparation fails.

Graph nodes match by ID within their scope and edges by target node and input. Different reconnections of the same input conflict. Nested graphs follow the same rules. Object fields in separate scene or template maps can merge independently. Nonoverlapping HLSL lines merge. Overlaps produce a source conflict.

For concurrent edits to `game.scenes[*].objects`, Merge matches whole objects by unique nonzero ID. Deleting one object can coexist with renaming a different one. An absent name, an explicit null and unknown component data retain their representation. The result must use the order and hierarchy of an input. A conflict covers the whole array if two edits affect the same record differently, including a deletion against an edit, or if choosing an order or links would require guessing.

For concurrent edits to `game.execution.stages`, only independent parameter edits to separate system instances merge automatically. Stage names, node IDs, modules, bindings, dependencies and both sequences must stay unchanged. Ambiguity preserves the complete stages array for a choice. Other arrays remain atomic. Merge does not validate game behavior, compilation or scene references.

Each conflict stores path, base, ours and theirs. The preliminary document retains the base value; for conflicting new nodes it is absent. Both new versions are preserved in full in the conflict report. Select **Keep current**, **Take other** or **Use base**. Applying the result becomes available only after every conflict is resolved; ordinary graph validation and compilation then check executability.

Save result with conflicts creates a new merge-*.json with the document and conflicts. This is a MergeResult report, not an ordinary GraphDocument: do not open it as a project. The UI cannot yet reload the report; the library has a serde representation and resolve for a merge-continuation tool. Original files remain available.

Persisted `MergeConflict` and `DocumentChange` records use `schema_version: 1`. Each optional JSON value is `{ "state": "missing" }` or `{ "state": "present", "value": ... }`; the latter preserves explicit `null`, empty objects and opaque payloads. Unversioned records are readable only when every value field is present and non-null. A legacy null is ambiguous and is rejected: prepare a fresh report from the original documents. Missing fields, malformed values and unsupported versions are rejected before a result can be resolved; no project is changed by report loading. The public `Option<Value>` API and project/checkpoint formats are unchanged.

The library offers diff_documents, merge_documents, MergeResult::resolve and ConflictChoice::Custom for a custom value. Duplicate IDs are rejected so normalization cannot lose nodes. Merge preserves node and edge order, including nested graphs. A reorder on one side combines with independent label changes. A diff shows the order as `$node_order` and `$edge_order`, internal lists of node IDs and input keys. Project files keep their original arrays. Incompatible orders or ambiguous insertion positions require a choice for the entire affected graph scope. A normalized subgraph in an old conflict report may lack order information. Prepare again from the original projects to recover that order. [Local file publication](scene-files.md) uses a short-lived OS lock. Live coediting, collaborative editing locks, server synchronization and automatic asset merging remain unsupported.

<a id="ресурсы"></a>

## Assets

AssetId is a stable string manifest key. The path is relative to the project directory, SHA-256 pins the content, and dependencies contains IDs of other registered assets. asset_manifest:null means an empty manifest. Structure:

~~~json
{
  "schema_version": 1,
  "assets": {
    "mesh.main": {
      "path": "resources/model.bin",
      "sha256": "<64 hexadecimal characters>",
      "dependencies": []
    }
  }
}
~~~

Here the hash is a placeholder that must be replaced with the real file's hash. The AssetManifest::register API computes it from the file; verify checks bytes and dependency references. The Assets window indexes project files, assigns missing IDs and supports asset management; new assignments use `asset://ID`, while old relative paths remain compatible. The full manifest is also editable through JSON or the source API. Export additionally gathers transitive resources of game scenes.

Absolute/drive paths and traversal above the root are rejected. Canonical resolution forbids symlinks leading outside the project. Relative .. within the root is allowed. Export does not replace an existing file with different content; changing an asset after registration requires an explicit hash update.

<a id="что-сохраняет-экспорт"></a>

## What export preserves

The full source package contains crates, docs, examples, assets, scripts, tools/dxc with DLLs and licenses, Cargo.toml/Cargo.lock, toolchain-manifest.json, .gitignore and the current project.json. .work and target are not copied. Registered external assets are copied to the same relative paths. HLSL include dependencies are collected recursively and added to the export asset_manifest with ID, relative path and SHA-256; the source manifest is unchanged. One relative path with different bytes produces an error. Cycles terminate; include macros are rejected.

The scoped exporter takes asset_root and package_root separately: registered resources are relative to JSON, native sources/inline HLSL to the selected Full package. Include roots: package/assets/gpu, then package root; a nested quoted include first searches the containing file's directory, while an angle include searches only include roots. Standalone JSON without a package marker does not change compiler context. A source ID is not treated as a filename.

Team export preserves the ready native build and allowed gameplay data, removing the inactive archive/unused authored fragments. Backend pins lock Engine HLSL/includes and DXC, leaving ordinary game assets outside the immutable backend inventory. [Distribution](distribution.md) explains the source manifest, profiles and SDK.
Export requires a new or empty folder outside every copied tree: crates/docs/examples/assets/scripts/tools/.sdk/.user/.tools. An incomplete result remains on error for diagnostics; retry requires a new folder or one explicitly cleared by the user. Source files are not deleted.

Normal Open rejects legacy schemas; **Migrate copy** explicitly converts versions
1–3 into a separate current-schema project. Current projects can use [external
scene files](scene-files.md). File transactions check the accepted project root,
filename and byte generation before publication; an external edit cannot be
silently accepted by Save or Undo. Checkpoints contain hydrated scene bodies;
they do not reset that disk generation. Snapshot backups and explicit Save As
metadata backups preserve their original bytes. Missing module_versions are filled with installed-registry versions on write/export. A conflicting pin is preserved and produces compatibility diagnostics; the exporter does not fix it by selecting another version.

<a id="инструменты-и-восстановление"></a>

## Tools and restoration

toolchain-manifest.json pins Windows x86_64 MSVC, Rust 1.99.0, rustup 1.29.1 and DXC release v1.9.2609 / executable 1.9.2609.5. Cargo.lock pins the native application's Rust dependencies. The rustup-init hash from the [official release checksum](https://static.rust-lang.org/rustup/archive/1.29.1/x86_64-pc-windows-msvc/rustup-init.exe.sha256), along with DXC archive and component hashes, is pinned in the manifest. Restore checks downloaded bytes before execution/extraction.

~~~powershell
.\scripts\bootstrap.ps1 -Json
.\scripts\bootstrap.ps1 -Restore
~~~

The first call is a doctor: it checks versions, DXC hashes and Vulkan loader presence without downloading or installing. A missing tool produces JSON with ok:false and exit 1. The second call explicitly restores pinned Rust/DXC to the project's local .tools/tools and runs cargo fetch --locked for the source checkout's root Cargo.toml with cache .work/cargo-home. Rust Restore includes rustfmt/clippy; local cargo/rustc shims select the pinned toolchain. If local Rust was created, load . .\.tools\env.ps1 in a new PowerShell session.

MSVC build tools/Windows SDK and a GPU driver are host requirements. The script does not install them or prove adapter operation from the presence of vulkan-1.dll; GPU self-check verifies that. A complete offline SDK is absent. In 0.3, after an initial sandbox DNS failure, an authorized Restore retry downloaded 13 pinned dependencies into a new Team cache; subsequent SDK compile/render passed without external CARGO_HOME/CARGO_TARGET_DIR. This check used existing Rust/MSVC/driver. Doctor was checked with existing tools and with missing DXC; this check does not confirm cold installation of Rust/MSVC/driver. A separate ready Player does not restore tools and runs prebuilt native game code and shaders.
