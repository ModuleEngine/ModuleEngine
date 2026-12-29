//! Admission checks shared by the model and texture entry points.
use super::{Matrix, identity_matrix, multiply_matrices, row_major};
use gltf::mesh::Semantic;
use std::{collections::BTreeMap, fs, io::Read, path::Path};

pub(super) const FILE_BYTES: usize = 128 * 1024 * 1024;
const MODEL_BYTES: usize = 512 * 1024 * 1024;
const MODEL_ERROR: &str = "glTF model exceeds the 512 MiB expanded payload budget";

fn open_regular(path: &Path, kind: &str) -> Result<(fs::File, u64), String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!(
            "{}: expected a regular {kind} file",
            path.display()
        ));
    }
    Ok((file, meta.len()))
}

pub(super) fn read_file(path: &Path, kind: &str, available: usize) -> Result<Vec<u8>, String> {
    let (file, length) = open_regular(path, kind)?;
    read_bounded(file, length, kind, available.min(FILE_BYTES))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Read the encoded bytes once for an import that will publish the same bytes.
pub fn read_import_source(path: &Path) -> Result<Vec<u8>, String> {
    read_file(path, "Import source", FILE_BYTES)
}

/// Preserve the editor's content-based directory prefix without retaining a
/// second full model or texture while the importer validates it independently.
pub fn import_source_hash(path: &Path) -> Result<String, String> {
    let (file, length) = open_regular(path, "Import source")?;
    bounded_hash(file, length, FILE_BYTES as u64).map_err(|e| format!("{}: {e}", path.display()))
}

fn bounded_hash(reader: impl Read, length: u64, limit: u64) -> Result<String, String> {
    use sha2::{Digest, Sha256};

    const TOO_LARGE: &str = "Import source exceeds 128 MiB";
    if length > limit {
        return Err(TOO_LARGE.into());
    }
    let mut hash = Sha256::new();
    let count =
        std::io::copy(&mut reader.take(limit + 1), &mut hash).map_err(|error| error.to_string())?;
    if count > limit {
        return Err(TOO_LARGE.into());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn read_bounded(
    reader: impl Read,
    length: u64,
    kind: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let error = || {
        if limit < FILE_BYTES {
            MODEL_ERROR.to_owned()
        } else {
            format!("{kind} exceeds 128 MiB")
        }
    };
    if length > limit as u64 {
        return Err(error());
    }
    // Metadata can go stale. Stop at one sentinel byte even for a growing file.
    let mut bytes = Vec::with_capacity(length as usize + 1);
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(error());
    }
    Ok(bytes)
}

/// Deterministic charge for data expanded by this loader. Does not estimate
/// allocator overhead, JSON, codec scratch space, animation or GPU memory.
pub(super) struct Payload(usize);

impl Payload {
    pub(super) fn new() -> Self {
        Self(MODEL_BYTES)
    }

    pub(super) fn remaining(&self) -> usize {
        self.0
    }

    pub(super) fn charge(&mut self, bytes: usize) -> Result<(), String> {
        self.0 = self.0.checked_sub(bytes).ok_or(MODEL_ERROR)?;
        Ok(())
    }

    pub(super) fn image(&mut self, width: u32, height: u32) -> Result<(), String> {
        let rgba = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(MODEL_ERROR)?;
        self.charge(rgba)
    }
}

pub(super) struct PlannedNode<'a> {
    pub node: gltf::Node<'a>,
    pub parent: Option<usize>,
    pub transform: Matrix,
}

#[derive(Default)]
pub(super) struct ScenePlan<'a> {
    pub nodes: Vec<PlannedNode<'a>>,
    pub indices: BTreeMap<usize, usize>,
}

impl<'a> ScenePlan<'a> {
    /// Walk just the selected scene, in the same parent-first order used by
    /// skin bindings. Reject over-budget instances before opening dependencies.
    pub(super) fn build(scene: gltf::Scene<'a>, payload: &mut Payload) -> Result<Self, String> {
        let mut plan = Self::default();
        for node in scene.nodes() {
            plan.visit(node, None, 0, payload)?;
        }
        Ok(plan)
    }

    fn visit(
        &mut self,
        node: gltf::Node<'a>,
        parent: Option<usize>,
        depth: usize,
        payload: &mut Payload,
    ) -> Result<(), String> {
        if depth > 128 {
            return Err("glTF hierarchy exceeds 128 levels".into());
        }
        let slot = self.nodes.len();
        if self.indices.insert(node.index(), slot).is_some() {
            return Err("glTF node graph contains a cycle or shared child".into());
        }
        if slot >= 4096 {
            return Err("glTF scene exceeds 4096 nodes".into());
        }
        let parent_matrix = parent.map_or_else(identity_matrix, |i| self.nodes[i].transform);
        let transform = multiply_matrices(parent_matrix, row_major(node.transform().matrix()));
        if !transform.iter().flatten().all(|v| v.is_finite()) {
            return Err("glTF node has nonfinite transform".into());
        }
        if let Some(mesh) = node.mesh() {
            for primitive in mesh.primitives() {
                admit_primitive(primitive, payload)?;
            }
        }
        self.nodes.push(PlannedNode {
            node: node.clone(),
            parent,
            transform,
        });
        for child in node.children() {
            self.visit(child, Some(slot), depth + 1, payload)?;
        }
        Ok(())
    }
}

fn admit_primitive(primitive: gltf::Primitive<'_>, payload: &mut Payload) -> Result<(), String> {
    if primitive.mode() != gltf::mesh::Mode::Triangles {
        return Err("glTF importer supports triangle lists only".into());
    }
    if primitive.morph_targets().next().is_some() {
        return Err("Morph targets are not supported by the glTF importer".into());
    }
    let vertices = primitive
        .get(&Semantic::Positions)
        .ok_or("Primitive POSITION missing or invalid")?
        .count();
    if !(1..=1_000_000).contains(&vertices) {
        return Err("Invalid or excessive model vertices".into());
    }
    let indices = primitive
        .indices()
        .map_or(vertices, |accessor| accessor.count());
    if !indices.is_multiple_of(3) {
        return Err("Primitive triangle index out of range".into());
    }
    // Fixed record charge prevents a huge list of tiny primitives. Account
    // for the widest supported CPU index, regardless of source encoding.
    payload.charge(512)?;
    payload.charge(indices.checked_mul(8).ok_or(MODEL_ERROR)?)?;
    let mut stride = 12;
    for (semantic, bytes) in [
        (Semantic::TexCoords(0), 8),
        (Semantic::Normals, 12),
        (Semantic::Tangents, 16),
    ] {
        if let Some(accessor) = primitive.get(&semantic) {
            if accessor.count() != vertices {
                return Err("Primitive attribute count differs from POSITION".into());
            }
            stride += bytes;
        }
    }
    payload.charge(vertices.checked_mul(stride).ok_or(MODEL_ERROR)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounded_input_refuses_metadata_before_read_and_stops_at_a_growth_sentinel() {
        let mut source = std::io::Cursor::new(b"abcdef");
        let error =
            read_bounded(&mut source, FILE_BYTES as u64 + 1, "Model file", FILE_BYTES).unwrap_err();
        assert!(error.contains("128 MiB"));
        assert_eq!(source.position(), 0);
        assert!(read_bounded(&mut source, 2, "buffer", 3).is_err());
        assert_eq!(source.position(), 4);
        assert_eq!(read_bounded(&mut source, 2, "buffer", 2).unwrap(), b"ef");
    }

    #[test]
    fn import_name_hash_never_scans_past_the_growth_sentinel() {
        let mut source = std::io::Cursor::new(b"abcdef");
        assert!(bounded_hash(&mut source, 4, 3).is_err());
        assert_eq!(source.position(), 0);
        assert!(bounded_hash(&mut source, 2, 3).is_err());
        assert_eq!(source.position(), 4);
        assert_eq!(
            bounded_hash(&b"abc"[..], 3, 3).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn scene_bytes(vertices: usize, instances: usize, primitives: usize) -> Vec<u8> {
        let length = vertices * 12;
        let scene = json!({
            "asset": {"version": "2.0"},
            "buffers": [{"byteLength": length, "uri":"absent.bin"}],
            "bufferViews": [{"buffer":0,"byteLength":length}],
            "accessors": [{"bufferView":0,"componentType":5126,"count":vertices,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
            "meshes": [{"primitives":vec![json!({"attributes":{"POSITION":0}}); primitives]}],
            "nodes": vec![json!({"mesh":0});instances],
            "scenes": [{"nodes":(0..instances).collect::<Vec<_>>()}],
            "scene": 0
        });
        serde_json::to_vec(&scene).unwrap()
    }

    #[test]
    fn scene_cost_includes_repeated_nodes_primitives_and_implicit_indices() {
        let model = gltf::Gltf::from_slice(&scene_bytes(3, 2, 2)).unwrap();
        let exact = 4 * (512 + 3 * (12 + 8));
        let scene = model.default_scene().unwrap();
        let mut budget = Payload(exact);
        let plan = ScenePlan::build(scene.clone(), &mut budget).unwrap();
        assert_eq!(plan.nodes.len(), 2);
        assert_eq!(budget.remaining(), 0);
        assert!(ScenePlan::build(scene, &mut Payload(exact - 1)).is_err());
        assert!(budget.image(1, 1).is_err());
        let mut texture = Payload(16);
        texture.image(2, 2).unwrap();
        assert!(texture.image(1, 1).is_err());
        assert!(Payload::new().image(u32::MAX, u32::MAX).is_err());
    }

    #[test]
    fn oversized_instance_plan_fails_before_reading_an_external_buffer() {
        let root = std::env::temp_dir().join(format!(
            "module-content-plan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("model.gltf");
        fs::write(&path, scene_bytes(99_999, 300, 1)).unwrap();
        let error = crate::load_model(&root, &path).unwrap_err();
        assert!(error.contains(MODEL_ERROR), "{error}");
        fs::write(&path, scene_bytes(99_999, 1, 1)).unwrap();
        let error = crate::load_model(&root, &path).unwrap_err();
        assert!(error.contains("absent.bin"), "{error}");
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
