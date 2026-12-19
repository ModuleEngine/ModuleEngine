use super::*;
use module_engine_core::{Mesh, SkinGeometry, identity_matrix, multiply_matrices};
use std::{collections::HashMap, collections::hash_map::DefaultHasher};

pub(super) const JITTER_X: usize = 24;
pub(super) const VALID_HISTORY: usize = 30;

// Halton(2, 3), centered around the output pixel.
const JITTER: [[f32; 2]; 8] = [
    [0., -1. / 6.],
    [-0.25, 1. / 6.],
    [0.25, -7. / 18.],
    [-0.375, -1. / 18.],
    [0.125, 5. / 18.],
    [-0.125, -5. / 18.],
    [0.375, 1. / 18.],
    [-0.4375, 7. / 18.],
];

type Model = [[f32; 4]; 4];
type ItemKey = (u64, usize);

struct Item {
    model: Model,
    identity: Identity,
}

struct Identity {
    content: u64,
    geometry_content: u64,
    // Retaining the immutable allocation rules out allocator-address reuse.
    geometry: Option<Arc<dyn SkinGeometry>>,
    revision: Option<u64>,
}

#[derive(Default)]
pub(super) struct IdentityWork {
    pub vertices: usize,
    pub triangles: usize,
    pub reused: usize,
}

pub(super) struct History {
    images: [Image; 2],
    _device: Arc<DeviceLifetime>,
}

#[derive(PartialEq, Eq)]
struct Scope {
    pass_id: String,
    resources: [String; 3],
    size: [usize; 2],
    scene: Option<u64>,
}

pub(super) struct State {
    scope: Scope,
    pub images: Arc<History>,
    last: usize,
    sequence: usize,
    view: [f32; 32],
    time: f32,
    shapes: HashMap<ItemKey, Item>,
}

pub(super) struct Frame {
    pub state: State,
    pub records: Arc<Buffer>,
    pub has_previous: bool,
    pub jitter: [f32; 2],
    fresh: bool,
    pub identity_work: IdentityWork,
    pub identity_ms: f64,
}

impl Frame {
    pub fn next(
        renderer: &VulkanRenderer,
        pass: &Pass,
        size: [usize; 2],
        view: [f32; 32],
        camera: Camera,
        scene: &SceneSnapshot,
        source: Option<&resident::ResidentScene>,
    ) -> Result<Self, VulkanError> {
        let scope = Scope {
            pass_id: pass.id.clone(),
            resources: std::array::from_fn(|index| pass.inputs[index].1.clone()),
            size,
            scene: source.map(|source| source.shadow_key().0),
        };
        let row_count = scene
            .items
            .len()
            .checked_mul(4)
            .and_then(|rows| rows.checked_add(5))
            .filter(|&rows| {
                rows as u64 <= renderer.storage_buffer_limit / size_of::<[u32; 4]>() as u64
            })
            .filter(|_| scene.items.len() <= 1 << 24)
            .ok_or(VulkanError::SceneBufferLimit)?;
        let prior = renderer
            .temporal_history
            .as_ref()
            .filter(|last| last.scope == scope);
        let previous = prior.filter(|last| {
            last.time <= scene.time && !camera_cut(view, last.view, camera.distance)
        });
        let sequence = previous.map_or(0, |last| (last.sequence + 1) % (JITTER.len() + 1));
        let jitter = if sequence == 0 {
            [0.; 2]
        } else {
            JITTER[sequence - 1]
        };
        let mode = vk::Format::R32G32B32A32_SFLOAT;
        let images = if let Some(prior) = prior {
            prior.images.clone()
        } else {
            Arc::new(History {
                images: [
                    renderer.image(size[0] as u32, size[1] as u32, mode, false)?,
                    renderer.image(size[0] as u32, size[1] as u32, mode, false)?,
                ],
                _device: renderer.context.clone(),
            })
        };
        let mut instances = HashMap::new();
        let mut shapes = HashMap::with_capacity(scene.items.len());
        let mut rows = Vec::<[u32; 4]>::with_capacity(row_count);
        rows.extend((0..4).map(|row| {
            previous.map_or([0; 4], |last| {
                std::array::from_fn(|column| last.view[row * 4 + column].to_bits())
            })
        }));
        rows.push([(scene.items.len() as f32).to_bits(), 0, 0, 0]);
        let identity_started = Instant::now();
        let mut identity_work = IdentityWork::default();
        for item in &scene.items {
            let ordinal = instances.entry(item.id).or_insert(0);
            let key = (item.id, *ordinal);
            *ordinal += 1;
            let before = prior.and_then(|last| last.shapes.get(&key));
            let identity = Identity::next(
                &item.mesh,
                before.map(|item| &item.identity),
                source.map(|source| source.temporal_mesh_revision(item.id)),
                &mut identity_work,
            );
            let mapping = previous
                .and_then(|last| last.shapes.get(&key))
                .filter(|before| before.identity.content == identity.content)
                .and_then(|before| previous_from_current(item.model, before.model));
            rows.extend(
                mapping
                    .unwrap_or([[0.; 4]; 4])
                    .map(|row| row.map(f32::to_bits)),
            );
            shapes.insert(
                key,
                Item {
                    model: item.model,
                    identity,
                },
            );
        }
        let identity_ms = identity_started.elapsed().as_secs_f64() * 1000.;
        let records = renderer.write_host_storage(&rows)?;
        Ok(Self {
            state: State {
                scope,
                images,
                last: prior.map_or(0, |last| last.last ^ 1),
                sequence,
                view,
                time: scene.time,
                shapes,
            },
            records: Arc::new(records),
            has_previous: previous.is_some(),
            jitter,
            fresh: prior.is_none(),
            identity_work,
            identity_ms,
        })
    }

    pub fn descriptors(&self) -> ([vk::DescriptorImageInfo; 2], vk::DescriptorBufferInfo) {
        let images = [self.state.last ^ 1, self.state.last].map(|index| {
            vk::DescriptorImageInfo::default()
                .image_view(self.state.images.images[index].view)
                .image_layout(vk::ImageLayout::GENERAL)
        });
        let records = vk::DescriptorBufferInfo::default()
            .buffer(self.records.buffer)
            .range(self.records.size);
        (images, records)
    }

    pub fn make_history_visible(&self, device: &ash::Device, command: vk::CommandBuffer) {
        let (src, layout, access) = if self.fresh {
            (
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::ImageLayout::UNDEFINED,
                vk::AccessFlags::empty(),
            )
        } else {
            (
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::ImageLayout::GENERAL,
                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
            )
        };
        let barriers = [self.state.last ^ 1, self.state.last].map(|index| {
            let image = &self.state.images.images[index];
            vk::ImageMemoryBarrier::default()
                .src_access_mask(access)
                .dst_access_mask(if index == self.state.last {
                    vk::AccessFlags::SHADER_WRITE
                } else {
                    vk::AccessFlags::SHADER_READ
                })
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .old_layout(layout)
                .new_layout(vk::ImageLayout::GENERAL)
                .image(image.image)
                .subresource_range(range(image.aspect))
        });
        // SAFETY: The two images are retained by the frame, start with the layout established
        // by the last successful submission, and are only used on this graphics queue.
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                src,
                vk::PipelineStageFlags::COMPUTE_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &barriers,
            );
        }
    }
}

impl Identity {
    fn next(
        mesh: &Mesh,
        before: Option<&Self>,
        revision: Option<u64>,
        work: &mut IdentityWork,
    ) -> Self {
        if let Some(pose) = &mesh.skin_pose {
            let geometry_content = if let Some(before) = before.filter(|before| {
                before
                    .geometry
                    .as_ref()
                    .is_some_and(|geometry| Arc::ptr_eq(geometry, &pose.geometry))
            }) {
                work.reused += 1;
                before.geometry_content
            } else {
                // SkinGeometry is an immutable resource. New resources need a content
                // identity as well as allocation identity, including their influences.
                let bind = pose.geometry.bind_mesh();
                work.vertices += bind.vertices.len();
                work.triangles += bind.triangles.len();
                let mut hash = DefaultHasher::new();
                mesh_identity(bind).hash(&mut hash);
                for set in pose.geometry.influences() {
                    set.joints.hash(&mut hash);
                    for value in set.weights.iter().flatten() {
                        value.to_bits().hash(&mut hash);
                    }
                }
                hash.finish()
            };
            let mut hash = DefaultHasher::new();
            geometry_content.hash(&mut hash);
            pose.palette.len().hash(&mut hash);
            for value in pose.palette.iter().flatten().flatten() {
                value.to_bits().hash(&mut hash);
            }
            Self {
                content: hash.finish(),
                geometry_content,
                geometry: Some(pose.geometry.clone()),
                revision,
            }
        } else {
            let content = if let Some(before) = before.filter(|before| {
                revision.is_some() && before.revision == revision && before.geometry.is_none()
            }) {
                work.reused += 1;
                before.content
            } else {
                work.vertices += mesh.vertices.len();
                work.triangles += mesh.triangles.len();
                mesh_identity(mesh)
            };
            Self {
                content,
                geometry_content: content,
                geometry: None,
                revision,
            }
        }
    }
}

// Untrusted snapshots always traverse their geometry. A retained scene may reuse
// this fingerprint only under its accepted mesh revision; a raw address is not proof.
fn mesh_identity(mesh: &Mesh) -> u64 {
    let mut hash = DefaultHasher::new();
    mesh.vertices.len().hash(&mut hash);
    for value in mesh.vertices.iter().flatten() {
        value.to_bits().hash(&mut hash);
    }
    mesh.triangles.hash(&mut hash);
    hash.finish()
}

pub(super) fn conservative_culling_view(
    mut view: [f32; 32],
    size: [usize; 2],
    jitter: [f32; 2],
) -> [f32; 32] {
    // Raster jitter shifts the viewport, not the camera basis. Widen both sides
    // of the frustum to contain every point admitted by that shifted viewport.
    let margin = (2. * jitter[0].abs() / size[0] as f32).max(2. * jitter[1].abs() / size[1] as f32);
    view[15] /= 1. + margin;
    view
}

fn camera_cut(current: [f32; 32], previous: [f32; 32], distance: f32) -> bool {
    let translation: f32 = (0..3).map(|i| (current[i] - previous[i]).powi(2)).sum();
    let alignment: f32 = (12..15).map(|i| current[i] * previous[i]).sum();
    translation > (distance.max(1.) * 0.5).powi(2) || alignment < 0.75
}

fn previous_from_current(current: Model, previous: Model) -> Option<Model> {
    let mut result = if current == previous {
        identity_matrix()
    } else {
        let cross = |a: [f32; 4], b: [f32; 4]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let cofactors = [
            cross(current[1], current[2]),
            cross(current[2], current[0]),
            cross(current[0], current[1]),
        ];
        let determinant: f32 = (0..3).map(|i| current[0][i] * cofactors[0][i]).sum();
        if !determinant.is_finite() || determinant.abs() < 1e-10 {
            return None;
        }
        let mut inverse = identity_matrix();
        for (row, values) in inverse.iter_mut().take(3).enumerate() {
            for column in 0..3 {
                values[column] = cofactors[column][row] / determinant;
            }
            values[3] = -(0..3)
                .map(|column| values[column] * current[column][3])
                .sum::<f32>();
        }
        multiply_matrices(previous, inverse)
    };
    if !result.iter().flatten().all(|v| v.is_finite()) {
        return None;
    }
    result[3] = [1., 0., 0., 0.];
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_mesh_revision_detects_in_place_edits_and_preserves_move_reuse() {
        use module_engine_core::{RenderItem, SceneChange, SceneChangeKind, SceneUpdate};
        let mut item = RenderItem {
            id: 1,
            mesh: Mesh::cube(),
            model: identity_matrix(),
            color: [255; 4],
            material: Default::default(),
        };
        let mut source = resident::ResidentScene::default();
        source
            .apply(SceneUpdate::Reset {
                revision: 7,
                snapshot: SceneSnapshot {
                    items: vec![item.clone()],
                    ..Default::default()
                },
            })
            .unwrap();
        let revision = source.temporal_mesh_revision(1);
        let mut work = IdentityWork::default();
        let first = Identity::next(
            &source.snapshot().unwrap().items[0].mesh,
            None,
            Some(revision),
            &mut work,
        );
        assert_eq!(work.vertices, 8);
        let address = source.snapshot().unwrap().items[0].mesh.vertices.as_ptr();
        item.mesh.vertices[0][0] -= 0.25;
        source
            .apply(SceneUpdate::Delta {
                base: 7,
                revision: 8,
                time: 0.,
                lights: &[],
                environment: None,
                changes: &[SceneChange {
                    id: 1,
                    kind: SceneChangeKind::Edited {
                        moved: false,
                        material_changed: false,
                        mesh_changed: true,
                    },
                    items: std::slice::from_ref(&item),
                }],
            })
            .unwrap();
        assert_eq!(
            address,
            source.snapshot().unwrap().items[0].mesh.vertices.as_ptr(),
            "regression must reuse the vector allocation"
        );
        let revised = source.temporal_mesh_revision(1);
        assert_ne!(revised, revision);
        let changed = Identity::next(
            &source.snapshot().unwrap().items[0].mesh,
            Some(&first),
            Some(revised),
            &mut IdentityWork::default(),
        );
        assert_ne!(first.content, changed.content);
        item.model[0][3] = 2.;
        source
            .apply(SceneUpdate::Delta {
                base: 8,
                revision: 9,
                time: 1.,
                lights: &[],
                environment: None,
                changes: &[SceneChange {
                    id: 1,
                    kind: SceneChangeKind::Edited {
                        moved: true,
                        material_changed: false,
                        mesh_changed: false,
                    },
                    items: std::slice::from_ref(&item),
                }],
            })
            .unwrap();
        assert_eq!(source.temporal_mesh_revision(1), revised);
        let mut work = IdentityWork::default();
        let moved = Identity::next(
            &source.snapshot().unwrap().items[0].mesh,
            Some(&changed),
            Some(revised),
            &mut work,
        );
        assert_eq!(moved.content, changed.content);
        assert_eq!((work.vertices, work.triangles, work.reused), (0, 0, 1));
        assert!(
            source
                .apply(SceneUpdate::Delta {
                    base: 0,
                    revision: 10,
                    time: 2.,
                    lights: &[],
                    environment: None,
                    changes: &[]
                })
                .is_err()
        );
        assert_eq!(source.temporal_mesh_revision(1), revised);
        source
            .apply(SceneUpdate::Reset {
                revision: 9,
                snapshot: SceneSnapshot {
                    items: vec![item],
                    ..Default::default()
                },
            })
            .unwrap();
        assert_ne!(
            source.temporal_mesh_revision(1),
            revised,
            "public revision reuse does not reuse the receiver's content revision"
        );
    }

    #[test]
    fn raw_snapshot_edits_are_hashed_and_skin_identity_keeps_content_and_pose() {
        use module_engine_core::{SkinInfluences, SkinPose};
        struct Skin {
            mesh: Mesh,
            weights: Vec<SkinInfluences>,
        }
        impl SkinGeometry for Skin {
            fn bind_mesh(&self) -> &Mesh {
                &self.mesh
            }
            fn influences(&self) -> &[SkinInfluences] {
                &self.weights
            }
            fn deform_cpu(&self, _: &[[[f32; 4]; 4]]) -> Result<Mesh, String> {
                Ok(self.mesh.clone())
            }
        }
        let mut mesh = Mesh::cube();
        let first = Identity::next(&mesh, None, None, &mut IdentityWork::default());
        mesh.vertices[0][1] += 0.5;
        let mut work = IdentityWork::default();
        let next = Identity::next(&mesh, Some(&first), None, &mut work);
        assert_ne!(next.content, first.content);
        assert_eq!(work.vertices, 8);
        let geometry: Arc<dyn SkinGeometry> = Arc::new(Skin {
            mesh: mesh.clone(),
            weights: vec![],
        });
        mesh.skin_pose = Some(SkinPose {
            geometry: geometry.clone(),
            palette: Arc::from([identity_matrix()]),
            extent: 2.,
        });
        let first = Identity::next(&mesh, None, None, &mut IdentityWork::default());
        let mut work = IdentityWork::default();
        let same = Identity::next(&mesh, Some(&first), None, &mut work);
        assert_eq!(same.content, first.content);
        assert_eq!((work.vertices, work.reused), (0, 1));
        let mut palette = identity_matrix();
        palette[0][3] = 0.2;
        mesh.skin_pose.as_mut().unwrap().palette = Arc::from([palette]);
        let posed = Identity::next(&mesh, Some(&same), None, &mut IdentityWork::default());
        assert_ne!(
            posed.content, same.content,
            "a new pose must reject the rigid-only history mapping"
        );
        let mut changed = geometry.bind_mesh().clone();
        changed.vertices[0][0] += 0.75;
        mesh.skin_pose.as_mut().unwrap().geometry = Arc::new(Skin {
            mesh: changed,
            weights: vec![],
        });
        let new_resource = Identity::next(&mesh, Some(&posed), None, &mut IdentityWork::default());
        assert_ne!(new_resource.content, posed.content);
        assert!(
            Arc::strong_count(&geometry) >= 3,
            "prior identities retain geometry against allocator-address reuse"
        );
    }

    #[test]
    fn culling_frustum_contains_every_shifted_viewport_sample() {
        let view = geometry::camera_constants(Camera::default(), 640, 360);
        for jitter in JITTER {
            let widened = conservative_culling_view(view, [640, 360], jitter);
            for axis in 0..2 {
                for sign in [-1., 1.] {
                    let edge = sign - 2. * jitter[axis] / [640., 360.][axis];
                    assert!(edge.abs() * widened[15] / view[15] <= 1.000001);
                }
            }
            for i in 0..32 {
                if i != 15 {
                    assert_eq!(view[i], widened[i]);
                }
            }
        }
        assert_eq!(conservative_culling_view(view, [640, 360], [0.; 2]), view);
    }

    #[test]
    fn temporal_projection_keeps_pixel_center_rounding() {
        crate::requires_capabilities!(Dxc);
        let source = crate::shader_library::Source::Taa.text();
        let shader = crate::compiler::compile_hlsl(source, "main", "cs_6_0").unwrap();
        let mut protected = std::collections::BTreeSet::new();
        let mut values = std::collections::BTreeMap::new();
        let mut words = &shader.words[5..];
        while !words.is_empty() {
            let count = (words[0] >> 16) as usize;
            let opcode = words[0] & 0xffff;
            assert!(count > 0 && count <= words.len());
            let args = &words[1..count];
            if let (71, [id, 42]) = (opcode, args) {
                protected.insert(*id); // OpDecorate NoContraction
            }
            if matches!(opcode, 43 | 44 | 129 | 131 | 136 | 142) {
                values.insert(args[1], (opcode, &args[2..]));
            }
            words = &words[count..];
        }
        // Follow the operands of (center / size) * 2 - float2(1, 1).
        // Result IDs and unrelated instructions vary with the compiler.
        let scalar = |id: &u32, value: f32| values.get(id) == Some(&(43, &[value.to_bits()][..]));
        let splat = |id: &u32, value: f32| matches!(values.get(id), Some((44, [x, y])) if scalar(x, value) && scalar(y, value));
        let mut projections = 0;
        for (bias, op) in &values {
            let (131, [scale, one]) = op else { continue };
            let Some((142, [division, two])) = values.get(scale) else {
                continue;
            };
            let Some((136, [center, _])) = values.get(division) else {
                continue;
            };
            let Some((129, [_, half])) = values.get(center) else {
                continue;
            };
            if splat(one, 1.0) && scalar(two, 2.0) && splat(half, 0.5) {
                for id in [division, scale, bias] {
                    assert!(protected.contains(id), "unprotected TAA projection %{id}");
                }
                projections += 1;
            }
        }
        assert_eq!(projections, 1, "expected the TAA pixel-center projection");
    }

    #[test]
    fn temporal_culling_preserves_source_ordinals_pixels_and_history_resets() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use crate::RenderPath;
        use module_engine_core::{RenderItem, SceneChange, SceneChangeKind, SceneUpdate};
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut culled = VulkanRenderer::new().unwrap();
            let mut reference = VulkanRenderer::new().unwrap();
            culled.set_scene_culling(SceneCulling::HiZ);
            reference.set_scene_culling(SceneCulling::Off);
            culled.set_culling_stats(true);
            if !culled.capabilities().gpu_frustum_culling {
                eprintln!("temporal culling regression requires the resident indirect path");
                return;
            }
            let mut items = (1..=4)
                .map(|id| {
                    let mut model = identity_matrix();
                    for (axis, row) in model.iter_mut().take(3).enumerate() {
                        row[axis] = 0.25;
                    }
                    model[0][3] = if id == 1 { 1000. } else { id as f32 - 3. };
                    RenderItem {
                        id,
                        mesh: Mesh::cube(),
                        model,
                        color: [id as u8 * 40, 120, 70, 255],
                        material: Default::default(),
                    }
                })
                .collect::<Vec<_>>();
            let mut left = resident::ResidentScene::default();
            let mut right = resident::ResidentScene::default();
            for scene in [&mut left, &mut right] {
                scene
                    .apply(SceneUpdate::Reset {
                        revision: 0,
                        snapshot: SceneSnapshot {
                            items: items.clone(),
                            ..Default::default()
                        },
                    })
                    .unwrap();
            }
            let graph = crate::temporal_graph(path);
            for frame in 0..24 {
                let mesh_changed = frame == 5;
                if mesh_changed {
                    items[2].mesh.vertices[0][0] -= 0.2;
                }
                items[1].model[0][3] = -2.0 + frame as f32 * 0.12;
                if frame > 0 {
                    let changes = items
                        .iter()
                        .map(|item| SceneChange {
                            id: item.id,
                            kind: if item.id == 3 && frame == 20 {
                                SceneChangeKind::Removed
                            } else if item.id == 3 && frame == 21 {
                                SceneChangeKind::Spawned
                            } else {
                                SceneChangeKind::Edited {
                                    moved: true,
                                    material_changed: false,
                                    mesh_changed,
                                }
                            },
                            items: if item.id == 3 && frame == 20 {
                                &[]
                            } else {
                                std::slice::from_ref(item)
                            },
                        })
                        .collect::<Vec<_>>();
                    for scene in [&mut left, &mut right] {
                        scene
                            .apply(SceneUpdate::Delta {
                                base: frame - 1,
                                revision: frame,
                                time: if frame >= 14 {
                                    (frame - 14) as f32 / 60.
                                } else {
                                    frame as f32 / 60.
                                },
                                lights: &[],
                                environment: None,
                                changes: &changes,
                            })
                            .unwrap();
                    }
                }
                if frame == 7 {
                    // A different retained receiver can reuse every authored ID,
                    // public revision and allocation size; it is a different scope.
                    left = resident::ResidentScene::default();
                    right = resident::ResidentScene::default();
                    for scene in [&mut left, &mut right] {
                        scene
                            .apply(SceneUpdate::Reset {
                                revision: frame,
                                snapshot: SceneSnapshot {
                                    items: items.clone(),
                                    time: frame as f32 / 60.,
                                    ..Default::default()
                                },
                            })
                            .unwrap();
                    }
                }
                let camera = Camera {
                    yaw: if frame >= 18 { 1.8 } else { 0. },
                    pitch: 0.,
                    distance: 6.,
                    target: [0.; 3],
                };
                let overrides = RenderOverrides {
                    enabled: BTreeMap::from([("taa".into(), frame != 10)]),
                    ..Default::default()
                };
                let a = culled
                    .render_scene(
                        SceneInput::Retained(&mut left),
                        camera,
                        129,
                        97,
                        &graph,
                        &BTreeMap::new(),
                        &overrides,
                    )
                    .unwrap();
                let b = reference
                    .render_scene(
                        SceneInput::Retained(&mut right),
                        camera,
                        129,
                        97,
                        &graph,
                        &BTreeMap::new(),
                        &overrides,
                    )
                    .unwrap();
                assert_eq!(
                    a.rgba, b.rgba,
                    "{path:?} frame {frame}: indirect source ordinal or jitter changed pixels"
                );
                if frame != 10 {
                    let work = culled.last_frame_work().unwrap();
                    assert_eq!(
                        work.culling_mode,
                        Some(SceneCulling::Frustum),
                        "jitter must not enable integer-aligned Hi-Z"
                    );
                    if frame == 2 {
                        assert_eq!(work.temporal_geometry_hashed_vertices, 0);
                        assert_eq!(work.temporal_identity_reused, 4);
                    }
                    if frame == 5 || frame == 21 {
                        assert!(work.temporal_geometry_hashed_vertices > 0);
                    }
                    eprintln!(
                        "TAA-CULLING-ASSERTED adapter={} path={path:?} frame={frame} mode={:?} candidates={:?} history_sequence={} hashed_vertices={} reused={}",
                        culled.device_name(),
                        work.culling_mode,
                        work.culling_stats,
                        culled.temporal_history.as_ref().unwrap().sequence,
                        work.temporal_geometry_hashed_vertices,
                        work.temporal_identity_reused
                    );
                    if frame == 0 || frame == 7 || frame == 11 || frame == 14 || frame == 18 {
                        assert_eq!(culled.temporal_history.as_ref().unwrap().sequence, 0);
                    }
                } else {
                    assert!(culled.temporal_history.is_none());
                }
            }
        }
    }

    #[test]
    fn rigid_mapping_undoes_current_transform_and_reapplies_previous_pose() {
        let current = [
            [0., -2., 0., 4.],
            [1., 0., 0., -3.],
            [0., 0., 0.5, 2.],
            [0., 0., 0., 1.],
        ];
        let previous = [
            [1., 0., 0., -1.],
            [0., 1., 0., 3.],
            [0., 0., 1., 7.],
            [0., 0., 0., 1.],
        ];
        let transform = module_engine_core::transform_point;
        let map = previous_from_current(current, previous).unwrap();
        for local in [[0., 0., 0.], [-2., 3., 8.], [1., 2., 3.]] {
            assert_eq!(
                transform(map, transform(current, local)),
                transform(previous, local)
            );
        }
        let mut singular = current;
        singular[2][2] = 0.;
        assert!(previous_from_current(singular, previous).is_none());
    }
}

#[cfg(test)]
#[path = "temporal_probe.rs"]
mod probe;
