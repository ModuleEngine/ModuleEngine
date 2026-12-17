# Visibility route diagnostic

[English](visibility-route.md) | [Русский](ru/visibility-route.md) | [Documentation](README.md)

The queue-only `visibility_probe.rs` payload is copied into an isolated
`visibility_route` Vulkan example. It compares Off, Frustum and Hi-Z on one
executable. The tracked [camera route](../examples/bench/visibility/camera-route-v1.json)
records thirteen orbit cameras and fixed pose times from an open view through a
street and interior, followed by reopening the same view. The scene contains the
same subdivided boxes, small foliage, three sampled Fox clips and directional
shadows. Opaque and mixed Mask/Blend variants are reported separately. An isolated
three-box control uses a fixed frontal camera and requires nonempty candidates and
zero additional rejection; it is not a route-performance observation.
The opaque control explicitly replaces imported material sidedness and alpha mode;
it is not the original Fox material configuration.
Separate Mask, Blend and single-sided controls use the open, street, interior and
reveal checkpoints to distinguish a material qualification failure from a pass
that prevents resident submission. The full opaque and mixed routes retain every
intermediate camera. Pose hashes establish six changing owners, including after
tick 329. The zero-removal control has no animated owners.

Each stop uses three rounds with alternating mode order. There are three warmup
renders and twelve measured synchronous renders per mode and round. The diagnostic
retains PNGs, raw RGBA hashes, requested and actual culling modes, candidate/seed/
visible counters, draw calls, CPU recording and GPU profile timings. Every measured output is
compared exactly to Off at the same camera and pose time. Failure retains evidence.
Completed mode blocks are also flushed to `records.jsonl` before the final report.
Each measured image and its first Off reference are stored by raw RGBA identity in
a shared content-addressed PNG archive on the isolated stage. Per-frame indices and
PNG checksums retain transient differences without writing duplicate images. The
archive has a 3 GiB cap. A visual failure retains timings/counters and permits the
second valid execution; the combined result still fails. Execution/IO failures stop
the route. Per-view image sets distinguish A/A, B/B and A/B differences.
The output directory must not already exist.

This is a synchronous renderer diagnostic at 1920×1080. It does not measure a
native presentation interval, gameplay, uncapped Player throughput or animation
cadence. CPU readback/wait is included in synchronous wall time. Counters establish
objects rejected, not exact saved triangles or shader invocations. A requested
Hi-Z mode that falls back is not an occlusion-benefit result. Actual Hi-Z with no
additional rejection records its cost without claiming a speed benefit. No new
performance threshold is introduced and existing Bench criteria are unchanged.

The queue route `visibility-route` builds the submitted tree with a pinned Khronos
Fox input. The `visibility-route-paired` route reads an installed fixture configuration
that identifies the revisions, expected trees and Fox input. It overlays only this
example and its tracked camera input and runs the versions sequentially in separate
Cargo targets with an explicit `module-engine-content/gltf-playback` feature.
The diagnostic payload is not discovered by ordinary workspace example builds.
It records source revisions and trees, the
probe hash, Fox input hash, exact executable hashes and full logs. Large build and
image artifacts use an isolated external stage; the queue report indexes them.
Strict conclusions apply only to those revisions, inputs and the recorded adapter.
An isolated fixture configuration may set integer `other_tasks_reserve_gib` for
other work on the verification disk. The default remains 16 GiB and the lower
bound is 12 GiB; the reserve cannot be disabled. The fixed 10 GiB stage allowance
and 3 GiB image cap do not change. The effective reserve is recorded as evidence.
An explicit `additional_stage_reserve_bytes` may replace the unused part of the
stage allowance in the free-space estimate. It must cover the unused shared
3 GiB image archive plus at least 1 GiB for both new source/build/executable sides,
and fit the remaining 10 GiB stage limit. The archive is shared by both sides,
not allocated once per side. Without this field the former full-allowance guard
is unchanged. `visibility-route-budgeted` reads its own isolated fixture
configuration; it does not replace a previously installed route configuration.
This storage estimate changes no rendering, visual comparison or timing criteria.
