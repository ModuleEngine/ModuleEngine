<a id="vulkan-и-custom-hlsl"></a>

# Vulkan and Custom HLSL

[English](gpu-hlsl.md) | [Русский](ru/gpu-hlsl.md) | [Documentation](README.md)

The renderer executes raster and compute passes on Vulkan. In the editor, DXC compiles HLSL to SPIR-V; the renderer creates pipelines, images and barriers. Player export precompiles shaders. The two built-in routes differ in their actual sequence of GPU work.

| Pass | Input/result |
| --- | --- |
| gpu.forward | Scene3D → HDR color, world normals, linear camera depth. |
| gpu.gbuffer | Scene3D → linear albedo, normals, depth. |
| gpu.deferred | G-buffer → HDR lighting. |
| gpu.depth_normal | Scene3D → normals/depth. |
| gpu.ssao | HDR + normals/depth → HDR with ambient occlusion. |
| gpu.auto_exposure | HDR → HDR; temporal exposure compensation from scene luminance. |
| gpu.bloom | HDR → HDR, thresholded highlight bloom. |
| gpu.tonemap | HDR → linear LDR; ACES/Reinhard modes, exposure. |
| gpu.camera_tonemap | HDR → linear LDR; physical camera exposure and ACES/AgX. |
| gpu.taa | Tone-mapped linear display color + normals/depth → temporally resolved linear display color. |
| gpu.fxaa | Linear LDR → Linear LDR, spatial AA of the current frame. |
| gpu.color_encode | Linear LDR → rgba8unorm/srgb_display. |
| gpu.custom | Custom raster/compute pass with params.manifest and source_id. |

`gpu.ssao` reconstructs camera-relative displacements from camera-linear depth
and the shared camera basis. A neighbor contributes only above the receiver's
tangent plane and within the distance falloff; an unobstructed oblique plane
must not darken itself. The eight screen offsets and strength remain the narrow
built-in approximation, not a full physical occlusion model. See the
[plane/halo regression and delivery](archive/release-042-ssao-verification.md).

The shader calculates the displacement between two points directly. For
the horizontal component, the pixel offset from the optical center includes
the half-pixel offset and subtracts the camera jitter. The shader multiplies
that offset by the depth difference, adds the clamped tap displacement in
pixels times the neighbor depth, and scales the sum by the camera projection.
The vertical component uses the opposite sign. This avoids subtracting two
individually rounded world positions. The eight taps, strength, tangent test
and distance falloff are unchanged. The displacement, accumulation and
shading use `precise`. A DXC test checks the emitted arithmetic for
`NoContraction`.

On an RTX 4080 SUPER, the frozen Fox view and two additional 1920×1080 views
each produced one output hash across two independent runs of 600 dispatches.
Against the same FP64 model, maximum absolute RGB errors in that order were
6.4580e-8, 3.7796e-8, 3.0203e-8. For foreground pixels, the 99th percentiles
of the largest channel error were 2.3041e-8, 2.6791e-9, 2.3017e-9 and the RMS
errors across all RGB components were 3.6027e-9, 7.5746e-10, 7.1394e-10.
These errors were smaller than for either observed output of the original
shader and for the earlier `precise` revision that still subtracted two
positions. Alpha and background pixels matched the input exactly. These
observations apply to the tested inputs and device. They do not set a new
image reference or establish temporal history stability or frame cost.

To use physical camera exposure, connect `gpu.camera_tonemap` between the HDR
color source and the LDR passes in an Engine render graph. Its settings are
`f_number` (default 2.8), `shutter_seconds` (1/60), `iso` (400),
`compensation_ev` (0), and `tone_curve` (0 for Narkowicz ACES, 1 for AgX Base).
The graph inspector names the two curves and Engine can expose them to Project
as a ready variant.
One additional stop doubles exposure. The graph still encodes sRGB at its
display output. Existing `gpu.tonemap` graphs keep their original exposure
multiplier and tone curve. The saturation-based calibration follows
[Filament's physical camera model](https://google.github.io/filament/Filament.md.html#imagingpipeline/physicallybasedcamera).
AgX uses a [real-time approximation](https://github.com/mrdoob/three.js/blob/4993e3af579a27cec950401b523b6e796eab93ec/src/renderers/shaders/ShaderChunk/tonemapping_pars_fragment.glsl.js#L71-L154).

Place `gpu.bloom` on the HDR color path before tone mapping. `threshold`
and `knee` use scene-linear luminance (defaults 1 and 0.5). `intensity`
scales energy added to nearby pixels (default 0.12). `radius_pixels` is the
filter step rounded to whole pixels (default 3), and the outer taps reach
twice that distance. An intensity of zero gives an exact copy of the input.

`gpu.auto_exposure` meters a 16×16 grid of scene-linear samples and adapts
exposure compensation in stops using their geometric mean. Place it on the
HDR path before `gpu.camera_tonemap`. `target_luminance` defaults to 12.5,
`adaptation_half_life` to 0.35 seconds, and `max_compensation_ev` to 12 stops
in each direction. The first frame meters immediately. Subsequent submitted
frames adapt smoothly, using the presentation clock while the scene time is
stationary. Disabling the node, changing resolution or its input, and rewinding
time reset its history. The Engine owns this pass's GPU history buffer.

For motion reprojection the shader computes the unjittered pixel center,
divides it by the image size, doubles the result and subtracts one. The
projection uses HLSL `precise` to prevent contraction. A DXC test follows the
operands in SPIR-V and checks `NoContraction` on the division, scale and bias.
This rule leaves history validation and filtering unchanged. It does not
guarantee identical output across devices or make a new image a reference.

`gpu.taa` connects after tone mapping and before sRGB encoding. Its `normals`
and `depth` inputs come from the same stock Forward or G-buffer pass. It
reprojects a jittered camera sample into the prior frame using camera and
rigid-object motion and checks history against linear depth. The resolve
reconstructs the current sample around the unjittered pixel and clips history
using the current neighborhood's color range and variance. Accumulating
tone-mapped linear color preserves the coverage of bright subpixel detail
through the exposure and tone curve. Subpixel reprojection uses Catmull–Rom
when contributing samples in the wider history footprint agree in depth and
uses bilinear reconstruction from depth-matched samples near disocclusions.
`history_weight` defaults to 0.88. Blend
pixels use current color and changed mesh topology contributes no history.
Resizing, rewinding, switching the input or making a camera cut resets accumulation.

The `temporal_graph` stock graph starts with TAA enabled and FXAA bypassed.
To select the previous FXAA profile, bypass `gpu.taa` and enable the existing
`gpu.fxaa` node. FXAA runs on tone-mapped color. Temporal raster samples use
resident geometry with GPU frustum rejection when the device supports it.
The culling frustum conservatively contains the subpixel viewport shift and
indirect draws preserve the original logical object ordinals used for motion.
Hi-Z still requires integer-aligned samples and remains disabled in TAA frames.

<a id="taa-geometry-identity"></a>

Temporal matching reuses a static mesh content fingerprint only for the same
retained scene instance and accepted mesh revision. Model-only and material-only
updates keep that revision; mesh replacement, mesh edits and scene reset advance
it, including when the vector allocation or public revision is reused. Unretained
snapshots still hash their vertices and indices. Immutable skin geometry is held
by a strong reference; its bind geometry and influences have a content fingerprint.
Every frame still checks the current palette. A changed pose rejects rigid-object
history rather than applying an incorrect motion transform. This does not add
per-vertex deformation motion vectors. Bypassing TAA releases its history; a
rejected graph or submission does not publish candidate history.

<a id="редактирование-в-engine"></a>

## Editing in Engine

In a Full workspace with verified sources, the viewport offers the paths declared by installed renderer adapters. The stock adapter offers GPU Forward and GPU Deferred. Double-click a renderer node to open its nested graph. The library lists passes registered by the installed composition and interface nodes for that scope. The Inspector and Project Settings use the stock manifests' roles and parameters, with project controls attached to actual pass IDs of the renderer wired to the root viewport. Changing paths and cleaning up removed controls is one undoable edit. Select a pass: the inspector shows its parameters and resource contracts. Replace with editable Custom HLSL copies the shipped shader text and manifest into the project, preserving the pass ID and external connections.

The Engine source tree declares its stock Vulkan passes in `assets/gpu/passes/*.json`.
Registration and plan preparation use the same manifests. They describe resources,
ordered shader parameters and their scalar limits, and the catalog metadata
for passes available to authors. The renderer also uses manifests for its
internal sky and blend passes. Editor and Player embed the manifests at build time.
Full and Team deliveries include the source files in their integrity inventories.

The stock declaration's `role` tells Vulkan how to prepare and execute passes
with renderer-owned conventions such as a G-buffer or transparency. A module ID
selects the declaration, and a graph node ID identifies its resources and overrides.
Renaming an implementation or node does not change the role.

The optional stock `state` declaration selects the history implementation and
its private Vulkan bindings. `temporal_resolve` declares the read and write
history images and motion-record buffer. `exposure` declares its storage
buffer. The renderer owns these resources per graph node and commits history
after a successful submission. Rejecting a candidate graph preserves the last
submitted history. Passes without `state` have no private history. The stock
metadata stays outside saved graphs and editable Custom manifests, so existing
projects and their sealed shader keys keep their format.

Edit the text in the HLSL tab and press Apply HLSL. An invalid candidate remains in the project with diagnostics; the previous working configuration is preserved. Changes to resources, bindings and entry points must agree with the manifest.

Standalone templates are in assets/gpu/custom_compute.hlsl, custom_raster.hlsl and custom_fullscreen.hlsl. They are available as ordinary sources.

![Nested GPU-pass graph](media/editor-render-v02.png)

<a id="post-effect-packages"></a>

### Versioned post-effect packages

In Full with verified Engine sources, stop Play and open the active Vulkan render
graph. Select an HDR color compute pass implemented as `gpu.custom`. Its
**Post effect package** list reads `assets/gpu/passes/<id>/<version>/` under the
open project. Each folder contains `pass.json` and a self-contained `effect.hlsl`.
The manifest names the folder's ID and numeric version, the owner, ABI
`render.post_effect@1`, and the `gpu.custom` pass manifest. The ABI uses the
viewport-sized, single-sample `color` input and output in `hdr_linear` /
`rgba32float`, sampled input, storage output and the scalar key `gain`.

Selecting a version checks the resources and prepares Vulkan before changing the
document. The same node keeps its wires, position and `gain`. An incompatible
input reports its name and expected type. A rejected package preserves the
working renderer and saved project. Save after an accepted selection. The
document retains the exact version, manifest and HLSL snapshot. Adding another
folder leaves that snapshot active until an explicit selection. Choose the
earlier version to return to it.

A bound project requires an Editor that reads `post_effect_package_schema: 1`
in the saved Engine profile. Earlier Editors reject that profile during Open.
Existing profiles open without migration. Full compiles the selected shader for
export. With an inventoried Player for the project's exact native features, export
reuses that executable. The exported Player loads sealed SPIR-V without DXC.

<a id="manifest-прохода"></a>

## Pass manifest

Example params for an HDR compute filter:

~~~json
{
  "source_id": "my_filter",
  "gain": 1.0,
  "manifest": {
    "stage": "compute",
    "entry": "main",
    "workgroup": [8, 8, 1],
    "parameters": ["gain"],
    "inputs": [{
      "name": "color", "format": "rgba32float",
      "semantic": "hdr_linear", "extent": "viewport",
      "samples": 1, "access": "sampled_read"
    }],
    "outputs": [{
      "name": "color", "format": "rgba32float",
      "semantic": "hdr_linear", "extent": "viewport",
      "samples": 1, "access": "storage_write"
    }]
  }
}
~~~

source_id points to shader_sources. stage is compute or raster. For raster, raster_mode selects scene/fullscreen; entry specifies the fragment entry, and vertex_entry an optional user vertex entry. Scene raster accepts exactly one Scene3D; fullscreen/compute do not accept it.

ResourceSpec contains name, format, semantic, extent, samples, access. Image formats: rgba32float, r32float, rgba8unorm. Built-in pass semantics: hdr_linear, ldr_linear, albedo_linear, world_normals, camera_linear_depth, srgb_display; a scene has format:scene/semantic:scene3d. Input images use sampled_read, raster outputs color_write, compute outputs storage_write. Compatibility requires matching format, semantic, extent and samples.

Unknown manifest/ResourceSpec fields are rejected. Pass params allow only declared parameters, enabled:bool and Custom's supporting source_id/manifest. Up to 16 scalar parameters; parameters order determines value placement in push constants. Built-in tonemap separately supports a string mode.

## HLSL ABI

Descriptor set 0: input bindings first in inputs order, then compute output bindings in outputs order. Texture2D<float> and Texture2D<float4> are read through Load; sampler/buffer bindings are not yet present in this manifest. A storage image requires an exact vk::image_format attribute, for example rgba32f. Reflection checks compiled image types, bindings, storage format and LocalSize.

Push constants are 128 bytes: four camera float4s and four parameter float4s. Use the shipped [[vk::push_constant]] ConstantBuffer<Config> declaration; parameters occupy values, for example the first scalar is values[0].x.

Compute workgroup must match numthreads in SPIR-V, z=1, and the product of dimensions must be from 1 to 256. Check image bounds before Store. Scene vertex ABI: position float3, normal float3, color float4, ids float2, UV float2, atlasRect float4, locations 0–5, stride 72 bytes. The first 48 bytes preserve the previous data layout: an existing Custom shader can use only locations 0–3. An example vertex/fragment pair is in custom_raster.hlsl.

A scene raster pass with `scene_materials: true` uses the original material ABI on the compatibility path. Set 0 gains one sampled image after the explicit inputs for the base-color atlas from `SceneSnapshot`. UV (location 4) uses perspective interpolation. The flat atlasRect (location 5) supplies the origin and size in pixels for `Texture2D.Load`. The compatibility built-ins decode sRGB explicitly. Depth/normal and other Custom passes receive material resources only with an explicit declaration. [Import details](content.md).

Forward and G-buffer also declare `bindless_materials: true`. Built-in → Custom copies the complete manifest and both HLSL branches. For the indexed fragment the compiler defines `MODULE_ENGINE_BINDLESS_MATERIALS`. Set 1 has `Texture2D<float4>[]` at binding 0, `SamplerState` at binding 1 and `StructuredBuffer<uint>` at binding 2. The index buffer has one row per scene item. Add the flat, one-based `ids.y - 1` to `asuint(values[3].w)` to address the row. Use `NonUniformResourceIndex` on the stored image index and `Sample` with unwrapped UVs to preserve derivatives. The sRGB image view decodes the color. A dual-variant pass accepts only a Scene3D input and up to 15 scalar parameters. Push constants still occupy 128 bytes and the vertex layout stays unchanged.

The [resident stock path](hardware-tiers.md#r23-scene) uses an internal
vertex shader with storage buffers in set 0 at bindings 1–4 for positions
and UVs, indices, instances, and colors. It produces the stock varyings,
including the existing triangle and object IDs. The indexed fragment
interface in set 1 stays the same, with the R2.2 image indices now read from
the persistent scene buffer. A resident draw run uses `values[3].y/z` as
unsigned bit patterns to restore the object and triangle IDs for the current
published order. The row base at `values[3].w` maps the published object ID
back into its persistent material slot. Changing a stock pass to Custom selects the
published expanded vertex interface. Player export seals the internal vertex
stage alongside the stock compatibility stage.

With indexed materials and compatible retained geometry, a stock Forward or
Deferred scene can keep its opaque and masked geometry on the GPU when a
surface changes to Blend. The transparency pass still sorts objects by depth,
preserves input order at equal depth and tests against the opaque depth image.
Only blended triangles are expanded for this pass. Their material indices follow
the pending scene's physical slots, even after a removal changes object order.
`FrameWork.vertex_write_bytes` includes both persistent mesh writes and this
temporary stream. The cumulative mesh upload counter covers persistent transfers
only. A skin pose, an unsupported scene pass or insufficient device bindings
keeps the existing expanded path for mixed scenes. The device must support the
selected lighting layout for both resident and indexed draws.

Exports seal both fragment variants. An existing Custom pass declaring only `scene_materials` keeps its atlas binding and all 16 parameter slots on every device. [Device selection](hardware-tiers.md#r22-materials).

Inline HLSL searches for literal #include in assets/gpu of the selected package, then at that package's root. A nested quoted include first searches the containing file's directory; an angle include uses assets/gpu→root. JSON from a separate Full/Team package uses its marker/resource root. Standalone JSON without a marker does not make its directory a new compiler root; source_id is not a path. Export gathers these dependencies recursively. Resolved include contents are read before pipeline selection and included in the fingerprint: changing a header invalidates the compile/pipeline cache even when inline text is unchanged. This was verified by changes in real GPU pixels. A macro in place of an include name is rejected during dependency collection so export cannot lose unknown files.

Ready ACES/Reinhard and FXAA/off can be exposed to the Project author as allowed variants; Team does not change the graph/HLSL. DLAA/SMAA are not yet available.

<a id="заранее-скомпилированный-player-и-кеши"></a>

## Precompiled Player and caches

`precompile_graph_at(graph, sources, source_root, destination)` compiles and validates every stage of the selected graph, including vertex, and writes `destination/.spirv`. When `.spirv` is present, the renderer uses only these artifacts: DXC is not launched and there is no fallback to authoring tools. A missing/corrupt shader produces diagnostics and requires re-export. Include files remain in the package because their contents are checked against the same fingerprint. For other allowed graphs, the exporter calls precompile separately into the same directory.

The exporter derives shader inputs from the prepared plan, the linked Deferred surface payload and optional transparency passes. It seals the compatibility, indexed and culled stages supported by each pass, the corresponding vertex stages, and the lighting, shadow, sky and culling shaders that those passes can require. The renderer chooses among these inputs from the effective plan and device capabilities and uses the same shader source, entry and profile rules. The artifact key still includes the resolved HLSL dependencies. [Paired Windows verification](local-queue.md)

Vulkan's built-in shader library supplies the stock sources and fixed entry
points to both runtime pipeline preparation and export. This includes the
default vertex stages, clustered lighting, resident culling and shadow depth.
Pass manifests still select their entries, and Custom passes can supply their
own vertex source. Sealed artifact identity uses shader content, resolved
includes, entry and target profile, independent of the library's internal names.

In the editor, the persistent `.work/shader-cache` reuses SPIR-V by source, entry/profile and include-closure contents. A complete artifact is published by renaming a temporary file; an unfinished result must not be read by a concurrent compiler.

The cache uses `v1-<sha256>.spv` names. The v1 key encodes the DXC SPIR-V target and options, the dependency digest, entry point and target profile. A dependency digest includes the root HLSL and the resolved relative paths and exact bytes of all literal includes, including nested includes. Path components and other variable-length fields have explicit lengths in little-endian order. The key computation canonicalizes CRLF to LF in the root HLSL. Compilation and authored files retain their original bytes. Lone CR, dependency bytes, entry and profile changes still affect the key. The same v1 inputs produce the same filename on different compatible versions of Rust. `ShaderCompiler` separates DXC execution from cache lookup, artifact validation and publication.

An older self-contained Player package can continue using its bundled executable and pinned artifacts. A Player built for v1 requires a package exported with v1. Export an older project again from a matching current Editor/Player installation to use it with a new executable. Update Team with a matching Full delivery for the selected Player variant. Mutable authoring caches populate the new entries during ordinary preparation. A sealed package with a missing key reports the required re-export without invoking DXC or reading an authoring cache.

The backend retains pass images and any compatibility vertex buffer between frames with the same configuration/size; explicit CPU rendering also reuses its readback buffer. The GPU material atlas is uploaded when the decoded texture set changes and is reused. Native presentation returns a GPU lease without CPU RGBA pixels. Explicit CPU rendering with `set_detailed_stats(false)` reads only RGBA8 without depth, normals or color-ID reads. Ownership/coverage counts are not measured in this mode; zero does not mean an invisible scene. Submitted counts remain available.

For indexed materials the descriptor cache retains the shared source and GPU image. A new upload borrows RGBA level zero from the source, generates the smaller levels for the selected encoding in temporary storage and stages them in order. The derived levels expire with the upload. A matching precompressed BC chain supplies all levels directly and keeps 16-byte staging alignment.

<a id="repack-live-meshes"></a>

For a retained scene the immutable mesh pool normally appends new geometry. When old ranges prevent the current geometry from fitting in a storage buffer, the renderer tries the live scene once with an empty pool before taking the compatibility path. On a layout change it also repacks if immutable CPU entries occupy at least 1 MiB and more than twice the incoming mesh payload. The estimate includes mesh arrays and entries, counts repeated instances on the incoming side, and excludes allocator slack and GPU memory. This is a reclamation heuristic, not a memory cap. New offsets, rows and posed suffixes take effect together on successful submission. Older submissions retain their own buffers until completion.

A separate check covers many instances of a single mesh. On a layout change the renderer rebuilds the instance, color, draw and material index rows densely if the five CPU columns (including geometry references) span at least 1 MiB and more than half the physical slots are vacant in the new scene. The draw order and material references follow the new slots. This can reuse the mesh buffers even when the last object moves from a high slot to slot zero. A discarded candidate leaves the old rows in place. Frame completion still governs the lifetime of older GPU allocations.

Resource identity includes pass and output IDs, not just the pipeline set: removing AO and adding an identical pass with another ID requires a new image set. Otherwise a reused `ao.color` does not match the new `pass_id.color`. The GPU plan is checked separately from the image cache; settings contracts are checked against metadata without rereading shaders. For an unchanged frame, the plan is reused and external includes are checked at 250 ms intervals; explicit preparation always reads current includes.

Vulkan retains the ordered base pipeline keys with each successfully prepared plan. Recording can reuse those keys when it uses the original passes. A plan specialized for surface payloads, transparency, lighting or environment uses the keys for the resulting passes. Include refresh and explicit preparation validate new keys with the plan before replacing the current pair. Resident, culled, atlas and meshlet pipeline selection still uses the variant chosen for the frame. [Frame-recording measurement](bench.md#mf59-vulkan-recording)

An invalid external include preserves the previous working GPU plan and returns diagnostics; the window retains the last successful frame. Repeated frames use the saved error, and dependency bytes are checked after the interval. An unchanged failing set does not launch DXC again; fixing or restoring a file allows the next attempt without editing inline HLSL. The same dependency monitoring allows retrying rejected background Game/Scene preparation. Explicit `prepare` makes a fresh attempt regardless of this limit.

Temporary HLSL/SPIR-V files are deleted even when compilation fails. Dependency revision is rechecked before SPIR-V publication; saving an include during compilation rejects the stale result. The same pass fingerprint is checked before adding a new pipeline so mixed stages cannot be recorded under the previous key.

In the explicit CPU/diagnostic route, the readback buffer prefers `HOST_VISIBLE | HOST_COHERENT | HOST_CACHED` memory. Simply taking the first host-visible memory on a discrete GPU may yield a CPU BAR mapping that is slow to read. If a cached coherent type is unavailable, the backend uses the previous compatible host-visible coherent type. The transfer→host barrier and queue completion remain.

The renderer is measured separately with `cargo run --locked --release -p module-engine-vulkan --example gpu_benchmark`: 20 imported textured models, the complete standard Forward/SSAO/tonemap/FXAA/encoding chain, 1920×1080, 10 warm-up frames and 120 measured frames. On RTX 4080 SUPER after the readback-memory fix, the mean was 3.11 ms, p95 3.98 ms. This is a diagnostic renderer measurement with CPU readback, without game subsystems or egui output; a separate complete measurement corresponds to the finished Player criterion. JSON is written to `.work/gpu-benchmark.json`.

<a id="r25-graph"></a>

## R2.5 graph image lifetime and execution

The renderer derives image uses from the existing pass manifest, graph links
and ordered resource commands. Raster attachments, sampled and storage
images, bypass copies, explicit clear/copy and output consumers keep their
current formats and HLSL bindings. With synchronization2 the recorder emits
image barriers at the use sites and a memory barrier between images sharing
one backing range. A device without synchronization2 uses legacy Vulkan
barriers and separate ranges.

A frame slot can bind device-local viewport images to the same range when
the lifetimes are disjoint, their memory requirements have a common
device-local type and neither requires dedicated memory. Uses in the same
pass overlap. Explicit unprofiled diagnostic copies take each plane at its
last use. With timestamp profiling the copies stay after the timed graph.
The native window output has a separate allocation and stays alive through
the painter's final GPU use, with independent lifetimes for other frame slots.

When synchronization2, timeline semaphores and a distinct compute queue are
available, the compute suffix after the last raster pass runs on that
queue. A compute-only family is preferred, followed by a second queue in
the graphics family. Cross-family graph images and diagnostic staging
buffers use concurrent sharing. The compute submission waits for the
graphics prefix. Completed window frames join the graphics queue before
publication, and cancelled frames retire through the producer completion.
The compatible route uses the combined graphics+compute queue. Profiling
uses that queue so timestamps come from one domain.

`MODULE_ENGINE_GRAPH_COMPUTE=graphics` selects the single-queue control.
See the [S4 capture and memory check](bench.md#r25-checks)
and [Vulkan synchronization rules](https://docs.vulkan.org/spec/latest/chapters/synchronization.html).

## Native GPU presentation

The native Vulkan viewport publishes an opaque GPU frame lease. The
window painter samples the graph's RGBA8 image on the same logical device
and premultiplies each texel before filtering. The shader uses the encoded
values in the UNORM image. Normal presentation uses the image directly,
with no CPU pixel readback, texture upload, or intermediate display copy.
A failed frame preserves the last good image and reports diagnostics.

The Vulkan device layer admits up to two GPU submissions on [tier A with timeline support](hardware-tiers.md#r21-device) and one on the compatibility path. The normal Player and editor Host each track one outstanding frame transaction. Four leased output images bound producer and consumer reuse independently of the command slots. `render_presented` returns `RenderSubmission::Pending(ticket)` after admission. `poll_presented(ticket)` checks completion without waiting and publishes that request at most once. `Busy` admits no work. `Ready(Frame)` supports immediate CPU/software output. The previous image, identity, camera and provenance remain current until completion. The slot retains command resources, atlas and pipeline references until the GPU completes their use. The GUI retains the shared image lease until actual consumer GPU completion, including when a surface is minimized. Explicit CPU render, Glow diagnostics and PNG capture can synchronously wait for readback. A conflicting CPU render is rejected while native work is pending.

A valid graph/HLSL candidate may compile and warm caches while a request is pending without selecting the candidate for that request. In-flight commands pin every referenced pipeline/layout and their scene/atlas/extent resources until completion; invalid candidates preserve that request and the accepted wrapper. Submitted and completed GPU-frame counters are distinct.

Cancellation discards publication and retains the job until its GPU completion is observed. A dropped renderer hands over busy slots to a shared deletion queue, which polls each pending slot's timeline or fence off the render thread. Application shutdown drains this queue after renderer owners have stopped. `finish_gpu_retirements` reports registered and joined producer jobs, completed and unconfirmed submissions, and failures in the Vulkan `producer` section. Consumer descriptor lifetime is checked separately by the [native binding check](bench.md#gpu-binding-evidence). A timeout (30 s per queued producer), device error, panic or worker start failure reports an error and retains unconfirmed resources and the device pin.

New async sources require separately bound checks and an independent conclusion in the [async report](archive/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](archive/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](archive/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.

<a id="ограничения-и-требования"></a>

## Limitations and requirements

Full source validation requires `crates/render-vulkan/src/retirement.rs`. A Full package omitting that module from its source inventory must be rejected before enabling Engine authoring.

Requires Vulkan 1.3, dynamicRendering, a graphics+compute queue, host-visible coherent memory and device-local images. RGBA32_SFLOAT/R32_SFLOAT/RGBA8_UNORM formats must support the color attachment/sample/storage/transfer operations in use; D32_SFLOAT must support depth attachment/transfer src. Presence of vulkan-1.dll does not prove adapter capabilities: actual backend creation checks them.

Buffer/Image receive an RAII owner immediately after the first Vulkan handle is created. Failure in memory selection/allocation, binding or image view creation releases already created parts. The native regression injects failures at intermediate stages, checks handle/device-memory balance and a subsequent successful GPU frame; it does not require deliberately exhausting video memory.

Viewport images have one layer and one sample. Vulkan accepts nonzero
dimensions up to 8192 pixels per axis and at most 16,777,216 pixels in total.
The worker's area check alone cannot establish that the renderer accepts a
given width or height. MSAA and resolve remain deferred. The window shell
owns the swapchain and samples the graph image. Explicit CPU and diagnostic
output reads pixels synchronously.

Clear/copy commands address pass_id.output_name and execute after the producer in submission order. An invalid resource, incompatible copy or write after the first consumer is rejected. A portable Rust enabled override takes priority over params.enabled; disabling is allowed only with a compatible single-image bypass.

For built-in geometry, the renderer reads visible IDs and measures ownership. An arbitrary custom scene shader has submitted triangles and coverage available; zero ownership counts mean this measurement is absent, not proof that visible geometry is absent.

<a id="punctual-lighting"></a>

## Stock punctual lighting

The Vulkan composition publishes the shared `light` schema with the Engine lock.
The component accepts `directional`, `point` and `spot`. It has linear RGB,
directional illuminance in lux or local intensity in candela, a local range,
and inner and outer cone half-angles in degrees. An authored transform sets
position and aims the local −Z axis after parent transforms. A valid light
without a `mesh` attachment contributes no geometry. Scene, the retained Game
snapshot and the exported Player consume the same committed light records.
Direct ECS snapshots skip invalid light records and use the legacy geometry
presentation when none of their light records are valid.

Stock Forward, the paired G-buffer and Deferred route, and their transparent
passes default to GGX for direct surface lighting. In the lighting pass
inspector, the Engine author can set `lighting_model` to `lambert` to use
the material's diffuse Lambert term for direct light. Deferred needs all three
G-buffer inputs from the same stock producer for Lambert. The generated
transparent pass inherits the model. Ambient/environment lighting, punctual
attenuation and the legacy unlit-material fallback keep their existing behavior.
The selection is saved in the Engine graph and used to choose shader variants
on render and export. Existing graphs with no selection keep their original
shader keys, including already sealed Player shaders.

Cluster compute assigns local
lights to 64×64 pixel tiles and 16 logarithmic camera-depth slices using
conservative sphere intersections. Directional lights are global. Each
cluster uses a bitset over the complete local light list. The current stock
path accepts at most 1,024 lights and reports an over-limit scene as an error.

The two cluster buffers are private stock shader resources. They are not part
of the Custom manifest or its push constants. Both the compatibility atlas and
indexed paths can shade the clusters. If the device cannot fit the extra storage
descriptors alongside indexed or resident resources, the renderer selects a
compatible path. Use [the S4 check](bench.md#r52-checks) for an offscreen
measurement on the reference GPU.

Frames that use clustered lighting keep the light grid and its consumers on the
combined graphics/compute queue. These frames bypass the separate asynchronous
compute tail.

<a id="gpu-skinning"></a>

## GPU skinning

The retained indexed path with GPU frustum culling uploads immutable bind geometry and ordered influence sets once per compatible layout. GameHost sends the current joint palettes from the installed pose providers. On the graphics queue, compute writes positions, UVs, packed normals and tangents directly into the posed suffix of the mesh pool. It writes conservative current-pose bounds from the same positions. A barrier publishes both buffers before frustum culling, the depth seed, opaque shadow draws and color passes. Opaque skinned casters read those pooled vertices. Pose edits invalidate their cached shadow views.

The graphics queue waits for earlier vertex and culling reads before the next write to the shared suffix. Submission keeps the layout, per-frame palettes and buffers alive through completion. The sealed Player exports the skinning and skinned shadow shaders alongside the retained geometry variants.

CPU deformation remains available for renderer-neutral snapshots, decorators that require CPU geometry, incompatible graphs or devices, alpha-tested casters and poses or geometry outside the GPU limits. Rigid node animation uses the ordinary model transform. See [the pose provider contract](content.md#animation-pose-contract).

<a id="shadow-maps"></a>

## Shadow maps

Attach the Vulkan `light_shadows` ECS component to a light to enable shadow
maps. Its `cache_static` field defaults to `true`. The separate schema keeps
the original `light` pins usable. Publishing a new Vulkan Engine profile
includes the shadow schema.

The stock renderer supports four texel-snapped cascades for one directional
light, with overlap blending and 3×3 percentage-closer filtering. The
4096×4096 D32 atlas reserves 48 local 512×512 tiles. A point light occupies six
tiles, and a spot occupies one. An oversubscribed atlas or second shadowed
directional light returns an explicit error. The directional shadow distance
is 80 world units, with a fade at the far end. The Engine author can choose
`shadow_policy: "short_range"` in a stock lighting pass inspector for a range
of 24 world units. This changes directional projections and their fade.
Point and spot shadow maps keep their existing behavior. The graph shares
one atlas policy, so omitted values follow an explicit selection on another
lighting pass, and contradictory explicit selections are rejected. With no
explicit selection, or with `shadow_policy: "standard"`, the standard range
is used. The policy operates on the CPU and uses the existing sealed shadow
shaders. Individual lights still opt into shadows through `light_shadows`.

Opaque and alpha-masked cast geometry write the atlas. Alpha-blended surfaces
receive shadows through the same lighting function as stock Forward and
Deferred. Sampling uses private texture binding 10 and metadata appended to
the stock light buffer. Devices near descriptor limits select the compatibility
path. Sealed Player packages include the depth and receiver variants.

Each retired frame slot can reuse an atlas tile when its projection and
retained caster revision agree. Changes to casters invalidate that slot's
tiles, and a light-only edit refreshes the affected projections. Each slot keeps
its packed caster vertices. For an edited object's mesh, transform or material,
it rewrites the affected vertex ranges when their layout still fits. A changed
primitive layout, packed length or mask texture can require a full repack.
Snapshot inputs rebuild their caster geometry. Directional
cascades depend on the camera and redraw when camera motion changes their
texel-snapped projection. `Shadow atlas` is the timestamp name for depth
updates. The [S4 route](bench.md#r53-checks) also measures the extra work in
the lighting receiver.

<a id="environment-lighting"></a>

## Environment lighting and sky

The Vulkan `environment` component selects a physical sky or a Radiance HDR
panorama for a scene. The light strength scales scene-linear IBL and the sky
background. Rotation turns both through the same world-space azimuth. The
first active environment by stable object ID controls the scene.

The stock renderer bakes the source into a linear cubemap of 128×128 texels
per face, GGX specular mip levels and nine cosine-convolved spherical harmonics
coefficients for diffuse lighting. The shared BRDF lookup table integrates the
view/roughness-dependent split sum. Both Forward and Deferred use these
resources in linear light, with material occlusion and emissive preserved.
The sky pass fills uncovered pixels before alpha blending and tone mapping.

The [Khronos regression check](bench.md#r54-checks) applies the 4% core glTF
image tolerance independently to DamagedHelmet and FlightHelmet in Forward
and Deferred. It also records FlightHelmet with the reference lens transmission
active as a separate diagnostic.

The physical sky integrates single Rayleigh and aerosol scattering in an
Earth-scale atmosphere, including sunlight attenuation and a solar disc.
Elevation, azimuth and turbidity are editable. This approximation uses a
uniform ground reflectance and an observer near the ground. Authored
directional lights retain their own color, direction and shadow settings.

Sealed Player includes the private sky and lighting shader variants. The
Vulkan environment cube and BRDF table use a sampleable, linearly filtered
`R32G32B32A32_SFLOAT` format. Environment-free scenes keep their stock shading
and allocate no environment image.

<a id="gpu-architecture"></a>

## GPU and measurements

`render.vulkan` has an external Scene3D → Frame3D contract. Its subgraph connects real geometry, Forward/G-buffer/Deferred, SSAO, tone mapping, FXAA, and encoding. ResourceSpec defines format, semantic, extent, samples, and access; DXC/SPIR-V reflection validates bindings and actual image formats. Custom scene raster can explicitly enable the material ABI through `scene_materials`.

Editor and Player use winit, egui-winit and the Vulkan painter on Windows and Linux. Scene, Game and detached panes use the window’s logical device. The graph publishes its RGBA8 output image in shader-read layout. The egui texture descriptor retains that image through the draw. Its fragment shader premultiplies each texel before filtering. Normal presentation requires no CPU pixel transfer or intermediate display copy. A rejected frame preserves the previous texture.

The Vulkan device admits two submissions on tier A with timeline support and one on the compatibility path. Player and the Editor Host each track one outstanding frame transaction. Four leased output images bound reuse independently of command slots. Admission returns `Pending(ticket)`. Polling publishes a completed ticket at most once. `Busy` admits no work. Software rendering can return `Ready(Frame)`. The previous image, identity, camera and provenance remain current until completion. A pending slot retains command resources, atlas and pipelines. Explicit CPU rendering and diagnostic captures may wait for readback. A conflicting CPU render is rejected while a native request is pending.

After cancellation the renderer polls completion without waiting. If a cancelled producer still holds a frame at the requested size and the idle slot has no resources at that size, the draw returns `Busy`. This avoids allocating another working set for a restart while the old frame retires. A later draw polls again. An already prepared slot at that size, an active producer and a change of extent retain their usual admission rules.

Cancellation discards publication and retains in-flight resources. Dropping a renderer transfers busy slots to the deletion queue, which checks the timeline or compatibility fences off the render thread. Shutdown drains the queue after renderer owners stop. `finish_gpu_retirements` reports registered and joined producers, completed and unconfirmed submissions, and failures. A timeout (30 seconds per queued producer), device error or failed retirement retains unconfirmed resources and the device pin. Discarded texture descriptors retire after the last referencing draw completes.

The renderer-only diagnostic benchmark measures passes and explicit readback; Host and actual windows include different costs. The native window also draws the HUD and egui on the graph’s Vulkan device. Its timing includes swapchain presentation and OS scheduling. [GPU/HLSL](gpu-hlsl.md), [game verification](game-verification.md) and [Player](player.md) retain separate measurement criteria. New async sources require separately bound checks and an independent conclusion in the [async report](archive/gpu-async-20261018.md); passing individual current gates does not establish no regression or final acceptance. The [historical GPU report](archive/gpu-presentation-20261018.md) retains Windows source15/Linux source11 results and earlier failures, including the cold gate open at that time. The [18 October continuation](archive/p0-continuation-20261018.md) separately records the later normal cold PASS 40.906/39.9128549 s, Windows22/16 and WSL Linux23/16 and scoped native/package/lifecycle checks for its own sources. These snapshots do not verify the new async implementation or certify hardware Linux, real device loss or physical scanout.
