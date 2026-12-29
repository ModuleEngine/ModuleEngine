<a id="статические-модели-текстуры-и-материалы"></a>

# Models, Animation, Textures, and Materials

[English](content.md) | [Русский](ru/content.md) | [Documentation](README.md)

Content is loaded by a separate `module-engine-content` library. The world stores objects and their stable IDs; the library attaches geometry and materials to the extracted `SceneSnapshot`. Object and ECS therefore use the same files, and the renderer receives one neutral structure.

<a id="что-загружается"></a>

## What Is Loaded

Supported formats are glTF 2.0 `.gltf` and `.glb` with indexed and nonindexed triangle primitives, node hierarchies, translation/rotation/scale or matrix transforms, and UV set 0. The importer reads external `.bin`, PNG/JPEG, embedded bufferView images, and base64 data URIs. A composite mesh retains separate primitives and materials. The importer converts glTF matrices to row-major storage and combines them with the game object's transform.

The importer reads core metallic/roughness materials, including normals, tangents, all five maps and their factors. Base color and emissive RGB use sRGB. Metallic/roughness uses B for metallic and G for roughness. Occlusion uses R and affects ambient light. Normal maps use tangent-space XY with reconstructed Z. The renderer derives a tangent frame from position and UV gradients when the mesh has no tangents. The importer rejects morph targets, sparse accessors, nontriangle primitives, required extensions, and maps using another UV set. FlightHelmet uses its core lens material when the optional transmission extension is present.

When NORMAL is absent, the renderer derives a flat face normal. Under a reflected model transform it follows the same orientation as an authored flat normal; visible-side classification and tangent handedness are handled separately in retained and compatibility paths.

The stock Forward and Deferred paths shade these inputs with a GGX BRDF, a fixed directional light and ambient light. Opaque materials ignore texture alpha. Masked fragments write color and depth only when alpha reaches the cutoff. Blended primitives render back to front in linear HDR before tone mapping, with opaque depth rejection and no transparent depth writes. Sort depth is per primitive. Intersecting transparent geometry can still show ordering artifacts. Single-sided materials cull backfaces and double-sided materials flip the backface shading normal. Custom scene raster retains its separate base-color interface.

PNG/JPEG can also be assigned to existing geometry. The material factor and object color multiply the linear RGB sample. The indexed Vulkan path uses repeat addressing, mip filtering and anisotropy. The compatibility atlas uses the nearest texel and decodes color slots from sRGB in HLSL. These sampler settings belong to the engine. [Vulkan material paths](hardware-tiers.md#r22-materials).

<a id="gltf-animation"></a>

## glTF Animation

The importer loads skins used by the default scene or the first scene if the asset has no default. It retains joint order, their hierarchy, inverse bind matrices, and paired `JOINTS_n`/`WEIGHTS_n` attributes. Missing inverse bind matrices default to identity. Integer weights use normalized accessors. Each vertex's nonnegative weights are normalized together across its influence sets. Joint matrices deform the vertices into glTF scene space and the engine then applies the authored object's transform.
For primitives with substantial repetition, the importer groups vertices whose position bits, ordered joint indices
and normalized weight bits match. For each evaluated palette, the CPU blends the shared position and transform once
per group and writes the results in the original vertex order. UVs, topology, and the input normal and tangent of
each vertex retain their original associations. Small primitives and primitives with mostly unique groups use direct
per-vertex deformation.

Clips retain their source order, optional names, and duration. Translation, rotation, and scale tracks support `STEP`, `LINEAR`, and `CUBICSPLINE`. Linear rotations use shortest-path quaternion interpolation. A track holds its first or last key outside its own range. Sampling loops at the clip duration. `LoadedModel::animation_clips()` lists the clips and `LoadedModel::sample_clip(index, seconds)` evaluates one zero-based clip into neutral geometry. `LoadedModel::primitives` provides the rest pose for asset previews.

Assign the model through the ordinary `mesh.path` reference. GameHost automatically plays the first applicable clip at presentation time derived from the accepted game clock. Scene previews at time zero show the first sample. Pause holds the current time and Restart returns it to zero. Renderer-neutral snapshots continue to use CPU deformation. On compatible retained Vulkan paths, compute writes skinned vertices into the mesh pool and reduces the current positions to culling bounds before the frame draws. See [Vulkan skinning](gpu-hlsl.md#gpu-skinning) for eligibility and synchronization.

<a id="animation-pose-contract"></a>

### Native pose providers

`animation.pose@1` takes the model's ordered nodes and rest transforms, decoded clip tracks, simulation time in seconds and the selected provider's settings. The native registry checks the declared contract and `rust-static@1` ABI. A provider returns one row-major local matrix per node. Content resolves the hierarchy and inverse bind matrices once per sampled pose. CPU and GPU deformation apply the same joint palette and ordered normalized vertex influences. When the provider supplies no pose or the Inspector is set to **Off**, the imported rest pose is used. Rigid node animation applies the resolved node transform.

Under **Project → Inspector → Animation**, choose the solver on an object with a rig. The installed provider declares the controls. `mesh.animation.solver` pins the chosen provider by ID and version. `mesh.animation.settings` keeps settings by provider ID when switching. An absent selection keeps legacy playback at speed 1 with the first applicable glTF clip. The saved scene, exact settings and model dependencies travel in the Player package. Full can select any compatible installed solver. Team uses the Player variants supplied by Full. Team authoring allows parameter edits on a selected provider and keeps that provider fixed for existing objects with models. The installation includes variants with and without glTF playback so Team can place and replace models. When the Full project uses an extension, Team also receives Player variants for scenes that no longer require it. A Player variant includes the legacy solver when it is selected explicitly or when a model with a legacy binding has an applicable clip. The extensions compile for projects that select an extension provider.

<a id="ссылка-из-сцены"></a>

## Scene Reference

In the components of an authored object or template instance:

~~~json
{
  "mesh": {"path": "assets/models/demo_crystal.glb"},
  "material": {
    "base_color": [1.0, 1.0, 1.0, 1.0],
    "base_color_texture": "assets/textures/stone.png"
  }
}
~~~

The `material` component is optional: glTF materials are used without it. Override fields are also optional. Unchanged built-in objects use cubes; an imported object draws its own vertices and triangles. `demo_crystal.glb` is a small original test crystal with an embedded PNG texture.

<a id="surface-materials"></a>

## Surface Material Assets

In Assets, choose **New material…**, then click the file once to open its sphere and editable properties in **Details**. The installed Engine provides a renderer for the isolated studio sphere. If the composition has no material preview capability or the renderer fails to prepare, Details reports **Preview unavailable** and the material controls remain usable within the project's existing permissions. In a compact Assets pane, use **Back to files** to return to the list. In Inspector, add **Surface Material** to the object and assign the asset. Apply the Inspector change and edit the asset while Play is stopped. **Apply** in Details updates every object that uses the stable asset ID. Save and export to use those values in Player. For a Full project with an older Vulkan profile, use **Publish Engine profile / update contracts**. Team uses its installed profile and exact pins.

```json
{
  "schema_version": 1,
  "roughness": 0.35,
  "normal_texture": "assets/textures/helmet-normal.png"
}
```

The component is `surface_material` and its reference field is `asset`. A `.material` file is a JSON object of up to 64 KiB. An omitted or null field inherits the underlying material. The legacy `material` overrides apply first, then the asset. One object-level binding applies to each of the object's primitives and keeps the glTF values for inherited fields. The file supports `base_color`, `metallic`, `roughness`, `normal_scale`, `occlusion_strength`, `emissive`, `alpha_mode`, `alpha_cutoff`, `double_sided` and the five texture slots. Texture paths are project-relative PNG/JPEG files. Assets tracks those dependencies, rewrites their paths on move, and records edits and dependency changes in file Undo/Redo. [Assets API](asset-workspace-api.md).

<a id="api-и-жизненный-цикл"></a>

## API and Lifecycle

`ContentLibrary::new(package_root)` fixes the root of a particular project/package. `load_model(path)` returns a cached `Arc<LoadedModel>`. `enrich_snapshot(snapshot, bindings)` replaces cubes for objects with the specified IDs with model primitives, preserving the object's transform and color. Multiple primitives have the original object ID. `load_texture(path)` returns a cached `Arc<TextureImage>` for a material override. Textures are shared between snapshots through Arc; they are not decoded again every frame.

`invalidate()` clears the decoded cache after resource changes. Opening another game creates another library with its own root. Switching the world model does not change file-reading rules or the material ABI.

`import_model(source, destination_directory)` validates the model and all relative dependencies, then copies them while preserving their structure. The import source root is the selected model's directory; dependencies outside that directory are rejected during import. If the source uses a neighboring directory through `../`, first place the resource set in the project and load it from the project root. `import_texture(source, destination_filename)` first decodes PNG/JPEG and only then writes the file into the project.

Editor model import and material asset Apply bake mip chains into `.work/texture-bc`. The cache key includes the decoded pixels, dimensions, role and encoding version. BC7 stores sRGB color and emissive maps and linear metallic/roughness and occlusion maps. BC5 stores normal XY. Base-color mip filtering uses linear light, with alpha weighting for Mask and Blend. Opaque base color and emissive mips average linear RGB independently of alpha. Normal mips average directions and normalize them. The indexed renderer uploads BC mips on a device that supports them. If BC is absent, invalid or unsupported, it builds the decoded RGBA mip chain with the same role-aware filter before upload. Losing a derived cache therefore preserves alpha-sensitive color and normal-direction filtering. BC quantization can still change sampled values; it is separate from the filtering algorithm. The compatibility atlas continues to sample the original nearest texel without a mip chain.

With texture baking enabled, model staging writes derived blocks to the
enclosing project's cache. These entries are reusable by content and encoding.
A rejected import or Undo may leave unreferenced blocks in the cache.
The index and file history contain only the source assets.

<a id="владение-файлами-и-экспорт"></a>

## File Ownership and Export

Game resource paths are relative to the selected package. Absolute paths and URLs are not used. External glTF URIs are resolved relative to the glTF directory; percent-encoding is decoded before validation. The canonical path must remain inside the package, including symbolic link targets. During loading, relative `../` is allowed only if the result remains inside the project root. Copying also checks an existing file target.

`dependencies(model_paths)` returns the complete set of model, buffer, and image files for export. For an embedded `.glb` this is one file. An external `.gltf` includes the document and its referenced files. The exporter also collects active material asset files and independent texture overrides. A Vulkan Player includes the derived mip chains under `.textures` with hashes in `player.json`. The export reuses cached blocks only for identical source pixels and role. Player reads from its package and uses the retained original images for fallback.

Assets Import accepts regular source files up to 128 MiB each, including audio and Radiance HDR. This limit applies before the editor creates the import directory. The directory prefix uses a streaming hash for models and textures. Their loaders reopen the source under the same size limit. The prefix is a naming aid and does not pin a changing file. For audio and panoramas the editor validates and publishes the same bounded byte buffer.

During glTF import the loader fingerprints the exact model, external buffers
and images it validates. Each copy reads at most the per-file limit plus one
overflow byte, verifies the fingerprint and writes that same buffer. If an
exporter changes an input, import fails. The Editor discards private staging
before publishing any resources. Standalone callers of `import_model` should
use an empty staging directory since a later failure can leave earlier copies.

Loading limits: 128 MiB per model/buffer/encoded texture file; textures up to 4096×4096, decoding limit 128 MiB; up to one million vertices per primitive and three million accessor elements; up to 4096 nodes and 128 hierarchy levels. Binary ranges are validated before iterator creation. The indexed renderer uses distinct GPU images within device limits. The compatibility atlas still allows up to 8192 pixels on each axis. Large-game texture streaming is a separate concern.

The loader checks the length on the open file and stops after at most one byte beyond the limit even if the file grows. A model also has a **512 MiB expanded payload budget**. The selected scene is checked before external files are opened. Each node reference contributes the cost of every primitive it expands. Each primitive costs 512 bytes plus 12 bytes per position, 8 per UV, 12 per normal, 16 per tangent and 8 per index (including implicit indices). All binary buffers and decoded RGBA8 images in that model consume the same budget. Repeated references to a decoded image do not add another copy.

These rules also apply to previously imported models. If the budget is exceeded, split the model into smaller assets or reduce geometry and texture sizes. The budget excludes temporary allocations, JSON, animation and GPU storage. Process memory can exceed it.

The per-model limits for animated content are 32,768 joint bindings across referenced skins, eight million vertex influence entries, and eight million scalar animation sample components.

<a id="проверка"></a>

## Verification

~~~powershell
cargo test --locked -p module-engine-content --features texture-bake -p module-engine-vulkan
~~~

Tests import the bundled GLB, an external glTF with `.bin` and PNG, copy the complete set, and load a standalone JPEG. They check node matrices and rejection of external/encoded path traversal. A separate Vulkan test confirms that the imported mesh's UVs and texture change real Forward and Deferred pixels; a repeated frame after cache use matches.

<a id="r51-material-check"></a>

For the R5.1 check, keep the original Khronos directory structure and use the revision `e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea`. The input list and hashes are in [material_khronos_sha256.txt](../crates/editor/src/material_khronos_sha256.txt). The check needs Full source access, Vulkan with indexed BC textures, DXC, and the native Player toolchain. On the shared stand, submit `r5-materials` through the [local queue](local-queue.md). It imports the embedded DamagedHelmet and external FlightHelmet, checks the source attributes and map roles, and saves actual Forward and Deferred output. It applies two roughness values through the Editor's asset transaction, exports both packages, and matches each standalone Player capture against its authored preview. The synthetic Vulkan checks exercise alpha masking, sorted blending and opaque depth. [Khronos DamagedHelmet](https://github.com/KhronosGroup/glTF-Sample-Assets/tree/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models/DamagedHelmet), [Khronos FlightHelmet](https://github.com/KhronosGroup/glTF-Sample-Assets/tree/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models/FlightHelmet).

~~~powershell
$id = & "$queue/submit.ps1" -Worktree (Get-Location).Path -Commit (git rev-parse HEAD) -Check r5-materials -Author R5.1
& "$queue/result.ps1" -Id $id -FullLog
~~~

The skin fixture checks joint ancestry, inverse binds, normalized integer weights, and rejection before copying when a weight accessor has the wrong shape. The native playback test requires the original Khronos GLBs from revision `e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea`, Vulkan, and DXC. Put both files in the directory named by `MODULE_ENGINE_R71_SAMPLES` and set `MODULE_ENGINE_R71_OUTPUT` to a new evidence directory with an existing parent. The test verifies the file hashes, samples all clips, and saves PNGs from GameHost at ticks 0, 27, and 54 for each model's default clip and the static crystal. It checks deformation, differing pixels, a held pose, restart, and identical static pixels. [CesiumMan GLB](https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models/CesiumMan/glTF-Binary/CesiumMan.glb), [Fox GLB](https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/e124e8d8d7330a5372bc2b4d00d39a4a9d7997ea/Models/Fox/glTF-Binary/Fox.glb).

~~~powershell
cargo test --offline --locked -p module-engine-host --test gltf_playback -- khronos_glb_import_and_play --ignored --exact --nocapture --test-threads=1
~~~

The format is implemented from the [Khronos glTF 2.0 specification](https://github.com/KhronosGroup/glTF/tree/main/specification/2.0); the supported-feature list above defines the actual boundary of this version.

<a id="material-filtering-check"></a>

## Material filtering check

The serial `stabilize-material-filtering` [queue route](local-queue.md) compares explicit and derived flat normals for positive and reflected transforms in Forward and Deferred, including retained, indexed and atlas submission. It records actual GPU formats and mip levels. Repeated alpha-sensitive and normal-map inputs compare cached BC against decoded RGBA, with independent analytic mip swatches and separate direct compressed-mip samples to quantify compression residuals. Captures use offscreen GPU rendering with CPU readback; they do not measure Player presentation or frame-rate headroom. The reference route requires the recorded RTX 4080 SUPER and writes build data to its isolated stage directory.
