use super::*;
use module_engine_core::{Mesh, identity_matrix, multiply_matrices};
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
    mesh: u64,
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
}

impl Frame {
    pub fn next(
        renderer: &VulkanRenderer,
        pass: &Pass,
        size: [usize; 2],
        view: [f32; 32],
        camera: Camera,
        scene: &SceneSnapshot,
        scene_id: Option<u64>,
    ) -> Result<Self, VulkanError> {
        let scope = Scope {
            pass_id: pass.id.clone(),
            resources: std::array::from_fn(|index| pass.inputs[index].1.clone()),
            size,
            scene: scene_id,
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
        for item in &scene.items {
            let ordinal = instances.entry(item.id).or_insert(0);
            let key = (item.id, *ordinal);
            *ordinal += 1;
            let mesh = mesh_identity(&item.mesh);
            let mapping = previous
                .and_then(|last| last.shapes.get(&key))
                .filter(|before| before.mesh == mesh)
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
                    mesh,
                },
            );
        }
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

fn mesh_identity(mesh: &Mesh) -> u64 {
    let mut hash = DefaultHasher::new();
    if let Some(pose) = &mesh.skin_pose {
        Arc::as_ptr(&pose.geometry).cast::<()>().hash(&mut hash);
        pose.palette.len().hash(&mut hash);
        for value in pose.palette.iter().flatten().flatten() {
            value.to_bits().hash(&mut hash);
        }
        return hash.finish();
    }
    mesh.vertices.len().hash(&mut hash);
    for value in mesh.vertices.iter().flatten() {
        value.to_bits().hash(&mut hash);
    }
    mesh.triangles.hash(&mut hash);
    hash.finish()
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
