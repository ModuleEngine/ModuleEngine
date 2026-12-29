use super::{
    Buffer, FrameWork, MaterialSet, VulkanError, VulkanRenderer,
    materials::MaterialUploads,
    skinning::{PoolOffsets, SkinFrame, SkinLayout},
};
use ash::vk;
use module_engine_core::{
    AlphaMode, Mesh, RenderItem, RenderScene, SceneSnapshot, SceneSync, SceneUpdate,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    mem::{size_of, size_of_val},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// The R1.6 receiver remains authoritative for order, contents and revisions.
/// A busy or failed submission leaves its pending edits available for retry.
pub struct ResidentScene {
    id: u64,
    scene: RenderScene,
    rebuild: bool,
    moved: Vec<usize>,
    changed_groups: HashSet<u64>,
    deformed: BTreeSet<u64>,
    shadow_revision: u64,
    shadow_reset_revision: u64,
    shadow_groups: HashMap<u64, u64>,
    temporal_mesh_reset_revision: u64,
    temporal_mesh_revisions: HashMap<u64, u64>,
}

impl Default for ResidentScene {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            scene: RenderScene::default(),
            rebuild: true,
            moved: Vec::new(),
            changed_groups: HashSet::new(),
            deformed: BTreeSet::new(),
            shadow_revision: 0,
            shadow_reset_revision: 0,
            shadow_groups: HashMap::new(),
            temporal_mesh_reset_revision: 0,
            temporal_mesh_revisions: HashMap::new(),
        }
    }
}

impl ResidentScene {
    pub(crate) fn set_deformed_objects(&mut self, objects: &BTreeSet<u64>) {
        if self.deformed != *objects {
            self.deformed.clone_from(objects);
            self.require_reconciliation();
        }
    }

    pub fn sync(&self) -> SceneSync {
        self.scene.sync()
    }

    pub fn snapshot(&self) -> Result<&SceneSnapshot, String> {
        self.scene.snapshot()
    }

    pub fn apply(&mut self, update: SceneUpdate<'_>) -> Result<(), String> {
        use module_engine_core::SceneChangeKind::Edited;
        let changes = match &update {
            SceneUpdate::Reset { .. } => None,
            SceneUpdate::Delta { changes, .. } => Some(*changes),
        };
        let changes_layout = |kind| {
            !matches!(
                kind,
                Edited {
                    mesh_changed: false,
                    material_changed: false,
                    ..
                }
            )
        };
        let incremental_model = !self.rebuild
            && self.changed_groups.is_empty()
            && changes
                .is_some_and(|changes| changes.iter().all(|change| !changes_layout(change.kind)));
        self.scene.apply_with_edits(update, |range| {
            if incremental_model {
                self.moved.extend(range);
            }
        })?;
        if changes.is_none_or(|changes| !changes.is_empty()) {
            self.shadow_revision = self.shadow_revision.wrapping_add(1);
            // Each retired frame slot may have missed several accepted deltas.
            if let Some(changes) = changes {
                for change in changes {
                    // RenderScene only replaces mesh bytes for these accepted edits.
                    // Model/material-only changes leave the retained mesh immutable.
                    if !matches!(
                        change.kind,
                        Edited {
                            mesh_changed: false,
                            ..
                        }
                    ) {
                        if change.items.is_empty() {
                            self.temporal_mesh_revisions.remove(&change.id);
                        } else {
                            self.temporal_mesh_revisions
                                .insert(change.id, self.shadow_revision);
                        }
                    }
                    if change.items.is_empty() {
                        self.shadow_groups.remove(&change.id);
                    } else {
                        self.shadow_groups.insert(change.id, self.shadow_revision);
                    }
                }
            } else {
                self.shadow_groups.clear();
                self.shadow_reset_revision = self.shadow_revision;
                self.temporal_mesh_reset_revision = self.shadow_revision;
                self.temporal_mesh_revisions.clear();
            }
        }
        if let Some(changes) = changes {
            if !self.rebuild && !incremental_model {
                self.changed_groups.extend(
                    changes
                        .iter()
                        .filter(|change| changes_layout(change.kind))
                        .map(|change| change.id),
                );
                self.moved.clear();
            }
        } else {
            self.require_reconciliation();
        }
        // Failed/busy submissions can accumulate edits. Reconcile against the
        // current list if the journal would exceed the size of the scene.
        if self.moved.len() + self.changed_groups.len() > self.scene.snapshot()?.items.len() {
            self.require_reconciliation();
        }
        Ok(())
    }

    pub(super) fn require_reconciliation(&mut self) {
        self.rebuild = true;
        self.moved.clear();
        self.changed_groups.clear();
    }

    pub(super) fn shadow_key(&self) -> (u64, u64) {
        (self.id, self.shadow_revision)
    }

    pub(super) fn caster_revision(&self, id: u64) -> u64 {
        self.shadow_groups
            .get(&id)
            .copied()
            .unwrap_or(self.shadow_reset_revision)
    }

    pub(super) fn temporal_mesh_revision(&self, id: u64) -> u64 {
        self.temporal_mesh_revisions
            .get(&id)
            .copied()
            .unwrap_or(self.temporal_mesh_reset_revision)
    }

    fn accepted(&mut self) {
        self.rebuild = false;
        self.moved.clear();
        self.changed_groups.clear();
    }
}

#[derive(Clone, Copy, Default)]
struct MeshRange {
    first: u32,
    count: u32,
    extent: f32,
    bounds: u32,
}

/// Layout of a posed suffix after a successful resident submission. The range
/// addresses the committed index buffer. Positions and directions stay live.
struct PosedLayout {
    first: u32,
    count: u32,
    vertices: usize,
    triangles: Vec<[usize; 3]>,
    uv: Vec<[u32; 2]>,
    sequential: bool,
}

impl PosedLayout {
    fn new(mesh: &Mesh, range: MeshRange, budget: &mut usize) -> Option<Self> {
        let vertices = mesh.vertices.len();
        // The ordinary pack skips invalid triangles. Only completely valid
        // input can use the fixed topology on a later pose.
        if mesh.triangles.len().checked_mul(3) != Some(range.count as usize)
            || (!mesh.texcoords.is_empty() && mesh.texcoords.len() != vertices)
            || !mesh.vertices.as_flattened().iter().all(|v| v.is_finite())
        {
            return None;
        }
        let bytes = std::mem::size_of_val(mesh.triangles.as_slice())
            .checked_add(std::mem::size_of_val(mesh.texcoords.as_slice()))?
            .checked_add(size_of::<Self>())?;
        *budget = budget.checked_sub(bytes)?;
        Some(Self {
            first: range.first,
            count: range.count,
            vertices,
            triangles: mesh.triangles.clone(),
            uv: mesh
                .texcoords
                .iter()
                .map(|uv| uv.map(f32::to_bits))
                .collect(),
            sequential: mesh
                .triangles
                .as_flattened()
                .iter()
                .copied()
                .eq(0..vertices),
        })
    }

    fn matches(&self, mesh: &Mesh) -> bool {
        self.vertices == mesh.vertices.len()
            && self.triangles.as_flattened() == mesh.triangles.as_flattened()
            && self.uv.as_flattened().iter().copied().eq(mesh
                .texcoords
                .as_flattened()
                .iter()
                .map(|v| v.to_bits()))
            && mesh.vertices.as_flattened().iter().all(|v| v.is_finite())
    }
}

type MeshEntries = HashMap<u64, Vec<(Mesh, MeshRange)>>;

#[derive(Default)]
struct MeshPool {
    meshes: MeshEntries,
    retained_bytes: usize,
    vertex_count: usize,
    index_count: usize,
    bounds_count: usize,
    corner_count: usize,
}

// Count the owned immutable CPU mesh entries, excluding container slack and
// allocator overhead. Geometry referenced by more than one object is stored once.
fn mesh_entry_bytes(mesh: &Mesh) -> usize {
    size_of::<(Mesh, MeshRange)>()
        + size_of_val(mesh.vertices.as_slice())
        + size_of_val(mesh.triangles.as_slice())
        + size_of_val(mesh.texcoords.as_slice())
        + size_of_val(mesh.normals.as_slice())
        + size_of_val(mesh.tangents.as_slice())
}

impl MeshPool {
    fn mostly_obsolete(&self, scene: &SceneSnapshot) -> bool {
        // Avoid repacking on small edits. Counting duplicate instances and posed
        // meshes here deliberately overestimates the live immutable set.
        if self.retained_bytes < 1024 * 1024 {
            return false;
        }
        let mut live = 0usize;
        for item in &scene.items {
            live = live.saturating_add(mesh_entry_bytes(&item.mesh));
            if live.saturating_mul(2) >= self.retained_bytes {
                return false;
            }
        }
        true
    }

    fn commit(&mut self, upload: MeshUpload, persistent: MeshPrefix) {
        self.vertex_count += persistent.vertices;
        self.index_count += persistent.indices;
        self.bounds_count += persistent.bounds;
        self.corner_count += upload.corners.len();
        for (key, entries) in upload.meshes {
            for (mesh, _) in &entries {
                self.retained_bytes = self.retained_bytes.saturating_add(mesh_entry_bytes(mesh));
            }
            self.meshes.entry(key).or_default().extend(entries);
        }
    }
}

/// Counts of immutable rows preceding the current pose in an upload. Corners
/// are always persistent: one ascending sequence serves every triangle list.
#[derive(Default)]
struct MeshPrefix {
    vertices: usize,
    indices: usize,
    bounds: usize,
}

/// Only a successful submission makes new mesh positions and indices part of
/// the device pool. A fallback or pre-submit error drops its speculative suffix.
#[derive(Default)]
struct MeshUpload {
    meshes: MeshEntries,
    vertices: Vec<super::geometry::ResidentVertex>,
    indices: Vec<[u32; 1]>,
    bounds: Vec<[u32; 8]>,
    corners: Vec<[u32; 1]>,
}

fn positions(mesh: &Mesh) -> impl Iterator<Item = u32> + '_ {
    mesh.vertices
        .iter()
        .flatten()
        .chain(mesh.texcoords.iter().flatten())
        .chain(mesh.normals.iter().flatten())
        .chain(mesh.tangents.iter().flatten())
        .map(|v| v.to_bits())
}

fn pack_vertex(
    mesh: &Mesh,
    i: usize,
    [x, y, z]: [f32; 3],
    [u, v]: [u32; 2],
) -> super::geometry::ResidentVertex {
    let normal = mesh
        .normals
        .get(i)
        .map_or(0, |n| super::geometry::pack_direction(*n, 1.));
    let tangent = mesh.tangents.get(i).map_or(0, |&[x, y, z, sign]| {
        super::geometry::pack_direction([x, y, z], sign)
    });
    let [x, y, z] = [x, y, z].map(f32::to_bits);
    [x, y, z, u, v, normal, tangent]
}

fn pack_bounds(positions: impl Iterator<Item = [f32; 3]>) -> [u32; 8] {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for position in positions {
        for (axis, value) in position.into_iter().enumerate() {
            lo[axis] = lo[axis].min(value);
            hi[axis] = hi[axis].max(value);
        }
    }
    let [x, y, z] = lo;
    let [a, b, c] = hi;
    [x, y, z, 0., a, b, c, 0.].map(f32::to_bits)
}

impl MeshUpload {
    fn get(
        &mut self,
        pool: &MeshPool,
        mesh: &Mesh,
        limit: u64,
        gpu_culling: bool,
    ) -> Result<MeshRange, VulkanError> {
        let mut hash = DefaultHasher::new();
        mesh.vertices.len().hash(&mut hash);
        mesh.texcoords.len().hash(&mut hash);
        mesh.normals.len().hash(&mut hash);
        mesh.tangents.len().hash(&mut hash);
        for value in positions(mesh) {
            value.hash(&mut hash);
        }
        mesh.triangles.hash(&mut hash);
        let key = hash.finish();
        if let Some((_, range)) = pool
            .meshes
            .get(&key)
            .into_iter()
            .chain(self.meshes.get(&key))
            .flatten()
            .find(|(stored, _)| {
                stored.vertices.len() == mesh.vertices.len()
                    && stored.texcoords.len() == mesh.texcoords.len()
                    && stored.normals.len() == mesh.normals.len()
                    && stored.tangents.len() == mesh.tangents.len()
                    && stored.triangles == mesh.triangles
                    && positions(stored).eq(positions(mesh))
            })
        {
            return Ok(*range);
        }
        let range = self.pack(pool, mesh, limit, gpu_culling)?;
        self.meshes
            .entry(key)
            .or_default()
            .push((mesh.clone(), range));
        Ok(range)
    }

    fn pack(
        &mut self,
        pool: &MeshPool,
        mesh: &Mesh,
        limit: u64,
        gpu_culling: bool,
    ) -> Result<MeshRange, VulkanError> {
        let valid = |index: usize| {
            mesh.vertices
                .get(index)
                .is_some_and(|p| p.iter().all(|v| v.is_finite()))
        };
        let triangles = mesh
            .triangles
            .iter()
            .filter(|tri| tri.iter().all(|i| valid(*i)));
        let cap = limit as usize;
        let vertices = pool.vertex_count + self.vertices.len();
        let indices = pool.index_count + self.indices.len();
        if vertices.saturating_add(mesh.vertices.len())
            > cap / super::geometry::RESIDENT_VERTEX_BYTES
            || indices.saturating_add(triangles.clone().count().saturating_mul(3)) > cap / 4
        {
            return Err(VulkanError::SceneBufferLimit);
        }
        let base = vertices as u32;
        self.vertices
            .extend(mesh.vertices.iter().enumerate().map(|(i, &position)| {
                let uv = mesh
                    .texcoords
                    .get(i)
                    .copied()
                    .unwrap_or_default()
                    .map(f32::to_bits);
                pack_vertex(mesh, i, position, uv)
            }));
        let first = indices as u32;
        self.indices
            .extend(triangles.flatten().map(|i| [base + *i as u32]));
        let count = (pool.index_count + self.indices.len()) as u32 - first;
        let bounds = (pool.bounds_count + self.bounds.len()) as u32;
        if gpu_culling {
            if u64::from(bounds) * 32 + 32 > limit {
                return Err(VulkanError::SceneBufferLimit);
            }
            // Bound the same valid triangles the resident vertex stage draws.
            self.bounds.push(pack_bounds(
                mesh.triangles
                    .iter()
                    .filter(|tri| tri.iter().all(|i| valid(*i)))
                    .flatten()
                    .map(|&i| mesh.vertices[i]),
            ));
            // The color vertex shader addresses a triangle corner so it can
            // preserve the flat face normal and the published triangle ID.
            // One ascending index stream serves every mesh via vertexOffset.
            let uploaded = (pool.corner_count + self.corners.len()) as u32;
            self.corners.extend((uploaded..count).map(|index| [index]));
        }
        let range = MeshRange {
            first,
            count,
            extent: mesh
                .vertices
                .iter()
                .flatten()
                .copied()
                .filter(|v| v.is_finite())
                .map(f32::abs)
                .fold(0., f32::max),
            bounds,
        };
        Ok(range)
    }
    /// Reuse the packed index suffix and UV words. The caller already matched
    /// the complete layout in draw order against the committed upload.
    fn pack_pose(
        &mut self,
        pool: &MeshPool,
        mesh: &Mesh,
        layout: &PosedLayout,
        limit: u64,
        gpu_culling: bool,
    ) -> Result<MeshRange, VulkanError> {
        let cap = limit as usize;
        let vertices = pool.vertex_count + self.vertices.len();
        if vertices.saturating_add(mesh.vertices.len())
            > cap / super::geometry::RESIDENT_VERTEX_BYTES
            || (layout.first as usize).saturating_add(layout.count as usize) > cap / 4
        {
            return Err(VulkanError::SceneBufferLimit);
        }
        self.vertices
            .extend(mesh.vertices.iter().enumerate().map(|(i, &position)| {
                pack_vertex(
                    mesh,
                    i,
                    position,
                    layout.uv.get(i).copied().unwrap_or_default(),
                )
            }));
        let bounds = (pool.bounds_count + self.bounds.len()) as u32;
        if gpu_culling {
            if u64::from(bounds) * 32 + 32 > limit {
                return Err(VulkanError::SceneBufferLimit);
            }
            if layout.sequential {
                self.bounds.push(pack_bounds(mesh.vertices.iter().copied()));
            } else {
                self.bounds.push(pack_bounds(
                    layout
                        .triangles
                        .as_flattened()
                        .iter()
                        .map(|&i| mesh.vertices[i]),
                ));
            }
        }
        Ok(MeshRange {
            first: layout.first,
            count: layout.count,
            extent: mesh
                .vertices
                .as_flattened()
                .iter()
                .copied()
                .map(f32::abs)
                .fold(0., f32::max),
            bounds,
        })
    }
}

type Instance = [u32; 16];
type Color = [u32; 4];
type Draw = [u32; 4];

// The expanded stream drops individual triangles with non-finite world
// positions before assigning IDs. Use that path if any intermediate affine
// result could overflow, so raster order, IDs and submitted counts still agree.
fn safe_model(item: &RenderItem, extent: f32) -> bool {
    let extent = f64::from(extent);
    item.model[..3].iter().all(|row| {
        let [x, y, z, translation] = row.map(|value| f64::from(value.abs()));
        (x + y + z) * extent + translation <= f64::from(f32::MAX) / 2.
    })
}

fn model(row: &mut Instance, item: &RenderItem) {
    for (word, value) in row[..12]
        .iter_mut()
        .zip(item.model.iter().take(3).flatten())
    {
        *word = value.to_bits();
    }
}

// Stable within an accepted object group. R1.6 replacements preserve the
// published order of primitives even when their number changes.
type Drawable = (u64, usize);

#[derive(Clone, Copy, Default)]
struct GeometryRow {
    mesh: MeshRange,
    triangle_origin: u32,
}

#[derive(Clone, Copy)]
pub(super) struct DrawRun {
    first: usize,
    len: usize,
    object_bias: u32,
    triangle_bias: u32,
}

#[derive(Default)]
struct Rows {
    skin_shadows: Arc<[[u32; 3]]>,
    instances: Vec<Instance>,
    colors: Vec<Color>,
    draws: Vec<Draw>,
    images: Vec<[u32; 1]>,
    geometry: Vec<GeometryRow>,
    slots: HashMap<Drawable, usize>,
    order: Vec<usize>,
    runs: Arc<[DrawRun]>,
    cull_runs: Vec<[u32; 4]>,
    triangles: usize,
}

impl Rows {
    // All five CPU columns have a row per physical slot, including holes.
    // The GPU and the ID map have different layouts and are not part of this estimate.
    const SLOT_BYTES: usize = size_of::<Instance>()
        + size_of::<Color>()
        + size_of::<Draw>()
        + size_of::<[u32; 1]>()
        + size_of::<GeometryRow>();

    fn should_compact(&self, live: usize) -> bool {
        let slots = self.instances.len();
        slots.saturating_mul(Self::SLOT_BYTES) >= 1024 * 1024 && slots > live.saturating_mul(2)
    }

    fn place(&self, scene: &SceneSnapshot) -> (Vec<Drawable>, Vec<usize>) {
        let keys: Vec<_> = scene
            .items
            .iter()
            .scan((None, 0), |state, item| {
                let ordinal = if state.0 == Some(item.id) {
                    state.1 + 1
                } else {
                    0
                };
                *state = (Some(item.id), ordinal);
                Some((item.id, ordinal))
            })
            .collect();
        let mut live = vec![false; self.instances.len()];
        let placed: Vec<_> = keys
            .iter()
            .map(|key| {
                self.slots
                    .get(key)
                    .copied()
                    .inspect(|slot| live[*slot] = true)
            })
            .collect();
        let holes = live
            .iter()
            .enumerate()
            .filter_map(|(slot, &used)| (!used).then_some(slot));
        let mut free = holes.chain(live.len()..);
        let order = placed
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| free.next().unwrap()))
            .collect();
        (keys, order)
    }
}

#[derive(Clone)]
pub(super) struct Buffers {
    pub vertices: Arc<Buffer>,
    pub indices: Arc<Buffer>,
    pub instances: Arc<Buffer>,
    pub colors: Arc<Buffer>,
    images: Arc<Buffer>,
    pub draws: Arc<Buffer>,
    pub culling: Option<CullingInputs>,
}

#[derive(Clone)]
pub(super) struct CullingInputs {
    pub bounds: Arc<Buffer>,
    pub corners: Arc<Buffer>,
    pub runs: Arc<Buffer>,
}

impl Buffers {
    pub(super) fn bind(&self) -> [&Buffer; 4] {
        [&self.vertices, &self.indices, &self.instances, &self.colors]
    }

    pub(super) fn draw(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        layout: vk::PipelineLayout,
        runs: &[DrawRun],
        max_draws: u32,
    ) -> usize {
        let stride = size_of::<vk::DrawIndirectCommand>() as u32;
        let mut calls = 0;
        for run in runs {
            let words = [
                run.object_bias,
                run.triangle_bias,
                super::materials::FIRST_MATERIAL_ROW.wrapping_sub(run.object_bias),
            ]
            .map(u32::to_ne_bytes);
            // The last three stock-pass constants restore the published IDs
            // and map the published object ID back to its physical material slot.
            // SAFETY: The command buffer is recording on this device. Bytes
            // 116..128 and the specified stages are covered by the bound layout.
            unsafe {
                device.cmd_push_constants(
                    command,
                    layout,
                    vk::ShaderStageFlags::VERTEX
                        | vk::ShaderStageFlags::FRAGMENT
                        | vk::ShaderStageFlags::COMPUTE,
                    116,
                    words.as_flattened(),
                );
            }
            let mut count = run.len;
            let mut offset = run.first as u64 * u64::from(stride);
            while count != 0 {
                let batch = count.min(max_draws as usize);
                // SAFETY: Recording is inside the geometry pass. This batch
                // fits the indirect buffer and device draw limit. The flight
                // retains the buffer until GPU completion.
                unsafe {
                    device.cmd_draw_indirect(
                        command,
                        self.draws.buffer,
                        offset,
                        batch as u32,
                        stride,
                    );
                }
                offset += batch as u64 * u64::from(stride);
                count -= batch;
                calls += 1;
            }
        }
        calls
    }
}

enum RowsUpdate {
    Full(Box<Rows>),
    Moved(Vec<(usize, Instance)>),
    None,
}

pub(super) struct SceneUpload {
    replace_pool: bool,
    pub buffers: Buffers,
    pub materials: Arc<MaterialSet>,
    pub uploads: MaterialUploads,
    pub triangles: usize,
    pub(super) runs: Arc<[DrawRun]>,
    pub skin_shadows: Arc<[[u32; 3]]>,
    pub skin_frame: Option<Arc<SkinFrame>>,
    skin_layout: Option<Arc<SkinLayout>>,
    rows: RowsUpdate,
    meshes: MeshUpload,
    persistent: MeshPrefix,
    reused_pose_layout: bool,
    posed_layouts: Option<Vec<PosedLayout>>,
}

#[derive(Default)]
pub(super) struct GpuScene {
    pool: MeshPool,
    deformed_indices: Vec<[u32; 1]>,
    skin_layout: Option<Arc<SkinLayout>>,
    posed_layouts: Option<Vec<PosedLayout>>,
    buffers: Option<Buffers>,
    rows: Rows,
    materials: Option<Arc<MaterialSet>>,
    scene: Option<u64>,
}

impl GpuScene {
    // A material edit can assign new physical slots before the candidate is committed.
    pub(super) fn material_slots<'a>(&'a self, upload: &'a SceneUpload) -> &'a [usize] {
        match &upload.rows {
            RowsUpdate::Full(rows) => &rows.order,
            RowsUpdate::Moved(_) | RowsUpdate::None => &self.rows.order,
        }
    }
    pub(super) fn prepare(
        &self,
        renderer: &VulkanRenderer,
        source: &ResidentScene,
    ) -> Result<Option<SceneUpload>, VulkanError> {
        let scene = source.snapshot().map_err(VulkanError::Resource)?;
        let rebuilding =
            self.scene != Some(source.id) || source.rebuild || !source.changed_groups.is_empty();
        if !rebuilding || !self.pool.mostly_obsolete(scene) {
            match self.prepare_in_pool(renderer, source, scene) {
                Err(VulkanError::SceneBufferLimit) if !self.pool.meshes.is_empty() => {}
                result => return result,
            }
        }

        // Repack once from live input, including posed and skinned suffixes.
        // No old ranges or row addresses carry over. Reuse immutable images only.
        let fresh = Self {
            materials: self.materials.clone(),
            ..Self::default()
        };
        let mut candidate = fresh.prepare_in_pool(renderer, source, scene)?;
        if let Some(upload) = &mut candidate {
            upload.replace_pool = true;
        }
        Ok(candidate)
    }

    fn prepare_in_pool(
        &self,
        renderer: &VulkanRenderer,
        source: &ResidentScene,
        scene: &SceneSnapshot,
    ) -> Result<Option<SceneUpload>, VulkanError> {
        let incremental = self.scene == Some(source.id) && !source.rebuild;
        if incremental && source.changed_groups.is_empty() {
            let mut rows = Vec::with_capacity(source.moved.len());
            for &ordinal in &source.moved {
                let item = &scene.items[ordinal];
                let i = self.rows.order[ordinal];
                if !safe_model(item, self.rows.geometry[i].mesh.extent) {
                    return Ok(None);
                }
                let mut row = self.rows.instances[i];
                model(&mut row, item);
                if row != self.rows.instances[i] {
                    rows.push((i, row));
                }
            }
            rows.sort_unstable_by_key(|(i, _)| *i);
            rows.dedup_by_key(|(i, _)| *i);
            return Ok(Some(SceneUpload {
                replace_pool: false,
                buffers: self.buffers.clone().unwrap(),
                materials: self.materials.clone().unwrap(),
                uploads: MaterialUploads::default(),
                triangles: self.rows.triangles,
                runs: self.rows.runs.clone(),
                skin_shadows: self.rows.skin_shadows.clone(),
                skin_frame: None,
                skin_layout: self.skin_layout.clone(),
                meshes: MeshUpload::default(),
                persistent: MeshPrefix::default(),
                reused_pose_layout: false,
                posed_layouts: None,
                rows: if rows.is_empty() {
                    RowsUpdate::None
                } else {
                    RowsUpdate::Moved(rows)
                },
            }));
        }

        if scene.items.len() > 1 << 24 {
            return Ok(None);
        }
        let limit = renderer.storage_buffer_limit;
        if scene.items.len() as u64 * size_of::<Instance>() as u64 > limit {
            return Ok(None);
        }
        let limit = limit.min(u64::from(u32::MAX));
        // A scene can have thousands of copies of one small mesh. Compact
        // the row address space separately, preserving the mesh prefix.
        let compact = self.rows.should_compact(scene.items.len());
        let empty = compact.then(Rows::default);
        let layout = empty.as_ref().unwrap_or(&self.rows);
        let (keys, order) = layout.place(scene);
        let items = layout
            .instances
            .len()
            .max(order.iter().max().map_or(0, |slot| slot + 1));
        if items as u64 * size_of::<Instance>() as u64 > limit {
            return Ok(None);
        }
        let prior = self.buffers.as_ref();
        let prior_rows = prior.filter(|_| !compact);
        let buffer = |previous: Option<&Arc<Buffer>>, bytes: usize, usage| {
            let bytes = bytes as u64;
            if let Some(previous) = previous.filter(|buffer| buffer.size >= bytes) {
                return Ok(previous.clone());
            }
            let capacity = bytes.max(4).next_power_of_two().min(limit);
            renderer.device_buffer(capacity, usage).map(Arc::new)
        };
        let storage = vk::BufferUsageFlags::STORAGE_BUFFER;
        let index_usage = vk::BufferUsageFlags::INDEX_BUFFER;
        let indirect = vk::BufferUsageFlags::INDIRECT_BUFFER;
        let gpu_culling = renderer.capabilities.gpu_frustum_culling;
        let skins: Vec<_> = scene
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| item.mesh.skin_pose.as_ref().map(|pose| (i, pose)))
            .collect();
        if !skins.is_empty()
            && (!gpu_culling
                || skins.iter().any(|&(i, _)| {
                    scene.items[i]
                        .material
                        .pbr
                        .as_ref()
                        .is_some_and(|p| p.alpha_mode == AlphaMode::Mask)
                }))
        {
            return Ok(None);
        }
        let image_rows = buffer(prior_rows.map(|b| &b.images), (items + 1) * 4, storage)?;
        let Some((materials, uploads)) = renderer.prepare_resident_materials(
            scene,
            self.materials.as_ref(),
            image_rows.clone(),
            &order,
        )?
        else {
            return Ok(None);
        };

        // Vacant rows keep their payload between compactions. Draw runs
        // omit holes, so small deletions still avoid rewriting live rows.
        let mut rows = Rows {
            instances: layout.instances.clone(),
            colors: layout.colors.clone(),
            draws: layout.draws.clone(),
            images: layout.images.clone(),
            geometry: layout.geometry.clone(),
            slots: HashMap::with_capacity(order.len()),
            order,
            ..Default::default()
        };
        rows.instances.resize(items, [0; 16]);
        rows.colors.resize(items, [0; 4]);
        rows.draws.resize(items, [0; 4]);
        rows.images.resize(items + 1, [0]);
        rows.geometry.resize(items, GeometryRow::default());
        let mut meshes = MeshUpload::default();
        // Only immutable meshes enter the content-addressed pool. Keep a
        // bounded suffix for posed meshes, even when their topology changes.
        // Buffer placement is independent of draw order and object/triangle IDs.
        let mut ranges = vec![MeshRange::default(); scene.items.len()];
        for (i, item) in scene.items.iter().enumerate().filter(|(_, item)| {
            item.mesh.skin_pose.is_none() && !source.deformed.contains(&item.id)
        }) {
            ranges[i] = match self.rows.slots.get(&keys[i]) {
                Some(&slot) if incremental && !source.changed_groups.contains(&item.id) => {
                    self.rows.geometry[slot].mesh
                }
                _ => meshes.get(&self.pool, &item.mesh, limit, gpu_culling)?,
            };
        }
        let persistent = MeshPrefix {
            vertices: meshes.vertices.len(),
            indices: meshes.indices.len(),
            bounds: meshes.bounds.len(),
        };
        let posed = scene.items.iter().enumerate().filter(|(_, item)| {
            item.mesh.skin_pose.is_none() && source.deformed.contains(&item.id)
        });
        // Reusing absolute indices requires the same offsets, including the
        // persistent prefix. A reset or a new static range rebuilds the layout.
        let reused_pose_layout = incremental
            && persistent.vertices == 0
            && persistent.indices == 0
            && self.posed_layouts.as_ref().is_some_and(|layouts| {
                let mut layouts = layouts.iter();
                posed.clone().all(|(_, item)| {
                    layouts
                        .next()
                        .is_some_and(|layout| layout.matches(&item.mesh))
                }) && layouts.next().is_none()
            });
        let posed_layouts = if reused_pose_layout {
            for ((i, item), layout) in posed.zip(self.posed_layouts.as_deref().unwrap()) {
                ranges[i] = meshes.pack_pose(&self.pool, &item.mesh, layout, limit, gpu_culling)?;
            }
            None
        } else {
            for (i, item) in posed.clone() {
                ranges[i] = meshes.pack(&self.pool, &item.mesh, limit, gpu_culling)?;
            }
            // This cache is optional and bounded, even near the device limit.
            let mut budget = 16 * 1024 * 1024;
            posed
                .map(|(i, item)| PosedLayout::new(&item.mesh, ranges[i], &mut budget))
                .collect::<Option<Vec<_>>>()
                .filter(|layouts| !layouts.is_empty())
        };
        let reused_index_count = if reused_pose_layout {
            self.deformed_indices.len()
        } else {
            0
        };

        let start = PoolOffsets {
            vertices: self.pool.vertex_count + meshes.vertices.len(),
            indices: self.pool.index_count + meshes.indices.len() + reused_index_count,
            bounds: self.pool.bounds_count + meshes.bounds.len(),
        };
        let skin_layout = if skins.is_empty() {
            None
        } else {
            let poses: Vec<_> = skins.iter().map(|&(_, pose)| pose).collect();
            let layout = match &self.skin_layout {
                Some(layout) if layout.matches(start, &poses) => layout.clone(),
                _ => Arc::new(SkinLayout::new(renderer, start, &poses, limit as usize)?),
            };
            Some((layout, poses))
        };
        let end = skin_layout.as_ref().map_or(start, |(layout, _)| layout.end);
        if let Some((layout, _)) = &skin_layout {
            for ((i, pose), skin) in skins.iter().zip(&layout.ranges) {
                ranges[*i] = MeshRange {
                    first: skin.first,
                    count: skin.count,
                    extent: pose.extent,
                    bounds: skin.bounds,
                };
                let uploaded = (self.pool.corner_count + meshes.corners.len()) as u32;
                meshes
                    .corners
                    .extend((uploaded..skin.count).map(|index| [index]));
            }
        }

        let mut runs: Vec<DrawRun> = Vec::new();
        let mut skin_shadows = Vec::new();
        for (i, ((item, key), &slot)) in scene.items.iter().zip(keys).zip(&rows.order).enumerate() {
            let old = layout.slots.get(&key).map(|&slot| layout.geometry[slot]);
            let mesh = ranges[i];
            if !safe_model(item, mesh.extent) {
                return Ok(None);
            }
            let triangle_origin = old.map_or(rows.triangles as u32, |old| old.triangle_origin);
            let object_bias = (i as u32).wrapping_sub(slot as u32);
            let triangle_bias = (rows.triangles as u32).wrapping_sub(triangle_origin);
            if let Some(run) = runs.last_mut().filter(|run| {
                run.first + run.len == slot
                    && run.object_bias == object_bias
                    && run.triangle_bias == triangle_bias
            }) {
                run.len += 1;
            } else {
                runs.push(DrawRun {
                    first: slot,
                    len: 1,
                    object_bias,
                    triangle_bias,
                });
            }
            rows.geometry[slot] = GeometryRow {
                mesh,
                triangle_origin,
            };
            rows.slots.insert(key, slot);
            let mut row = [0; 16];
            model(&mut row, item);
            row[12] = (triangle_origin + 1).wrapping_sub(mesh.first / 3);
            row[13] = slot as u32;
            row[14] = mesh.bounds;
            rows.triangles += mesh.count as usize / 3;
            rows.instances[slot] = row;
            rows.colors[slot] = std::array::from_fn(|c| {
                (item.color[c] as f32 / 255.0 * item.material.base_color[c]).to_bits()
            });
            rows.draws[slot] = [mesh.count, 1, mesh.first, slot as u32];
            if item.mesh.skin_pose.is_some()
                && item
                    .material
                    .pbr
                    .as_ref()
                    .is_none_or(|p| p.alpha_mode == AlphaMode::Opaque)
            {
                skin_shadows.push([mesh.count, mesh.first, slot as u32]);
            }
            rows.images[slot + 1] = [materials.index(&item.material)];
        }
        if gpu_culling {
            rows.cull_runs.extend(runs.iter().map(|run| {
                let first_slot = run.first as u32;
                [
                    first_slot.wrapping_add(run.object_bias),
                    first_slot,
                    run.triangle_bias,
                    0,
                ]
            }));
        }
        rows.runs = runs.into();
        rows.skin_shadows = skin_shadows.into();
        let prior_culling = prior.and_then(|b| b.culling.as_ref());
        let culling = if gpu_culling {
            Some(CullingInputs {
                bounds: buffer(prior_culling.map(|b| &b.bounds), end.bounds * 32, storage)?,
                corners: buffer(
                    prior_culling.map(|b| &b.corners),
                    (self.pool.corner_count + meshes.corners.len()) * 4,
                    index_usage,
                )?,
                runs: buffer(
                    prior_culling.filter(|_| !compact).map(|b| &b.runs),
                    rows.cull_runs.len() * 16,
                    storage,
                )?,
            })
        } else {
            None
        };
        let buffers = Buffers {
            vertices: buffer(
                prior.map(|b| &b.vertices),
                end.vertices * super::geometry::RESIDENT_VERTEX_BYTES,
                storage,
            )?,
            indices: buffer(
                prior.map(|b| &b.indices),
                end.indices * 4,
                if gpu_culling {
                    storage | index_usage
                } else {
                    storage
                },
            )?,
            instances: buffer(
                prior_rows.map(|b| &b.instances),
                items * size_of::<Instance>(),
                storage,
            )?,
            colors: buffer(
                prior_rows.map(|b| &b.colors),
                items * size_of::<Color>(),
                storage,
            )?,
            draws: buffer(
                prior_rows.map(|b| &b.draws),
                items * size_of::<Draw>(),
                if gpu_culling {
                    indirect | storage
                } else {
                    indirect
                },
            )?,
            images: image_rows,
            culling,
        };
        let skin_frame = skin_layout
            .as_ref()
            .map(|(layout, poses)| {
                SkinFrame::prepare(renderer, layout.clone(), poses, limit as usize).map(Arc::new)
            })
            .transpose()?;
        Ok(Some(SceneUpload {
            replace_pool: false,
            skin_shadows: rows.skin_shadows.clone(),
            skin_frame,
            skin_layout: skin_layout.map(|(layout, _)| layout),
            buffers,
            materials,
            uploads,
            triangles: rows.triangles,
            runs: rows.runs.clone(),
            rows: RowsUpdate::Full(Box::new(rows)),
            meshes,
            persistent,
            reused_pose_layout,
            posed_layouts,
        }))
    }

    pub(super) fn record(
        &self,
        next: &SceneUpload,
        device: &ash::Device,
        command: vk::CommandBuffer,
        work: &mut FrameWork,
    ) {
        // Record against the same empty prefix that produced the new offsets.
        // Older submissions still own their buffers until completion.
        if next.replace_pool {
            Self::default().record_in_pool(next, device, command, work);
        } else {
            self.record_in_pool(next, device, command, work);
        }
    }

    fn record_in_pool(
        &self,
        next: &SceneUpload,
        device: &ash::Device,
        command: vk::CommandBuffer,
        work: &mut FrameWork,
    ) {
        if matches!(next.rows, RowsUpdate::None) {
            return;
        }
        // Submissions use one graphics queue. A prior shader/indirect/index
        // read must finish before an in-place write, and the new rows must be
        // available before ANY following draw can read the shared buffers.
        let consumers = vk::PipelineStageFlags::VERTEX_SHADER
            | vk::PipelineStageFlags::FRAGMENT_SHADER
            | vk::PipelineStageFlags::COMPUTE_SHADER
            | vk::PipelineStageFlags::DRAW_INDIRECT
            | vk::PipelineStageFlags::VERTEX_INPUT;
        let reads = vk::AccessFlags::SHADER_READ
            | vk::AccessFlags::INDIRECT_COMMAND_READ
            | vk::AccessFlags::INDEX_READ;
        barrier(
            device,
            command,
            consumers | vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::TRANSFER,
            reads | vk::AccessFlags::TRANSFER_WRITE | vk::AccessFlags::SHADER_WRITE,
            vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::TRANSFER_WRITE,
        );

        let update = BufferUpdates { device, command };
        let before = self.buffers.as_ref();
        let after = &next.buffers;
        match &next.rows {
            RowsUpdate::Full(rows) => {
                let (indices, packed) = next.meshes.indices.split_at(next.persistent.indices);
                let posed = if next.reused_pose_layout {
                    &self.deformed_indices[..]
                } else {
                    packed
                };
                work.deformed_index_pack_rows = packed.len();
                work.deformed_uv_pack_rows = if next.reused_pose_layout {
                    0
                } else {
                    next.meshes.vertices.len() - next.persistent.vertices
                };
                work.mesh_index_write_bytes = update.append(
                    before.map(|b| &*b.indices),
                    &after.indices,
                    indices,
                    self.pool.index_count,
                );
                if !posed.is_empty()
                    && (!indices.is_empty()
                        || (!next.reused_pose_layout && self.deformed_indices != posed)
                        || before.is_none_or(|b| b.indices.buffer != after.indices.buffer))
                {
                    work.deformed_index_write_bytes =
                        update.write(&after.indices, self.pool.index_count + indices.len(), posed);
                    work.mesh_index_write_bytes += work.deformed_index_write_bytes;
                }
                if let Some(layout) = &next.skin_layout
                    && (self
                        .skin_layout
                        .as_ref()
                        .is_none_or(|old| !Arc::ptr_eq(old, layout))
                        || before.is_none_or(|b| b.indices.buffer != after.indices.buffer))
                {
                    work.mesh_index_write_bytes += update.write(
                        &after.indices,
                        self.pool.index_count + indices.len() + posed.len(),
                        &layout.indices,
                    );
                }
                work.vertex_write_bytes = update.append(
                    before.map(|b| &*b.vertices),
                    &after.vertices,
                    &next.meshes.vertices,
                    self.pool.vertex_count,
                );
                work.deformed_vertex_write_bytes = (next.meshes.vertices.len()
                    - next.persistent.vertices)
                    * super::geometry::RESIDENT_VERTEX_BYTES;
                work.instance_write_bytes = update.changed(
                    &after.instances,
                    before.map(|b| (&*b.instances, self.rows.instances.as_slice())),
                    &rows.instances,
                );
                work.material_row_write_bytes = update.changed(
                    &after.colors,
                    before.map(|b| (&*b.colors, self.rows.colors.as_slice())),
                    &rows.colors,
                ) + update.changed(
                    &after.images,
                    before.map(|b| (&*b.images, self.rows.images.as_slice())),
                    &rows.images,
                );
                work.draw_write_bytes = update.changed(
                    &after.draws,
                    before.map(|b| (&*b.draws, self.rows.draws.as_slice())),
                    &rows.draws,
                );
                if let Some(culling) = &after.culling {
                    let prior = before.and_then(|b| b.culling.as_ref());
                    work.culling_input_write_bytes = update.append(
                        prior.map(|b| &*b.bounds),
                        &culling.bounds,
                        &next.meshes.bounds,
                        self.pool.bounds_count,
                    ) + update.changed(
                        &culling.runs,
                        prior.map(|b| (&*b.runs, self.rows.cull_runs.as_slice())),
                        &rows.cull_runs,
                    );
                    work.mesh_index_write_bytes += update.append(
                        prior.map(|b| &*b.corners),
                        &culling.corners,
                        &next.meshes.corners,
                        self.pool.corner_count,
                    );
                }
            }
            RowsUpdate::Moved(rows) => {
                let mut data = Vec::new();
                for group in rows.chunk_by(|(a, _), (b, _)| *b == a + 1) {
                    data.clear();
                    data.extend(group.iter().map(|(_, words)| *words));
                    work.instance_write_bytes += update.write(&after.instances, group[0].0, &data);
                }
            }
            RowsUpdate::None => unreachable!(),
        }
        barrier(
            device,
            command,
            vk::PipelineStageFlags::TRANSFER,
            consumers,
            vk::AccessFlags::TRANSFER_WRITE,
            reads,
        );
    }

    pub(super) fn commit(&mut self, next: SceneUpload, source: &mut ResidentScene) {
        if next.replace_pool {
            debug_assert!(matches!(next.rows, RowsUpdate::Full(_)));
            *self = Self::default();
        }
        match next.rows {
            RowsUpdate::Full(rows) => {
                self.rows = *rows;
                if !next.reused_pose_layout {
                    self.posed_layouts = next.posed_layouts;
                    self.deformed_indices.clear();
                    self.deformed_indices
                        .extend_from_slice(&next.meshes.indices[next.persistent.indices..]);
                }
                self.pool.commit(next.meshes, next.persistent);
            }
            RowsUpdate::Moved(rows) => {
                for (i, row) in rows {
                    self.rows.instances[i] = row;
                }
            }
            RowsUpdate::None => {}
        }
        self.skin_layout = next.skin_layout;
        self.buffers = Some(next.buffers);
        self.materials = Some(next.materials);
        self.scene = Some(source.id);
        source.accepted();
    }

    pub(super) fn prior_buffers(&self) -> Option<Buffers> {
        self.buffers.clone()
    }
}

struct BufferUpdates<'a> {
    device: &'a ash::Device,
    command: vk::CommandBuffer,
}

impl BufferUpdates<'_> {
    fn write<const N: usize>(&self, buffer: &Buffer, start: usize, rows: &[[u32; N]]) -> usize {
        let words = rows.as_flattened();
        let bytes = std::mem::size_of_val(words);
        // SAFETY: The initialized u32 slice has no padding. The byte view
        // covers exactly that allocation's slice and is used while it is live.
        let data = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), bytes) };
        let mut offset = (start * N * size_of::<u32>()) as u64;
        for chunk in data.chunks(65_536) {
            // SAFETY: The command buffer is recording outside rendering.
            // The caller sized this transfer destination for the rows, and
            // the word layout gives four-byte-aligned offsets and sizes.
            unsafe {
                self.device
                    .cmd_update_buffer(self.command, buffer.buffer, offset, chunk)
            };
            offset += chunk.len() as u64;
        }
        bytes
    }

    fn append<const N: usize>(
        &self,
        before: Option<&Buffer>,
        after: &Buffer,
        rows: &[[u32; N]],
        uploaded: usize,
    ) -> usize {
        if let Some(before) = before.filter(|b| b.buffer != after.buffer && uploaded != 0) {
            let region = vk::BufferCopy::default().size((uploaded * size_of::<[u32; N]>()) as u64);
            // SAFETY: This records outside rendering. The committed prefix
            // fits both distinct transfer buffers, which the flight retains.
            unsafe {
                self.device
                    .cmd_copy_buffer(self.command, before.buffer, after.buffer, &[region])
            };
        }
        self.write(after, uploaded, rows)
    }

    fn changed<const N: usize>(
        &self,
        buffer: &Buffer,
        before: Option<(&Buffer, &[[u32; N]])>,
        after: &[[u32; N]],
    ) -> usize {
        let Some((old_buffer, before)) = before else {
            return self.write(buffer, 0, after);
        };
        let mut bytes = 0;
        let mut index = 0;
        // On capacity growth copy only unchanged regions from the old device
        // buffer. The CPU updates the other, disjoint regions exactly once.
        while index < after.len() {
            let start = index;
            let unchanged = before.get(index) == after.get(index);
            index += 1;
            while index < after.len() && (before.get(index) == after.get(index)) == unchanged {
                index += 1;
            }
            if !unchanged {
                bytes += self.write(buffer, start, &after[start..index]);
            } else if old_buffer.buffer != buffer.buffer {
                let offset = (start * size_of::<[u32; N]>()) as u64;
                let size = ((index - start) * size_of::<[u32; N]>()) as u64;
                let region = vk::BufferCopy::default()
                    .src_offset(offset)
                    .dst_offset(offset)
                    .size(size);
                // SAFETY: These unchanged rows fit both distinct transfer
                // buffers. The command buffer is recording outside rendering
                // and the flight retains both buffers through completion.
                unsafe {
                    self.device.cmd_copy_buffer(
                        self.command,
                        old_buffer.buffer,
                        buffer.buffer,
                        &[region],
                    );
                }
            }
        }
        bytes
    }
}

pub(super) fn barrier(
    device: &ash::Device,
    command: vk::CommandBuffer,
    src: vk::PipelineStageFlags,
    dst: vk::PipelineStageFlags,
    available: vk::AccessFlags,
    visible: vk::AccessFlags,
) {
    let memory = vk::MemoryBarrier::default()
        .src_access_mask(available)
        .dst_access_mask(visible);
    // SAFETY: The command buffer is recording outside rendering on the
    // graphics queue, and the access masks match the supplied pipeline stages.
    unsafe {
        device.cmd_pipeline_barrier(
            command,
            src,
            dst,
            vk::DependencyFlags::empty(),
            &[memory],
            &[],
            &[],
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RenderPath, default_graph};
    use module_engine_core::{
        Camera, ObjectsWorld, RenderOverrides, SceneChange, SceneChangeKind, WorldProvider,
    };
    use std::collections::BTreeMap;

    #[test]
    fn replaced_meshes_do_not_consume_the_live_scenes_buffer_budget() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let mut snapshot = ObjectsWorld::demo().snapshot();
        snapshot.items.truncate(1);
        let mesh = &snapshot.items[0].mesh;
        let vertices = mesh.vertices.len();
        let indices = mesh.triangles.len() * 3;
        renderer.storage_buffer_limit =
            (2 * vertices * super::super::geometry::RESIDENT_VERTEX_BYTES).max(2 * indices * 4)
                as u64;
        let graph = default_graph(RenderPath::Forward);
        let draw = |r: &mut VulkanRenderer, input: super::super::SceneInput<'_>| {
            r.render_scene(
                input,
                Camera::default(),
                96,
                64,
                &graph,
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap()
        };
        let mut source = ResidentScene::default();
        for revision in 0..8 {
            snapshot.items[0].mesh.vertices[0][0] += 0.03125;
            if revision == 4 {
                source = ResidentScene::default();
            }
            source
                .apply(SceneUpdate::Reset {
                    revision,
                    snapshot: snapshot.clone(),
                })
                .unwrap();
            if revision == 2 {
                let before = renderer.gpu_scene.pool.vertex_count;
                let candidate = renderer
                    .gpu_scene
                    .prepare(&renderer, &source)
                    .unwrap()
                    .unwrap();
                assert!(candidate.replace_pool);
                drop(candidate);
                assert_eq!(renderer.gpu_scene.pool.vertex_count, before);
            }
            let actual = draw(
                &mut renderer,
                super::super::SceneInput::Retained(&mut source),
            );
            let work = renderer.last_frame_work().unwrap();
            let pool = &renderer.gpu_scene.pool;
            let buffers = renderer.gpu_scene.buffers.as_ref().unwrap();
            eprintln!(
                "RESIDENT_EDIT revision={revision} live=1 resident={} meshes={} vertices={} indices={} vertex_capacity={} index_capacity={}",
                work.resident_scene,
                pool.meshes.values().map(Vec::len).sum::<usize>(),
                pool.vertex_count,
                pool.index_count,
                buffers.vertices.size,
                buffers.indices.size
            );
            let reference = draw(&mut renderer, super::super::SceneInput::Snapshot(&snapshot));
            assert_eq!(actual.rgba, reference.rgba);
            assert_eq!(actual.stats, reference.stats);
            assert!(
                work.resident_scene,
                "single live mesh fell back at revision {revision}"
            );
            assert!(renderer.gpu_scene.pool.vertex_count <= 2 * vertices);
            assert!(renderer.gpu_scene.pool.index_count <= 2 * indices);
            draw(
                &mut renderer,
                super::super::SceneInput::Retained(&mut source),
            );
            let repeated = renderer.last_frame_work().unwrap();
            assert!(repeated.resident_scene);
            assert_eq!(
                (repeated.vertex_write_bytes, repeated.mesh_index_write_bytes),
                (0, 0)
            );
        }
    }

    #[test]
    fn instance_reclamation_keeps_small_edits_and_half_full_layouts() {
        let mut rows = Rows::default();
        let minimum = (1024usize * 1024).div_ceil(Rows::SLOT_BYTES);
        rows.instances.resize(minimum - 1, [0; 16]);
        assert!(!rows.should_compact(1));
        rows.instances.push([0; 16]);
        assert!(rows.should_compact(1));
        rows.instances.resize(2 * minimum, [0; 16]);
        assert!(!rows.should_compact(minimum));
        assert!(rows.should_compact(minimum - 1));
        assert!(!rows.should_compact(2 * minimum + 1));
    }

    #[test]
    fn many_instances_of_one_mesh_shrink_without_reuploading_the_mesh() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let graph = default_graph(RenderPath::Forward);
        let draw = |r: &mut VulkanRenderer, input: super::super::SceneInput<'_>| {
            r.render_scene(
                input,
                Camera::default(),
                96,
                64,
                &graph,
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap()
        };
        let mut small = ObjectsWorld::demo().snapshot();
        small.items.truncate(1);
        let survivor = &mut small.items[0];
        survivor.id = 11_000;
        survivor.material.base_color_texture = None;
        let mut many = small.clone();
        let mut copy = small.items[0].clone();
        copy.model[0][3] += 10_000.;
        many.items = (1..=11_000)
            .map(|id| {
                if id == 11_000 {
                    return small.items[0].clone();
                }
                copy.id = id;
                copy.clone()
            })
            .collect();
        let mut source = ResidentScene::default();
        source
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: many,
            })
            .unwrap();
        draw(
            &mut renderer,
            super::super::SceneInput::Retained(&mut source),
        );
        let original = &renderer.gpu_scene;
        assert_eq!(original.rows.instances.len(), 11_000);
        assert_eq!(
            original.pool.vertex_count,
            small.items[0].mesh.vertices.len()
        );
        assert!(!original.pool.mostly_obsolete(&small));
        let buffers = original.buffers.as_ref().unwrap();
        let vertices = buffers.vertices.clone();
        let prior = Arc::downgrade(&buffers.instances);
        let sizes = |b: &Buffers| [b.instances.size, b.colors.size, b.draws.size, b.images.size];
        let before = sizes(buffers);
        source
            .apply(SceneUpdate::Reset {
                revision: 1,
                snapshot: small.clone(),
            })
            .unwrap();
        let candidate = original.prepare(&renderer, &source).unwrap().unwrap();
        assert!(!candidate.replace_pool);
        assert!(Arc::ptr_eq(&vertices, &candidate.buffers.vertices));
        assert_eq!(original.material_slots(&candidate), &[0]);
        assert!(
            sizes(&candidate.buffers)
                .iter()
                .zip(before)
                .all(|(&after, old)| after < old)
        );
        drop(candidate);
        assert_eq!(original.rows.order.last(), Some(&10_999));
        assert!(prior.upgrade().is_some());
        let actual = draw(
            &mut renderer,
            super::super::SceneInput::Retained(&mut source),
        );
        let work = renderer.last_frame_work().unwrap();
        assert!(work.resident_scene);
        assert_eq!(
            (work.vertex_write_bytes, work.mesh_index_write_bytes),
            (0, 0)
        );
        assert_eq!(renderer.gpu_scene.rows.instances.len(), 1);
        assert_eq!(renderer.gpu_scene.rows.order, [0]);
        assert!(prior.upgrade().is_none());
        let repeat = draw(
            &mut renderer,
            super::super::SceneInput::Retained(&mut source),
        );
        assert_eq!(renderer.last_frame_work().unwrap().instance_write_bytes, 0);
        let reference = draw(&mut renderer, super::super::SceneInput::Snapshot(&small));
        assert_eq!(actual.rgba, reference.rgba);
        assert_eq!(actual.stats, reference.stats);
        assert_eq!(repeat.rgba, reference.rgba);
    }

    #[test]
    fn resident_reset_releases_obsolete_mesh_capacity_and_the_last_material_source() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let graph = default_graph(RenderPath::Forward);
        let draw = |r: &mut VulkanRenderer, scene: &mut ResidentScene| {
            let result = r
                .render_scene(
                    super::super::SceneInput::Retained(scene),
                    Camera::default(),
                    96,
                    64,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert!(r.last_frame_work().unwrap().resident_scene);
            result.rgba
        };
        let mut small = ObjectsWorld::demo().snapshot();
        small.items.truncate(1);
        small.items[0].material.base_color_texture = None;
        let mut large = small.clone();
        let mut source = ResidentScene::default();
        let texture = || {
            Arc::new(module_engine_core::TextureImage {
                width: 7,
                height: 5,
                rgba8: [213, 95, 33, 255].repeat(7 * 5),
                blocks: None,
            })
        };
        let image = texture();
        let source_ref = Arc::downgrade(&image);
        large.items[0].material.base_color_texture = Some(image);
        large.items[0].mesh.vertices.resize(96 * 1024, [0.; 3]);
        source
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: large,
            })
            .unwrap();
        let textured = draw(&mut renderer, &mut source);
        assert!(renderer.gpu_scene.pool.retained_bytes >= 1024 * 1024);
        let old_buffer = &renderer.gpu_scene.buffers.as_ref().unwrap().vertices;
        let large_capacity = old_buffer.size;
        let prior = Arc::downgrade(old_buffer);
        source
            .apply(SceneUpdate::Reset {
                revision: 1,
                snapshot: small.clone(),
            })
            .unwrap();
        // A speculative replacement must not retire the accepted generation.
        let replacement = renderer
            .gpu_scene
            .prepare(&renderer, &source)
            .unwrap()
            .unwrap();
        assert!(replacement.replace_pool);
        drop(replacement);
        assert!(source_ref.upgrade().is_some() && prior.upgrade().is_some());
        let plain = draw(&mut renderer, &mut source);
        let small_capacity = renderer.gpu_scene.buffers.as_ref().unwrap().vertices.size;
        assert!(small_capacity < large_capacity);
        assert_eq!(
            renderer.gpu_scene.pool.vertex_count,
            small.items[0].mesh.vertices.len()
        );
        assert!(prior.upgrade().is_none() && source_ref.upgrade().is_none());
        assert_ne!(plain, textured);
        small.items[0].material.base_color_texture = Some(texture());
        source
            .apply(SceneUpdate::Reset {
                revision: 2,
                snapshot: small,
            })
            .unwrap();
        assert_eq!(textured, draw(&mut renderer, &mut source));
        assert_eq!(
            renderer.last_frame_work().unwrap().material_uploaded_images,
            1
        );
        eprintln!(
            "RESIDENT_RESET vertex_capacity={large_capacity}->{small_capacity} texture_released=true reloaded=1"
        );
    }

    #[test]
    fn gpu_culling_draws_zero_visible_items_and_respects_the_indirect_limit() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().gpu_frustum_culling {
            return;
        }
        renderer.set_culling_stats(true);
        let mut snapshot = ObjectsWorld::demo().snapshot();
        let objects = snapshot.items.len();
        assert!(objects > 1);
        for item in &mut snapshot.items {
            item.model[0][3] += 10_000.;
        }
        let mut scene = ResidentScene::default();
        scene
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot,
            })
            .unwrap();
        let graph = default_graph(RenderPath::Forward);
        let draw = |renderer: &mut VulkanRenderer, scene: &mut ResidentScene| {
            renderer
                .render_scene(
                    super::super::SceneInput::Retained(scene),
                    Camera::default(),
                    96,
                    72,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap()
        };
        let culled = draw(&mut renderer, &mut scene);
        assert_eq!(culled.stats.shaded_pixels, 0);
        let work = renderer.last_frame_work().unwrap();
        assert_eq!(work.scene_draw_calls, 1);
        let counters = work.culling_stats.unwrap();
        assert_eq!(
            (
                counters.frustum_candidates,
                counters.occluders,
                counters.visible
            ),
            (0, 0, 0)
        );

        renderer.max_indirect_draws = 1;
        let fallback = draw(&mut renderer, &mut scene);
        let work = renderer.last_frame_work().unwrap();
        assert!(work.resident_scene);
        assert!(work.culling_mode.is_none());
        assert_eq!(work.scene_draw_calls, objects);
        assert_eq!(fallback.rgba, culled.rgba);
        assert_eq!(fallback.stats, culled.stats);
    }

    #[test]
    fn posed_layout_keeps_static_bits_and_repacks_current_directions_and_bounds() {
        let pool = MeshPool {
            vertex_count: 8,
            index_count: 12,
            bounds_count: 2,
            ..Default::default()
        };
        let limit = 1 << 20;
        for topology in [vec![[0, 1, 2]], vec![[1, 0, 2], [2, 1, 0]]] {
            let mut budget = usize::MAX;
            let mut mesh = Mesh {
                vertices: vec![[-0., 1., 0.], [1., 0., 2.], [2., 1., -0.]],
                triangles: topology,
                texcoords: vec![[0., -0.], [0.5, 0.], [1., 1.]],
                normals: vec![[0., 1., 0.]; 3],
                tangents: vec![[1., 0., 0., -1.]; 3],
                ..Mesh::default()
            };
            let first = MeshUpload::default()
                .pack(&pool, &mesh, limit, true)
                .unwrap();
            let layout = PosedLayout::new(&mesh, first, &mut budget).unwrap();
            mesh.vertices[0] = [0., 2., 30.];
            mesh.vertices[2] = [3., -4., -0.];
            mesh.normals[0] = [1., 0., 0.];
            mesh.tangents[2] = [0., 0., 1., 1.];
            assert!(layout.matches(&mesh));
            let mut ordinary = MeshUpload::default();
            let expected = ordinary.pack(&pool, &mesh, limit, true).unwrap();
            let mut reused = MeshUpload::default();
            let actual = reused
                .pack_pose(&pool, &mesh, &layout, limit, true)
                .unwrap();
            assert_eq!(actual.count, expected.count);
            assert_eq!(actual.first, expected.first);
            assert_eq!(actual.bounds, expected.bounds);
            assert_eq!(actual.extent.to_bits(), expected.extent.to_bits());
            assert_eq!(reused.vertices, ordinary.vertices);
            assert_eq!(reused.bounds, ordinary.bounds);
            assert!(reused.indices.is_empty());
            mesh.texcoords[0][1] = 0.;
            assert!(!layout.matches(&mesh));
            mesh.texcoords[0][1] = -0.;
            mesh.triangles[0].swap(0, 1);
            assert!(!layout.matches(&mesh));
            mesh.triangles[0].swap(0, 1);
            mesh.vertices[0][0] = f32::NAN;
            assert!(!layout.matches(&mesh));
            let filtered = MeshUpload::default()
                .pack(&pool, &mesh, limit, true)
                .unwrap();
            assert_eq!(filtered.count, 0);
            assert!(PosedLayout::new(&mesh, filtered, &mut budget).is_none());
        }
    }

    #[test]
    fn posed_meshes_reuse_the_suffix_in_draw_order() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let mut snapshot = ObjectsWorld::demo().snapshot();
        snapshot.items.truncate(2);
        let count = snapshot.items[0].mesh.vertices.len();
        snapshot.items[0].mesh.texcoords.resize(count, [0., 0.]);
        let mut posed = snapshot.items[0].clone();
        let id = posed.id;
        let mut source = ResidentScene::default();
        source.set_deformed_objects(&[id].into());
        source
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot,
            })
            .unwrap();
        let graph = default_graph(RenderPath::Forward);
        let render = |r: &mut VulkanRenderer, input: super::super::SceneInput<'_>| {
            r.render_scene(
                input,
                Camera::default(),
                96,
                64,
                &graph,
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap()
        };
        render(
            &mut renderer,
            super::super::SceneInput::Retained(&mut source),
        );
        let prefix = renderer.gpu_scene.pool.vertex_count;
        assert!(prefix > 0);
        for tick in 1..=12 {
            posed.mesh.vertices[0][0] += 0.03125;
            if tick == 6 {
                posed.mesh.triangles.pop().unwrap();
            }
            if tick == 9 {
                posed.mesh.texcoords[0] = [0.125, 0.75];
            }
            source
                .apply(SceneUpdate::Delta {
                    base: tick - 1,
                    revision: tick,
                    time: tick as f32,
                    lights: &[],
                    environment: None,
                    changes: &[SceneChange {
                        id,
                        kind: SceneChangeKind::Edited {
                            moved: false,
                            material_changed: false,
                            mesh_changed: true,
                        },
                        items: std::slice::from_ref(&posed),
                    }],
                })
                .unwrap();
            let frame = render(
                &mut renderer,
                super::super::SceneInput::Retained(&mut source),
            );
            let work = renderer.last_frame_work().unwrap();
            assert!(work.resident_scene);
            assert_eq!(renderer.gpu_scene.pool.vertex_count, prefix);
            assert_eq!(work.vertex_write_bytes, work.deformed_vertex_write_bytes);
            assert_eq!(
                work.deformed_vertex_write_bytes,
                posed.mesh.vertices.len() * super::super::geometry::RESIDENT_VERTEX_BYTES
            );
            assert_eq!(work.mesh_index_write_bytes, work.deformed_index_write_bytes);
            assert_eq!(work.deformed_index_write_bytes > 0, tick == 6);
            let repacked = tick == 6 || tick == 9;
            assert_eq!(work.deformed_index_pack_rows > 0, repacked);
            assert_eq!(work.deformed_uv_pack_rows > 0, repacked);
            let reference = render(
                &mut renderer,
                super::super::SceneInput::Snapshot(source.snapshot().unwrap()),
            );
            assert_eq!(frame.rgba, reference.rgba);
            assert_eq!(frame.stats, reference.stats);
        }
    }

    #[test]
    fn posed_layout_reconciles_prefix_order_and_fallback_after_speculation() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let graph = default_graph(RenderPath::Forward);
        let draw = |renderer: &mut VulkanRenderer, source: &mut ResidentScene| {
            let render = |renderer: &mut VulkanRenderer, input: super::super::SceneInput<'_>| {
                renderer
                    .render_scene(
                        input,
                        Camera::default(),
                        96,
                        64,
                        &graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap()
            };
            let frame = render(renderer, super::super::SceneInput::Retained(&mut *source));
            let work = renderer.last_frame_work().unwrap();
            let reference = render(
                renderer,
                super::super::SceneInput::Snapshot(source.snapshot().unwrap()),
            );
            assert_eq!(frame.rgba, reference.rgba);
            assert_eq!(frame.stats, reference.stats);
            work
        };
        let mut snapshot = ObjectsWorld::demo().snapshot();
        snapshot.items.truncate(2);
        let mut a = snapshot.items[0].clone();
        let id = a.id;
        let mut b = a.clone();
        b.mesh.triangles.pop().unwrap();
        b.model[0][3] += 0.75;
        snapshot.items.insert(1, b.clone());
        let mut source = ResidentScene::default();
        source.set_deformed_objects(&[id].into());
        let reset = |source: &mut ResidentScene, revision, snapshot| {
            source
                .apply(SceneUpdate::Reset { revision, snapshot })
                .unwrap();
        };
        reset(&mut source, 0, snapshot.clone());
        assert!(draw(&mut renderer, &mut source).resident_scene);
        let layout_first =
            |renderer: &VulkanRenderer| renderer.gpu_scene.posed_layouts.as_ref().unwrap()[0].first;
        let first = layout_first(&renderer);
        let mut added = snapshot.items[2].clone();
        added.id = snapshot.items.iter().map(|item| item.id).max().unwrap() + 1;
        added.mesh.vertices[0][0] += 0.125;
        source
            .apply(SceneUpdate::Delta {
                base: 0,
                revision: 1,
                time: 0.,
                lights: &[],
                environment: None,
                changes: &[SceneChange {
                    id: added.id,
                    kind: SceneChangeKind::Spawned,
                    items: std::slice::from_ref(&added),
                }],
            })
            .unwrap();
        let speculative = renderer
            .gpu_scene
            .prepare(&renderer, &source)
            .unwrap()
            .unwrap();
        assert!(!speculative.reused_pose_layout);
        assert!(speculative.posed_layouts.as_ref().unwrap()[0].first > first);
        drop(speculative);
        assert_eq!(layout_first(&renderer), first);
        let work = draw(&mut renderer, &mut source);
        assert!(work.resident_scene && work.deformed_index_pack_rows > 0);
        assert!(layout_first(&renderer) > first);
        fn edit(source: &mut ResidentScene, id: u64, revision: u64, items: &[RenderItem]) {
            source
                .apply(SceneUpdate::Delta {
                    base: revision - 1,
                    revision,
                    time: 0.,
                    lights: &[],
                    environment: None,
                    changes: &[SceneChange {
                        id,
                        kind: SceneChangeKind::Edited {
                            moved: true,
                            material_changed: false,
                            mesh_changed: true,
                        },
                        items,
                    }],
                })
                .unwrap();
        }
        a.mesh.vertices[0][1] += 0.25;
        edit(&mut source, id, 2, &[a.clone(), b.clone()]);
        assert_eq!(draw(&mut renderer, &mut source).deformed_index_pack_rows, 0);

        let mut replacement = source.snapshot().unwrap().clone();
        replacement.items.swap(0, 1);
        reset(&mut source, 3, replacement);
        let work = draw(&mut renderer, &mut source);
        assert!(work.resident_scene && work.deformed_index_pack_rows > 0);
        assert_eq!(
            renderer.gpu_scene.posed_layouts.as_ref().unwrap()[0].count as usize,
            b.mesh.triangles.len() * 3
        );

        let mut unsafe_model = a.clone();
        unsafe_model.model[0][3] = f32::MAX;
        edit(&mut source, id, 4, &[b.clone(), unsafe_model]);
        assert!(!draw(&mut renderer, &mut source).resident_scene);
        edit(&mut source, id, 5, &[b, a]);
        let work = draw(&mut renderer, &mut source);
        assert!(work.resident_scene && work.deformed_index_pack_rows > 0);
    }

    #[test]
    fn ordered_edits_keep_unrelated_gpu_rows_and_images() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            return;
        }
        let mut original = ObjectsWorld::demo().snapshot();
        original.items.truncate(2);
        for (i, item) in original.items.iter_mut().enumerate() {
            item.id = (i + 1) as u64 * 20;
            item.material.base_color_texture = Some(Arc::new(module_engine_core::TextureImage {
                width: 1,
                height: 1,
                rgba8: vec![45 + i as u8 * 180, 120, 55, 255],
                blocks: None,
            }));
        }
        let mut source = ResidentScene::default();
        source
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: original.clone(),
            })
            .unwrap();
        let graph = default_graph(RenderPath::Forward);
        let sources = BTreeMap::new();
        let controls = RenderOverrides::default();
        let mut compare = |source: &mut ResidentScene| {
            let render = |renderer: &mut VulkanRenderer, input: super::super::SceneInput<'_>| {
                renderer
                    .render_scene(
                        input,
                        Camera::default(),
                        96,
                        64,
                        &graph,
                        &sources,
                        &controls,
                    )
                    .unwrap()
            };
            let actual = render(&mut renderer, super::super::SceneInput::Retained(source));
            let work = renderer.last_frame_work().unwrap();
            let expected = render(
                &mut renderer,
                super::super::SceneInput::Snapshot(source.snapshot().unwrap()),
            );
            assert!(work.resident_scene);
            assert_eq!(actual.rgba, expected.rgba);
            assert_eq!(actual.stats, expected.stats);
            work
        };
        compare(&mut source);
        let mut inserted = original.items[0].clone();
        inserted.id = 10;
        inserted.model[1][3] += 0.6;
        let mut replaced = original.items[0].clone();
        replaced.mesh.triangles.pop().unwrap();
        let mut moved = original.items[1].clone();
        moved.model[0][3] -= 0.4;
        let changes = [
            (
                10,
                SceneChangeKind::Spawned,
                std::slice::from_ref(&inserted),
                [64, 20, 16],
            ),
            (
                20,
                SceneChangeKind::Edited {
                    moved: false,
                    mesh_changed: true,
                    material_changed: false,
                },
                std::slice::from_ref(&replaced),
                [64, 0, 16],
            ),
            (
                40,
                SceneChangeKind::Edited {
                    moved: true,
                    mesh_changed: false,
                    material_changed: false,
                },
                std::slice::from_ref(&moved),
                [64, 0, 0],
            ),
            (10, SceneChangeKind::Removed, &[][..], [0, 0, 0]),
        ];
        for (base, (id, kind, items, expected)) in changes.into_iter().enumerate() {
            source
                .apply(SceneUpdate::Delta {
                    environment: None,
                    lights: &[],
                    base: base as u64,
                    revision: base as u64 + 1,
                    time: 0.,
                    changes: &[SceneChange { id, kind, items }],
                })
                .unwrap();
            let work = compare(&mut source);
            assert_eq!(
                [
                    work.instance_write_bytes,
                    work.material_row_write_bytes,
                    work.draw_write_bytes
                ],
                expected
            );
            let repeated = compare(&mut source);
            assert_eq!(
                repeated.instance_write_bytes
                    + repeated.material_row_write_bytes
                    + repeated.draw_write_bytes,
                0
            );
        }
    }

    #[test]
    fn fallback_and_unsent_updates_keep_the_pending_pose_list_bounded() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        if !renderer.capabilities().resident_scene {
            eprintln!("Adapter does not support resident geometry");
            return;
        }
        let mut snapshot = ObjectsWorld::demo().snapshot();
        snapshot.items.sort_by_key(|item| item.id);
        snapshot.items.truncate(2);
        let graph = default_graph(RenderPath::Forward);
        let sources = BTreeMap::new();
        let controls = RenderOverrides::default();
        let mut source = ResidentScene::default();
        source
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: snapshot.clone(),
            })
            .unwrap();
        let render = |renderer: &mut VulkanRenderer, source: &mut ResidentScene| {
            renderer
                .render_scene(
                    super::super::SceneInput::Retained(source),
                    Camera::default(),
                    96,
                    64,
                    &graph,
                    &sources,
                    &controls,
                )
                .unwrap();
            renderer.last_frame_work().unwrap()
        };
        let apply = |source: &mut ResidentScene, revision, edits: &[RenderItem]| {
            let changes: Vec<_> = edits
                .iter()
                .map(|item| SceneChange {
                    id: item.id,
                    kind: SceneChangeKind::Edited {
                        moved: true,
                        material_changed: false,
                        mesh_changed: false,
                    },
                    items: std::slice::from_ref(item),
                })
                .collect();
            source
                .apply(SceneUpdate::Delta {
                    environment: None,
                    lights: &[],
                    base: revision - 1,
                    revision,
                    time: 0.,
                    changes: &changes,
                })
                .unwrap();
            assert_eq!(source.sync(), SceneSync::At(revision));
        };
        assert!(render(&mut renderer, &mut source).resident_scene);
        let mut incoming = snapshot.items.clone();
        incoming[0].model[0] = [f32::MAX, f32::MAX, 0., f32::MAX];
        for revision in 1..=3 {
            incoming[1].model[0][3] += 0.25;
            apply(&mut source, revision, &incoming);
            assert!(!render(&mut renderer, &mut source).resident_scene);
            assert!(
                source.rebuild && source.moved.is_empty(),
                "Compatibility draws retained a stale incremental journal"
            );
        }
        apply(&mut source, 4, &snapshot.items[..1]);
        let work = render(&mut renderer, &mut source);
        assert!(work.resident_scene);
        assert_eq!(work.instance_write_bytes, 64);
        assert_eq!(work.vertex_write_bytes + work.mesh_index_write_bytes, 0);
        // Simulate repeated accepted Host deltas while the producer cannot submit.
        for revision in 5..=12 {
            incoming[1].model[0][3] += 0.25;
            apply(&mut source, revision, &incoming[1..]);
            assert!(
                source.moved.len() <= 2,
                "Unsent updates accumulated historical row indices"
            );
        }
        let work = render(&mut renderer, &mut source);
        assert!(work.resident_scene);
        assert_eq!(work.instance_write_bytes, 64);
        assert_eq!(work.vertex_write_bytes + work.mesh_index_write_bytes, 0);
    }
}
