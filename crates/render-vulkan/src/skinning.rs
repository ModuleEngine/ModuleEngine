use super::{
    Buffer, VulkanError, VulkanRenderer,
    culling::{Layout, descriptors},
    geometry::RESIDENT_VERTEX_BYTES,
    resident::{Buffers, barrier},
};
use ash::vk;
use module_engine_core::{SkinGeometry, SkinPose};
use std::{collections::HashMap, sync::Arc};

const STORAGE: vk::DescriptorType = vk::DescriptorType::STORAGE_BUFFER;
const COMPUTE: vk::PipelineStageFlags = vk::PipelineStageFlags::COMPUTE_SHADER;
const SHADER_READ: vk::AccessFlags = vk::AccessFlags::SHADER_READ;
const SHADER_WRITE: vk::AccessFlags = vk::AccessFlags::SHADER_WRITE;
const TRANSFER_WRITE: vk::AccessFlags = vk::AccessFlags::TRANSFER_WRITE;
const RECORD_WORDS: usize = 8;
const MAX_GROUPS: u32 = 65_535;

pub(super) struct Pipeline {
    layout: Layout,
    shader: vk::Pipeline,
    pub shadows: super::shadows::SkinnedPipeline,
    _context: Arc<super::DeviceLifetime>,
}

impl Pipeline {
    pub fn new(renderer: &VulkanRenderer) -> Result<Self, VulkanError> {
        let mut layout = Layout::new(
            &renderer.device,
            &[(0, STORAGE), (1, STORAGE), (2, STORAGE), (3, STORAGE)],
            vk::ShaderStageFlags::COMPUTE,
            4,
        )?;
        let shader = layout.compute(&renderer.resource_root, crate::shader_library::SKINNING)?;
        let shadows = super::shadows::SkinnedPipeline::new(renderer)?;
        Ok(Self {
            layout,
            shader,
            shadows,
            _context: renderer.context.clone(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PoolOffsets {
    pub vertices: usize,
    pub indices: usize,
    pub bounds: usize,
}

pub(super) struct Range {
    geometry: Arc<dyn SkinGeometry>,
    bind_offset: u32,
    required_joints: usize,
    vertex: u32,
    pub first: u32,
    pub count: u32,
    pub bounds: u32,
}

pub(super) struct SkinLayout {
    start: PoolOffsets,
    pub end: PoolOffsets,
    pub ranges: Vec<Range>,
    pub indices: Vec<[u32; 1]>,
    pub bind: Buffer,
}

impl SkinLayout {
    pub fn vertex_count(&self) -> usize {
        self.end.vertices - self.start.vertices
    }

    pub fn matches(&self, start: PoolOffsets, poses: &[&SkinPose]) -> bool {
        start == self.start
            && self.ranges.len() == poses.len()
            && self
                .ranges
                .iter()
                .zip(poses)
                .all(|(range, pose)| Arc::ptr_eq(&range.geometry, &pose.geometry))
    }

    pub fn new(
        renderer: &VulkanRenderer,
        start: PoolOffsets,
        poses: &[&SkinPose],
        limit: usize,
    ) -> Result<Self, VulkanError> {
        let mut data = Vec::new();
        let mut assets = HashMap::new();
        let mut indices = Vec::new();
        let mut ranges = Vec::with_capacity(poses.len());
        let mut end = start;
        for pose in poses {
            let geometry = &pose.geometry;
            let key = Arc::as_ptr(geometry).cast::<()>();
            let mesh = geometry.bind_mesh();
            let sets = geometry.influences();
            let vertex_count = mesh.vertices.len();
            let index_count = mesh.triangles.len().saturating_mul(3);
            let vertex_limit = limit / RESIDENT_VERTEX_BYTES;
            if vertex_count == 0
                || sets.is_empty()
                || end.vertices.saturating_add(vertex_count) > vertex_limit
                || end.indices.saturating_add(index_count) > limit / 4
                || end.bounds >= limit / 32
            {
                return Err(VulkanError::SceneBufferLimit);
            }
            let (offset, required_joints) = if let Some(&asset) = assets.get(&key) {
                asset
            } else {
                let words = vertex_count.saturating_mul(12 + sets.len().saturating_mul(6));
                if data.len().saturating_add(words) > limit / 4
                    || sets.iter().any(|set| {
                        set.joints.len() != vertex_count || set.weights.len() != vertex_count
                    })
                    || mesh
                        .triangles
                        .as_flattened()
                        .iter()
                        .any(|&i| i >= vertex_count)
                {
                    return Err(VulkanError::SceneBufferLimit);
                }
                let offset = (data.len() * 4) as u32;
                for (i, &position) in mesh.vertices.iter().enumerate() {
                    let uv = mesh.texcoords.get(i).copied().unwrap_or_default();
                    let normal = mesh.normals.get(i).copied().unwrap_or_default();
                    let tangent = mesh.tangents.get(i).copied().unwrap_or_default();
                    data.extend(
                        position
                            .into_iter()
                            .chain(uv)
                            .chain(normal)
                            .chain(tangent)
                            .map(|f| [f.to_bits()]),
                    );
                    for set in sets {
                        let [a, b, c, d] = set.joints[i].map(u32::from);
                        data.extend([[a | b << 16], [c | d << 16]]);
                        data.extend(set.weights[i].map(|f| [f.to_bits()]));
                    }
                }
                let required_joints = sets
                    .iter()
                    .flat_map(|set| set.joints.as_flattened())
                    .copied()
                    .max()
                    .map_or(0, |joint| usize::from(joint) + 1);
                assets.insert(key, (offset, required_joints));
                (offset, required_joints)
            };
            ranges.push(Range {
                geometry: geometry.clone(),
                bind_offset: offset,
                required_joints,
                vertex: end.vertices as u32,
                first: end.indices as u32,
                count: index_count as u32,
                bounds: end.bounds as u32,
            });
            indices.extend(
                mesh.triangles
                    .as_flattened()
                    .iter()
                    .map(|&i| [(end.vertices + i) as u32]),
            );
            end.indices += index_count;
            end.vertices += vertex_count;
            end.bounds += 1;
        }
        Ok(Self {
            start,
            end,
            ranges,
            indices,
            bind: renderer.write_host_storage(&data)?,
        })
    }
}

pub(super) struct SkinFrame {
    pub layout: Arc<SkinLayout>,
    data: Buffer,
}

impl SkinFrame {
    pub fn prepare(
        renderer: &VulkanRenderer,
        layout: Arc<SkinLayout>,
        poses: &[&SkinPose],
        limit: usize,
    ) -> Result<Self, VulkanError> {
        let words = poses.len().saturating_mul(RECORD_WORDS);
        if words > limit / 4 {
            return Err(VulkanError::SceneBufferLimit);
        }
        let mut data = vec![[0_u32]; words];
        let mut palettes = HashMap::new();
        for (i, (pose, range)) in poses.iter().zip(&layout.ranges).enumerate() {
            if pose.palette.len() < range.required_joints {
                return Err(VulkanError::Resource(
                    "Skin palette is shorter than its joint indices".into(),
                ));
            }
            let key = pose.palette.as_ptr();
            let palette_offset = if let Some(&offset) = palettes.get(&key) {
                offset
            } else {
                if data
                    .len()
                    .saturating_add(pose.palette.len().saturating_mul(12))
                    > limit / 4
                {
                    return Err(VulkanError::SceneBufferLimit);
                }
                let offset = (data.len() * 4) as u32;
                data.extend(
                    pose.palette
                        .iter()
                        .flat_map(|matrix| matrix[..3].iter().flatten())
                        .map(|f| [f.to_bits()]),
                );
                palettes.insert(key, offset);
                offset
            };
            let mesh = pose.geometry.bind_mesh();
            let flags =
                u32::from(!mesh.normals.is_empty()) | (u32::from(!mesh.tangents.is_empty()) << 1);
            data[i * RECORD_WORDS..(i + 1) * RECORD_WORDS].copy_from_slice(&[
                [range.bind_offset],
                [mesh.vertices.len() as u32],
                [pose.geometry.influences().len() as u32],
                [palette_offset],
                [range.vertex],
                [range.bounds * 32],
                [flags],
                [0],
            ]);
        }
        Ok(Self {
            layout,
            data: renderer.write_host_storage(&data)?,
        })
    }

    pub fn record(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        pool: vk::DescriptorPool,
        pipeline: &Pipeline,
        buffers: &Buffers,
    ) -> Result<(), VulkanError> {
        // Only the resident path with GPU culling creates a SkinFrame.
        let bounds = &buffers.culling.as_ref().unwrap().bounds;
        let set = descriptors(
            device,
            pool,
            &pipeline.layout,
            &[
                (0, &self.layout.bind),
                (1, &self.data),
                (2, &buffers.vertices),
                (3, bounds),
            ],
            None,
        )?;
        let vertex = vk::PipelineStageFlags::VERTEX_SHADER;
        // The pose suffix is shared by in-flight frames on this graphics queue.
        // Wait for prior culling, vertex reads and pose writes before reuse.
        barrier(
            device,
            command,
            vertex | COMPUTE | vk::PipelineStageFlags::TRANSFER,
            COMPUTE,
            SHADER_READ | SHADER_WRITE | TRANSFER_WRITE,
            SHADER_WRITE,
        );
        // SAFETY: All descriptor buffers are flight-owned or retained, and each
        // group writes its disjoint vertex range and one bounds record.
        unsafe {
            let bind = vk::PipelineBindPoint::COMPUTE;
            device.cmd_bind_pipeline(command, bind, pipeline.shader);
            device.cmd_bind_descriptor_sets(command, bind, pipeline.layout.raw, 0, &[set], &[]);
            let groups = self.layout.ranges.len() as u32;
            for start in (0..groups).step_by(MAX_GROUPS as usize) {
                device.cmd_push_constants(
                    command,
                    pipeline.layout.raw,
                    vk::ShaderStageFlags::COMPUTE,
                    0,
                    &start.to_ne_bytes(),
                );
                device.cmd_dispatch(command, (groups - start).min(MAX_GROUPS), 1, 1);
            }
        }
        barrier(
            device,
            command,
            COMPUTE,
            vertex | COMPUTE,
            SHADER_WRITE,
            SHADER_READ,
        );
        Ok(())
    }
}
