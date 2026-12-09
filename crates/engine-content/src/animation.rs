use crate::ModelPrimitive;
use glam::{Mat3, Vec3};
use gltf::{
    accessor::{DataType, Dimensions},
    mesh::Semantic,
};
use module_engine_core::{
    Mesh, PoseModel, PoseNode, identity_matrix, multiply_matrices, transform_point,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Matrix = [[f32; 4]; 4];

pub(super) fn row_major(columns: Matrix) -> Matrix {
    std::array::from_fn(|row| std::array::from_fn(|column| columns[column][row]))
}

#[derive(Clone, Debug)]
pub(super) struct Skin {
    skeleton: Option<usize>,
    joints: Vec<usize>,
    inverse_binds: Vec<Matrix>,
}

impl Skin {
    pub fn read(
        skin: gltf::Skin<'_>,
        buffers: &[Vec<u8>],
        joint_budget: &mut usize,
    ) -> Result<Self, String> {
        let count = skin.joints().len();
        if count == 0 || count > 4096 {
            return Err("glTF skin must have between one and 4096 joints".into());
        }
        *joint_budget = joint_budget
            .checked_sub(count)
            .ok_or("glTF exceeds 32,768 skin joint bindings")?;
        let joints = skin.joints().map(|joint| joint.index()).collect::<Vec<_>>();
        if joints.iter().collect::<BTreeSet<_>>().len() != count {
            return Err("glTF skin repeats a joint".into());
        }
        let inverse_binds = if let Some(accessor) = skin.inverse_bind_matrices() {
            if accessor.data_type() != DataType::F32
                || accessor.dimensions() != Dimensions::Mat4
                || accessor.normalized()
                || accessor.count() < count
            {
                return Err("Invalid glTF inverse bind matrix accessor".into());
            }
            skin.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice))
                .read_inverse_bind_matrices()
                .ok_or("Unreadable glTF inverse bind matrices")?
                .take(count)
                .map(row_major)
                .collect()
        } else {
            vec![identity_matrix(); count]
        };
        if inverse_binds.len() != count
            || inverse_binds
                .iter()
                .any(|m| m[3] != [0., 0., 0., 1.] || !m.iter().flatten().all(|v| v.is_finite()))
        {
            return Err("glTF inverse bind matrices must be finite and affine".into());
        }
        Ok(Self {
            skeleton: skin.skeleton().map(|node| node.index()),
            joints,
            inverse_binds,
        })
    }

    fn resolve_nodes(
        &mut self,
        node_indices: &BTreeMap<usize, usize>,
        nodes: &[PoseNode],
    ) -> Result<(), String> {
        let resolve = |id: usize| {
            node_indices
                .get(&id)
                .copied()
                .ok_or_else(|| format!("glTF joint or skeleton node {id} is outside the scene"))
        };
        for joint in &mut self.joints {
            *joint = resolve(*joint)?;
        }
        let ancestors = |node| std::iter::successors(Some(node), |&i: &usize| nodes[i].parent);
        let root = match self.skeleton {
            Some(id) => resolve(id)?,
            None => ancestors(self.joints[0]).last().unwrap(),
        };
        if self
            .joints
            .iter()
            .any(|&joint| !ancestors(joint).any(|node| node == root))
        {
            return Err("glTF skin joints must share a skeleton root".into());
        }
        Ok(())
    }

    pub fn joint_count(&self) -> usize {
        self.joints.len()
    }

    fn palette(&self, globals: &[Matrix]) -> Result<Vec<Matrix>, String> {
        self.joints
            .iter()
            .zip(&self.inverse_binds)
            .map(|(&joint, &inverse)| {
                let matrix = multiply_matrices(globals[joint], inverse);
                if !matrix.iter().flatten().all(|v| v.is_finite()) {
                    return Err("glTF skin produced a nonfinite joint matrix".into());
                }
                Ok(matrix)
            })
            .collect()
    }
}

#[derive(Clone, Debug)]
struct Influences {
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
}

#[derive(Clone, Debug)]
pub(super) struct PrimitiveSkin {
    pub skin: usize,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    tangents: Vec<[f32; 4]>,
    influences: Vec<Influences>,
}

impl PrimitiveSkin {
    pub fn read(
        skin: usize,
        joint_count: usize,
        primitive: &gltf::Primitive<'_>,
        mesh: &Mesh,
        buffers: &[Vec<u8>],
        influence_budget: &mut usize,
    ) -> Result<Self, String> {
        let positions = &mesh.vertices;
        let sets = primitive
            .attributes()
            .filter_map(|(semantic, _)| match semantic {
                Semantic::Joints(set) | Semantic::Weights(set) => Some(set),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        if sets.is_empty() {
            return Err("Skinned glTF primitive requires JOINTS_0 and WEIGHTS_0".into());
        }
        *influence_budget = positions
            .len()
            .checked_mul(4)
            .and_then(|count| count.checked_mul(sets.len()))
            .and_then(|count| influence_budget.checked_sub(count))
            .ok_or("glTF exceeds eight million vertex skin influences")?;
        let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
        let mut influences = Vec::with_capacity(sets.len());
        let mut totals = vec![0.; positions.len()];
        for (expected, set) in sets.into_iter().enumerate() {
            if expected != set as usize {
                return Err(
                    "glTF skin influence sets must start at zero and be consecutive".into(),
                );
            }
            let joints = primitive
                .get(&Semantic::Joints(set))
                .ok_or_else(|| format!("Skinned glTF primitive is missing JOINTS_{set}"))?;
            let weights = primitive
                .get(&Semantic::Weights(set))
                .ok_or_else(|| format!("Skinned glTF primitive is missing WEIGHTS_{set}"))?;
            if joints.dimensions() != Dimensions::Vec4
                || !matches!(joints.data_type(), DataType::U8 | DataType::U16)
                || joints.normalized()
                || joints.count() != positions.len()
                || weights.dimensions() != Dimensions::Vec4
                || weights.count() != positions.len()
                || !match weights.data_type() {
                    DataType::F32 => !weights.normalized(),
                    DataType::U8 | DataType::U16 => weights.normalized(),
                    _ => false,
                }
            {
                return Err(format!(
                    "Invalid glTF JOINTS_{set} or WEIGHTS_{set} accessor"
                ));
            }
            let joints = reader
                .read_joints(set)
                .ok_or("Unreadable glTF vertex joint indices")?
                .into_u16()
                .collect::<Vec<_>>();
            let weights = reader
                .read_weights(set)
                .ok_or("Unreadable glTF vertex weights")?
                .into_f32()
                .collect::<Vec<_>>();
            if joints.len() != positions.len()
                || weights.len() != positions.len()
                || joints
                    .iter()
                    .flatten()
                    .any(|&joint| joint as usize >= joint_count)
                || weights.iter().flatten().any(|w| !(0. ..=1.).contains(w))
            {
                return Err("glTF vertex joint indices or weights are out of range".into());
            }
            for (total, weights) in totals.iter_mut().zip(&weights) {
                *total += weights.iter().sum::<f32>();
            }
            influences.push(Influences { joints, weights });
        }
        if totals.contains(&0.) {
            return Err("glTF skin vertex has zero total weight".into());
        }
        for set in &mut influences {
            for (weights, total) in set.weights.iter_mut().zip(&totals) {
                for weight in weights {
                    *weight /= total;
                }
            }
        }
        Ok(Self {
            skin,
            positions: positions.clone(),
            normals: mesh.normals.clone(),
            tangents: mesh.tangents.clone(),
            influences,
        })
    }

    fn deform(&self, mesh: &mut Mesh, palette: &[Matrix]) -> Result<(), String> {
        let has_normals = !self.normals.is_empty();
        let axes = if has_normals {
            palette
                .iter()
                .map(|m| {
                    Mat3::from_cols_array(&[
                        m[0][0], m[1][0], m[2][0], m[0][1], m[1][1], m[2][1], m[0][2], m[1][2],
                        m[2][2],
                    ])
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for (i, &position) in self.positions.iter().enumerate() {
            let mut point = Vec3::ZERO;
            let mut frame = Mat3::ZERO;
            for set in &self.influences {
                for (joint, weight) in set.joints[i].into_iter().zip(set.weights[i]) {
                    if weight > 0. {
                        let joint = joint as usize;
                        point +=
                            Vec3::from_array(transform_point(palette[joint], position)) * weight;
                        if has_normals {
                            frame += axes[joint] * weight;
                        }
                    }
                }
            }
            if !point.is_finite() {
                return Err("glTF skin produced a nonfinite vertex".into());
            }
            mesh.vertices[i] = point.to_array();
            if has_normals {
                // The cofactor transforms normals by the inverse transpose up
                // to scale, without division by a possibly singular determinant.
                let cofactors = Mat3::from_cols(
                    frame.y_axis.cross(frame.z_axis),
                    frame.z_axis.cross(frame.x_axis),
                    frame.x_axis.cross(frame.y_axis),
                );
                let handedness = if frame.x_axis.dot(cofactors.x_axis) < 0. {
                    -1.
                } else {
                    1.
                };
                let normal = cofactors * Vec3::from_array(self.normals[i]) * handedness;
                mesh.normals[i] = normal.normalize_or_zero().to_array();
                if let Some(&[x, y, z, sign]) = self.tangents.get(i) {
                    let tangent = frame * Vec3::new(x, y, z);
                    let [x, y, z] = tangent.normalize_or_zero().to_array();
                    mesh.tangents[i] = [x, y, z, sign * handedness];
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(super) struct PrimitiveNode {
    pub node: usize,
    pub skin: Option<PrimitiveSkin>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Rig {
    pub pose: PoseModel,
    pub skins: BTreeMap<usize, Skin>,
    pub primitives: Vec<PrimitiveNode>,
}

impl Rig {
    pub fn resolve(
        &mut self,
        document: &gltf::Document,
        node_indices: &BTreeMap<usize, usize>,
        buffers: &[Vec<u8>],
    ) -> Result<(), String> {
        for skin in self.skins.values_mut() {
            skin.resolve_nodes(node_indices, &self.pose.nodes)?;
        }
        for skin in self.skins.values() {
            for &joint in &skin.joints {
                self.pose.nodes[joint].joint = true;
            }
        }
        self.pose.clips = crate::gltf_clips::read_clips(document, node_indices, buffers)?;
        Ok(())
    }

    pub fn bake_rest(&self, primitives: &mut [ModelPrimitive]) -> Result<(), String> {
        if self.skins.is_empty() {
            return Ok(());
        }
        let globals = self.global_matrices(self.pose.nodes.iter().map(|node| node.rest))?;
        let palettes = self.palettes(&globals)?;
        for (primitive, binding) in primitives.iter_mut().zip(&self.primitives) {
            if let Some(skin) = &binding.skin {
                // Joint palettes already transform into scene space. The mesh
                // node's transform is ignored for its own skinned geometry.
                primitive.transform = identity_matrix();
                skin.deform(&mut primitive.mesh, &palettes[&skin.skin])?;
            }
        }
        Ok(())
    }

    pub fn deform(
        &self,
        primitives: &[ModelPrimitive],
        pose: &[Matrix],
    ) -> Result<Vec<ModelPrimitive>, String> {
        if pose.len() != self.pose.nodes.len() {
            return Err("Pose solver returned a different node count".into());
        }
        let globals = self.global_matrices(pose.iter().copied())?;
        let palettes = self.palettes(&globals)?;
        primitives
            .iter()
            .zip(&self.primitives)
            .map(|(primitive, binding)| {
                let mut mesh = primitive.mesh.clone();
                let transform = match &binding.skin {
                    Some(skin) => {
                        skin.deform(&mut mesh, &palettes[&skin.skin])?;
                        identity_matrix()
                    }
                    None => globals[binding.node],
                };
                Ok(ModelPrimitive {
                    mesh,
                    material: primitive.material.clone(),
                    transform,
                })
            })
            .collect()
    }

    fn global_matrices(
        &self,
        locals: impl IntoIterator<Item = Matrix>,
    ) -> Result<Vec<Matrix>, String> {
        let mut globals = Vec::with_capacity(self.pose.nodes.len());
        for (node, local) in self.pose.nodes.iter().zip(locals) {
            let parent = node
                .parent
                .map_or_else(identity_matrix, |slot| globals[slot]);
            let matrix = multiply_matrices(parent, local);
            if !matrix.iter().flatten().all(|value| value.is_finite()) {
                return Err("Animation pose produced a nonfinite node transform".into());
            }
            globals.push(matrix);
        }
        Ok(globals)
    }

    fn palettes(&self, globals: &[Matrix]) -> Result<BTreeMap<usize, Vec<Matrix>>, String> {
        self.skins
            .iter()
            .map(|(&id, skin)| skin.palette(globals).map(|palette| (id, palette)))
            .collect()
    }
}
