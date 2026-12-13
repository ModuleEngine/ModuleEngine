use crate::ModelPrimitive;
use glam::{Mat3, Vec3};
use gltf::{
    accessor::{DataType, Dimensions},
    mesh::Semantic,
};
use module_engine_core::{
    Mesh, PoseModel, PoseNode, SkinGeometry, SkinInfluences as Influences, SkinPose,
    identity_matrix, multiply_matrices, transform_point,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry},
    hash::{Hash, Hasher},
    sync::Arc,
};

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

/// A key uses the imported float bits and every influence in source order.
/// It borrows the decoded influence sets during import.
struct SkinVertexKey<'a> {
    position: [u32; 3],
    influences: &'a [Influences],
    index: usize,
}

impl SkinVertexKey<'_> {
    fn influences(&self) -> impl Iterator<Item = ([u16; 4], [u32; 4])> + '_ {
        self.influences.iter().map(|set| {
            (
                set.joints[self.index],
                set.weights[self.index].map(f32::to_bits),
            )
        })
    }
}

impl PartialEq for SkinVertexKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.position == other.position && self.influences().eq(other.influences())
    }
}

impl Eq for SkinVertexKey<'_> {}

impl Hash for SkinVertexKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.position.hash(state);
        self.influences.len().hash(state);
        for influence in self.influences() {
            influence.hash(state);
        }
    }
}

#[derive(Clone, Debug)]
struct SkinGroups {
    representatives: Vec<usize>,
    by_vertex: Vec<usize>,
}

impl SkinGroups {
    fn build(positions: &[[f32; 3]], influences: &[Influences]) -> Option<Self> {
        // Keep the direct kernel for small primitives and require at least two
        // vertices per group on average to pay for the extra pass and storage.
        if positions.len() < 64 {
            return None;
        }
        let max_groups = positions.len() / 2;
        let mut lookup = HashMap::new();
        let mut representatives = Vec::new();
        let mut by_vertex = Vec::new();
        for (index, position) in positions.iter().enumerate() {
            let key = SkinVertexKey {
                position: position.map(f32::to_bits),
                influences,
                index,
            };
            let group = match lookup.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) if representatives.len() < max_groups => {
                    let group = representatives.len();
                    representatives.push(index);
                    *entry.insert(group)
                }
                Entry::Vacant(_) => return None,
            };
            by_vertex.push(group);
        }
        Some(Self {
            representatives,
            by_vertex,
        })
    }
}

#[derive(Clone, Copy)]
struct SkinDirections {
    frame: Mat3,
    cofactors: Mat3,
    handedness: f32,
}

impl SkinDirections {
    #[inline]
    fn new(frame: Mat3) -> Self {
        // Cofactors transform normals by the inverse transpose up to scale,
        // without division by a possibly singular determinant.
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
        Self {
            frame,
            cofactors,
            handedness,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct PrimitiveSkin {
    pub skin: usize,
    bind: Mesh,
    bind_extent: f32,
    influences: Vec<Influences>,
    groups: Option<SkinGroups>,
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
            bind: mesh.clone(),
            bind_extent: position_extent(positions),
            groups: SkinGroups::build(positions, &influences),
            influences,
        })
    }

    #[inline]
    fn deform_pose(&self, mesh: &mut Mesh, palette: &[Matrix]) -> Result<(), String> {
        match &self.groups {
            Some(groups) => self.deform_groups(mesh, palette, groups),
            None => self.deform(mesh, palette),
        }
    }

    fn deform(&self, mesh: &mut Mesh, palette: &[Matrix]) -> Result<(), String> {
        let has_normals = !self.bind.normals.is_empty();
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
        for (i, &position) in self.bind.vertices.iter().enumerate() {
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
                let normal = cofactors * Vec3::from_array(self.bind.normals[i]) * handedness;
                mesh.normals[i] = normal.normalize_or_zero().to_array();
                if let Some(&[x, y, z, sign]) = self.bind.tangents.get(i) {
                    let tangent = frame * Vec3::new(x, y, z);
                    let [x, y, z] = tangent.normalize_or_zero().to_array();
                    mesh.tangents[i] = [x, y, z, sign * handedness];
                }
            }
        }
        Ok(())
    }

    fn deform_groups(
        &self,
        mesh: &mut Mesh,
        palette: &[Matrix],
        groups: &SkinGroups,
    ) -> Result<(), String> {
        let has_normals = !self.bind.normals.is_empty();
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
        let count = groups.representatives.len();
        let mut points = Vec::with_capacity(count);
        let mut directions = Vec::with_capacity(if axes.is_empty() { 0 } else { count });
        for &i in &groups.representatives {
            let (point, frame) = self.blend(i, palette, &axes)?;
            points.push(point);
            if !axes.is_empty() {
                directions.push(SkinDirections::new(frame));
            }
        }
        for (point, &group) in mesh.vertices.iter_mut().zip(&groups.by_vertex) {
            *point = points[group];
        }
        if !directions.is_empty() {
            for (i, &group) in groups.by_vertex.iter().enumerate() {
                self.write_directions(mesh, i, directions[group]);
            }
        }
        Ok(())
    }

    #[inline]
    fn blend(
        &self,
        i: usize,
        palette: &[Matrix],
        axes: &[Mat3],
    ) -> Result<([f32; 3], Mat3), String> {
        let position = self.bind.vertices[i];
        let mut point = Vec3::ZERO;
        let mut frame = Mat3::ZERO;
        for set in &self.influences {
            for (joint, weight) in set.joints[i].into_iter().zip(set.weights[i]) {
                if weight > 0. {
                    let joint = joint as usize;
                    point += Vec3::from_array(transform_point(palette[joint], position)) * weight;
                    if !axes.is_empty() {
                        frame += axes[joint] * weight;
                    }
                }
            }
        }
        if !point.is_finite() {
            return Err("glTF skin produced a nonfinite vertex".into());
        }
        Ok((point.to_array(), frame))
    }

    #[inline]
    fn write_directions(&self, mesh: &mut Mesh, i: usize, directions: SkinDirections) {
        let normal =
            directions.cofactors * Vec3::from_array(self.bind.normals[i]) * directions.handedness;
        mesh.normals[i] = normal.normalize_or_zero().to_array();
        if let Some(&[x, y, z, sign]) = self.bind.tangents.get(i) {
            let tangent = directions.frame * Vec3::new(x, y, z);
            let [x, y, z] = tangent.normalize_or_zero().to_array();
            mesh.tangents[i] = [x, y, z, sign * directions.handedness];
        }
    }
}

fn position_extent(positions: &[[f32; 3]]) -> f32 {
    positions
        .as_flattened()
        .iter()
        .map(|p| p.abs())
        .fold(0., f32::max)
}

impl SkinGeometry for PrimitiveSkin {
    fn bind_mesh(&self) -> &Mesh {
        &self.bind
    }

    fn influences(&self) -> &[Influences] {
        &self.influences
    }

    fn deform_cpu(&self, palette: &[Matrix]) -> Result<Mesh, String> {
        let mut mesh = self.bind.clone();
        self.deform_pose(&mut mesh, palette)?;
        Ok(mesh)
    }
}

#[derive(Clone, Debug)]
pub(super) struct PrimitiveNode {
    pub node: usize,
    pub skin: Option<Arc<PrimitiveSkin>>,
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
                skin.deform_pose(&mut primitive.mesh, &palettes[&skin.skin])?;
            }
        }
        Ok(())
    }

    pub fn deform(
        &self,
        primitives: &[ModelPrimitive],
        pose: &[Matrix],
        defer_skin: bool,
    ) -> Result<Vec<ModelPrimitive>, String> {
        if pose.len() != self.pose.nodes.len() {
            return Err("Pose solver returned a different node count".into());
        }
        let globals = self.global_matrices(pose.iter().copied())?;
        let mut palettes = self.palettes(&globals)?;
        let shared: BTreeMap<_, Arc<[Matrix]>> = if defer_skin {
            std::mem::take(&mut palettes)
                .into_iter()
                .map(|(id, rows)| (id, rows.into()))
                .collect()
        } else {
            BTreeMap::new()
        };
        primitives
            .iter()
            .zip(&self.primitives)
            .map(|(primitive, binding)| {
                let (mesh, transform) = match &binding.skin {
                    Some(skin) if defer_skin => {
                        let palette = &shared[&skin.skin];
                        // Leave room for ordered floating point products and sums.
                        // Extreme finite inputs retain the CPU error behavior.
                        let extent = palette
                            .iter()
                            .flat_map(|matrix| &matrix[..3])
                            .map(|row| {
                                let [x, y, z, t] = row.map(|v| f64::from(v.abs()));
                                (x + y + z) * f64::from(skin.bind_extent) + t
                            })
                            .fold(0., f64::max)
                            * 2.;
                        let mesh = if extent > f64::from(f32::MAX) / 4. {
                            skin.deform_cpu(palette)?
                        } else {
                            Mesh {
                                skin_pose: Some(SkinPose {
                                    geometry: skin.clone(),
                                    palette: palette.clone(),
                                    extent: extent as f32,
                                }),
                                ..Mesh::default()
                            }
                        };
                        (mesh, identity_matrix())
                    }
                    Some(skin) => {
                        let mut mesh = primitive.mesh.clone();
                        skin.deform_pose(&mut mesh, &palettes[&skin.skin])?;
                        (mesh, identity_matrix())
                    }
                    None => (primitive.mesh.clone(), globals[binding.node]),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn skin(mesh: &Mesh, influences: Vec<Influences>) -> PrimitiveSkin {
        PrimitiveSkin {
            skin: 0,
            bind: mesh.clone(),
            bind_extent: position_extent(&mesh.vertices),
            groups: SkinGroups::build(&mesh.vertices, &influences),
            influences,
        }
    }

    fn bits<const N: usize>(rows: &[[f32; N]]) -> Vec<[u32; N]> {
        rows.iter().map(|row| row.map(f32::to_bits)).collect()
    }

    #[test]
    fn grouped_skin_preserves_seams_directions_and_ordered_influences_for_each_pose() {
        let mut mesh = Mesh {
            vertices: vec![[1., 2., 3.]; 64],
            normals: vec![[1., 0., 0.]; 64],
            texcoords: (0..64).map(|i| [i as f32 / 64., 0.]).collect(),
            tangents: vec![[0., 1., 0., 1.]; 64],
            triangles: vec![[0, 2, 1], [1, 2, 3], [3, 63, 0]],
            ..Mesh::default()
        };
        mesh.normals[1] = [0., 1., 0.];
        mesh.tangents[1] = [0., 0., 1., -1.];
        mesh.vertices[3][2] = f32::from_bits(3_f32.to_bits() + 1);
        let mut influences = vec![
            Influences {
                joints: vec![[0, 1, 0, 1]; 64],
                weights: vec![[0.375, 0.125, 0., 0.]; 64],
            },
            Influences {
                joints: vec![[1, 0, 1, 0]; 64],
                weights: vec![[0.125, 0.375, 0., 0.]; 64],
            },
        ];
        influences[1].weights[2] = [0.25, 0.25, 0., 0.];
        influences[0].joints[4] = [1, 0, 0, 1];
        influences[0].weights[4] = [0.125, 0.375, 0., 0.];
        influences[1].weights[5][2] = -0.;
        let mut skin = skin(&mesh, influences);
        let groups = skin.groups.take().unwrap();
        assert_eq!(groups.representatives, [0, 2, 3, 4, 5]);
        assert_eq!(groups.by_vertex[0], groups.by_vertex[1]);
        assert_eq!(groups.by_vertex[0], groups.by_vertex[63]);

        let mut reflected = identity_matrix();
        reflected[0][0] = -2.;
        reflected[1][1] = 3.;
        let mut reflected_shifted = reflected;
        reflected_shifted[0][3] = 8.;
        let mut singular = reflected;
        singular[1][1] = 0.;
        for palette in [
            [reflected, reflected_shifted],
            [singular, singular],
            [identity_matrix(), identity_matrix()],
        ] {
            let mut direct = mesh.clone();
            let mut grouped = mesh.clone();
            skin.deform_pose(&mut direct, &palette).unwrap();
            skin.groups = Some(groups.clone());
            skin.deform_pose(&mut grouped, &palette).unwrap();
            skin.groups = None;
            assert_eq!(bits(&direct.vertices), bits(&grouped.vertices));
            assert_eq!(bits(&direct.normals), bits(&grouped.normals));
            assert_eq!(bits(&direct.tangents), bits(&grouped.tangents));
            assert_eq!(bits(&mesh.texcoords), bits(&grouped.texcoords));
            assert_eq!(mesh.triangles, grouped.triangles);
            assert_eq!(grouped.vertices[0], grouped.vertices[1]);
            assert_ne!(grouped.normals[0], grouped.normals[1]);
            if palette[0] == reflected {
                assert_eq!(grouped.vertices[0], [0., 6., 3.]);
                assert_eq!(grouped.vertices[2], [1., 6., 3.]);
                assert_eq!(grouped.normals[0], [-1., 0., 0.]);
                assert_eq!(grouped.tangents[0], [0., 1., 0., -1.]);
                assert_eq!(grouped.tangents[1], [0., 0., 1., 1.]);
            }
        }
    }

    #[test]
    fn mostly_unique_indexed_skin_keeps_direct_deformation() {
        let mut mesh = Mesh {
            vertices: (0..128).map(|i| [i as f32, 0., 0.]).collect(),
            triangles: (1..126).map(|i| [0, i, i + 1]).collect(),
            ..Default::default()
        };
        mesh.vertices[127] = mesh.vertices[0];
        mesh.triangles.push([1, 126, 127]);
        let skin = skin(
            &mesh,
            vec![Influences {
                joints: vec![[0; 4]; 128],
                weights: vec![[1., 0., 0., 0.]; 128],
            }],
        );
        assert!(skin.groups.is_none());
        let mut translated = identity_matrix();
        translated[1][3] = 4.;
        let mut posed = mesh.clone();
        skin.deform_pose(&mut posed, &[translated]).unwrap();
        assert_eq!(posed.triangles, mesh.triangles);
        for (i, point) in posed.vertices.iter().enumerate() {
            assert_eq!(*point, [mesh.vertices[i][0], 4., 0.]);
        }
    }
}
