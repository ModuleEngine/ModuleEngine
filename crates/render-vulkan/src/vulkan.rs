use crate::presentation::DeviceLifetime;
use crate::{
    DeviceCapabilities,
    frames::{Completion, FramePools, Timeline},
    memory::{DeviceAllocator, ResourceMemory},
    staging::StagingCursor,
    transfer::TransferQueue,
};
use crate::{VulkanError, instance::InstanceLifetime};
#[cfg(test)]
use crate::{compiler::compile_hlsl, graph::build_plan};
use crate::{
    compiler::{PassShader, Shaders, verify_resident_vertex, verify_shader},
    geometry,
    graph::{Pass, PassRole, PassState, Plan, StateResource, build_metadata_plan, build_plan_at},
    profiling::{PendingTimings, TimestampCapture, TimestampPool},
    shader_library::{CULLED_VERTEX, RESIDENT_VERTEX},
};
use ash::vk;
use gpu_allocator::vulkan::AllocationScheme;
use module_engine_core::{
    Camera, Frame, Graph, RenderOverrides, RenderResourceCommand, RenderStats, RenderSubmission,
    RendererPerformance, SceneSnapshot,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::{CStr, CString},
    hash::{Hash, Hasher},
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Poll,
    time::{Duration, Instant},
};

#[cfg(feature = "window-surface")]
#[path = "editor_spike.rs"]
pub(crate) mod editor_spike;
#[path = "materials.rs"]
mod materials;
#[cfg(feature = "window-surface")]
#[path = "window_diagnostic.rs"]
mod window_diagnostic;
use materials::{MaterialLayout, MaterialSet};

#[path = "graph_memory.rs"]
mod graph_memory;
#[path = "graph_record.rs"]
mod graph_record;

#[path = "resident.rs"]
pub(crate) mod resident;
#[path = "skinning.rs"]
mod skinning;
pub use resident::ResidentScene;

#[path = "culling.rs"]
pub(crate) mod culling;
pub use culling::{CullingStats, SceneCulling};
#[path = "environment_bake.rs"]
mod environment_bake;
#[path = "environment_gpu.rs"]
pub(crate) mod environment_gpu;
#[path = "exposure.rs"]
mod exposure;
#[path = "lighting.rs"]
pub(crate) mod lighting;
#[path = "shadow_projection.rs"]
mod shadow_projection;
#[path = "shadows.rs"]
pub(crate) mod shadows;
#[path = "temporal.rs"]
mod temporal;

#[cfg(feature = "bench")]
#[path = "meshlet_probe.rs"]
mod meshlet_probe;
#[cfg(feature = "bench")]
pub use meshlet_probe::{
    MeshletBuildReport, MeshletDeviceReport, MeshletScene, project_meshlet_benchmark_vertex,
};

pub enum SceneInput<'a> {
    Snapshot(&'a SceneSnapshot),
    Retained(&'a mut ResidentScene),
    #[cfg(feature = "bench")]
    Meshlets(&'a mut MeshletScene),
}

impl SceneInput<'_> {
    fn snapshot(&self) -> Result<&SceneSnapshot, VulkanError> {
        match self {
            Self::Snapshot(scene) => Ok(scene),
            Self::Retained(scene) => scene.snapshot().map_err(VulkanError::Resource),
            #[cfg(feature = "bench")]
            Self::Meshlets(scene) => Ok(&scene.snapshot),
        }
    }
}

static NEXT_TRACE_ID: AtomicU64 = AtomicU64::new(1);

const INCLUDE_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum AllocationFault {
    BufferHandle,
    BufferMemory,
    ImageHandle,
    ImageMemory,
    ImageView,
}
#[cfg(test)]
#[derive(Default)]
struct AllocationCounts {
    buffers: std::sync::atomic::AtomicUsize,
    images: std::sync::atomic::AtomicUsize,
    views: std::sync::atomic::AtomicUsize,
    memory: std::sync::atomic::AtomicUsize,
}
#[cfg(test)]
impl AllocationCounts {
    fn snapshot(&self) -> [usize; 4] {
        use std::sync::atomic::Ordering::Relaxed;
        [
            self.buffers.load(Relaxed),
            self.images.load(Relaxed),
            self.views.load(Relaxed),
            self.memory.load(Relaxed),
        ]
    }
}
struct RejectedPreparation {
    graph: Graph,
    sources: BTreeMap<String, String>,
    signature: Option<Arc<[String]>>,
    checked: Instant,
    error: VulkanError,
}

struct PreparedPlan {
    plan: Plan,
    pipeline_keys: Arc<[String]>,
}
impl RejectedPreparation {
    fn matches(&self, graph: &Graph, sources: &BTreeMap<String, String>) -> bool {
        self.graph.execution_eq(graph) && &self.sources == sources
    }
}

struct Image {
    device: ash::Device,
    image: vk::Image,
    view: vk::ImageView,
    memory: Option<Arc<ResourceMemory>>,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
    levels: u32,
    layers: u32,
    layout: vk::ImageLayout,
    stage: vk::PipelineStageFlags,
    access: vk::AccessFlags,
    aliased: bool,
    recorded_on_compute: bool,
    #[cfg(test)]
    allocations: std::sync::Arc<AllocationCounts>,
}
struct PendingImage {
    image: Image,
    requirements: vk::MemoryRequirements,
    dedicated: bool,
    view_type: vk::ImageViewType,
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: The frame owner retains this device and the image until GPU use ends. Destroy its
        // view before the image and let its memory owner release the binding afterwards.
        unsafe {
            if self.view != vk::ImageView::null() {
                self.device.destroy_image_view(self.view, None);
                #[cfg(test)]
                self.allocations
                    .views
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
            if self.image != vk::Image::null() {
                self.device.destroy_image(self.image, None);
                #[cfg(test)]
                self.allocations
                    .images
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
            #[cfg(test)]
            if self.memory.is_some() {
                self.allocations
                    .memory
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}
struct Buffer {
    device: ash::Device,
    buffer: vk::Buffer,
    memory: Option<ResourceMemory>,
    size: u64,
    #[cfg(test)]
    allocations: std::sync::Arc<AllocationCounts>,
}
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: The frame or staging owner retains this buffer through GPU use. Destroying its
        // handle precedes releasing the bound memory.
        unsafe {
            if self.buffer != vk::Buffer::null() {
                self.device.destroy_buffer(self.buffer, None);
                #[cfg(test)]
                self.allocations
                    .buffers
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
            #[cfg(test)]
            if self.memory.is_some() {
                self.allocations
                    .memory
                    .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}
struct Pipeline {
    device: ash::Device,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    compute: bool,
    bindless_materials: bool,
    geometry: Geometry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Geometry {
    Expanded,
    Resident,
    Culled,
    #[cfg(feature = "bench")]
    Meshlets,
}

impl Geometry {
    fn meshlets(self) -> bool {
        #[cfg(feature = "bench")]
        {
            self == Self::Meshlets
        }
        #[cfg(not(feature = "bench"))]
        {
            false
        }
    }

    fn push_stages(self) -> vk::ShaderStageFlags {
        #[cfg(feature = "bench")]
        if self.meshlets() {
            return meshlet_probe::STAGES | vk::ShaderStageFlags::FRAGMENT;
        }
        vk::ShaderStageFlags::VERTEX
            | vk::ShaderStageFlags::FRAGMENT
            | vk::ShaderStageFlags::COMPUTE
    }
}

struct FrameResources {
    key: FrameResourceKey,
    images: BTreeMap<String, Image>,
    vertex: Option<Buffer>,
    staging: Option<Buffer>,
    culling: Option<culling::Frame>,
    lighting: Option<lighting::Frame>,
    shadows: Option<shadows::Frame>,
    environment: Option<environment_gpu::Frame>,
}

/// A graph-owned image's bound Vulkan range, for the synchronous benchmark.
#[cfg(feature = "bench")]
#[derive(serde::Serialize)]
pub struct GraphImageAllocation {
    pub resource: String,
    pub format: String,
    pub memory_binding: usize,
    pub offset_bytes: u64,
    pub required_bytes: u64,
}

/// Allocation identity is independent from shader/pipeline identity. Reusing a
/// pipeline under a new pass ID must still allocate its newly named resources.
#[derive(Debug, PartialEq, Eq)]
struct FrameResourceKey {
    size: [usize; 2],
    images: Vec<(String, String, bool)>,
    readback: Vec<ReadbackImage>,
    lifetimes: graph_memory::Lifetimes,
    leased_output: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReadbackImage {
    resource: String,
    kind: usize,
    offset: usize,
    size: usize,
}

impl ReadbackImage {
    fn end(&self) -> usize {
        self.offset + self.size
    }
}

fn frame_readback(plan: &Plan, width: usize, height: usize, detailed: bool) -> Vec<ReadbackImage> {
    let mut readback: Vec<ReadbackImage> = Vec::new();
    let mut push = |resource, kind, texel_bytes| {
        let end = readback.last().map_or(0, ReadbackImage::end);
        readback.push(ReadbackImage {
            resource,
            kind,
            // vkCmdCopyImageToBuffer requires the texel block alignment
            // of the next image, even when prior planes have odd dimensions.
            offset: end.next_multiple_of(texel_bytes),
            size: width * height * texel_bytes,
        });
    };
    push(plan.output.clone(), 0, 4);
    if !detailed {
        return readback;
    }
    if let Some(pass) = plan
        .passes
        .iter()
        .find(|pass| pass.geometry() && !pass.is_custom())
    {
        for (name, kind, bytes) in [("depth", 1, 4), ("normals", 2, 16)] {
            if let Some(spec) = pass.manifest.outputs.iter().find(|spec| spec.name == name) {
                push(pass.resource(&spec.name), kind, bytes);
            }
        }
        if let Some(spec) = pass
            .manifest
            .outputs
            .iter()
            .find(|spec| spec.name == "color" || spec.name == "albedo")
        {
            push(pass.resource(&spec.name), 3, 16);
        }
    } else if let Some(pass) = plan.passes.iter().find(|pass| pass.geometry()) {
        push(format!("{}.__hardware_depth", pass.id), 4, 4);
    }
    readback
}
fn frame_resource_key(
    plan: &Plan,
    width: usize,
    height: usize,
    readback: &[ReadbackImage],
) -> FrameResourceKey {
    let mut images = Vec::new();
    for pass in &plan.passes {
        images.extend(
            pass.manifest
                .outputs
                .iter()
                .map(|spec| (pass.resource(&spec.name), spec.format.clone(), false)),
        );
        if pass.hardware_depth() {
            images.push((
                format!("{}.__hardware_depth", pass.id),
                "d32float".into(),
                true,
            ));
        }
    }
    FrameResourceKey {
        size: [width, height],
        images,
        readback: readback.to_vec(),
        lifetimes: Default::default(),
        leased_output: None,
    }
}
fn validate_frame_images(
    plan: &Plan,
    available: &BTreeSet<&str>,
    readback: &[ReadbackImage],
) -> Result<(), VulkanError> {
    let mut declared = BTreeSet::new();
    for pass in &plan.passes {
        for (_, resource) in pass
            .inputs
            .iter()
            .filter(|(spec, _)| spec.format != "scene")
        {
            if !available.contains(resource.as_str()) {
                return Err(VulkanError::Resource(format!(
                    "GPU pass {} input resource {resource} has no allocated image",
                    pass.id
                )));
            }
        }
        for spec in &pass.manifest.outputs {
            let resource = pass.resource(&spec.name);
            if !declared.insert(resource.clone()) {
                return Err(VulkanError::Resource(format!(
                    "GPU output resource identity collision: {resource}"
                )));
            }
            if !available.contains(resource.as_str()) {
                return Err(VulkanError::Resource(format!(
                    "GPU pass {} output resource {resource} has no allocated image",
                    pass.id
                )));
            }
        }
        if pass.hardware_depth() {
            let resource = format!("{}.__hardware_depth", pass.id);
            if !declared.insert(resource.clone()) {
                return Err(VulkanError::Resource(format!(
                    "GPU depth resource identity collision: {resource}"
                )));
            }
            if !available.contains(resource.as_str()) {
                return Err(VulkanError::Resource(format!(
                    "GPU pass {} hardware depth has no allocated image",
                    pass.id
                )));
            }
        }
    }
    for ReadbackImage { resource, .. } in readback {
        if !available.contains(resource.as_str()) {
            return Err(VulkanError::Resource(format!(
                "GPU readback resource {resource} has no allocated image"
            )));
        }
    }
    Ok(())
}
struct AtlasGpu {
    keys: Vec<usize>,
    atlas: geometry::TextureAtlas,
    image: Image,
    surfaces: Option<(Vec<materials::AtlasSurfaceRow>, Buffer)>,
}
/// Everything referenced by the recorded command buffer remains untouched until
/// completion is confirmed. In particular uploads and evicted pipelines cannot drop.
struct ProducerFlight {
    ticket: u64,
    completion: Completion,
    serial: u64,
    work: FrameWork,
    window_output: Option<String>,
    resources: FrameResources,
    atlas: Option<AtlasGpu>,
    _upload: Option<StagingUpload>,
    materials: Option<Arc<MaterialSet>>,
    _material_upload: Option<Buffer>,
    _scene_buffers: Option<(resident::Buffers, Option<resident::Buffers>)>,
    _skin_frame: Option<Arc<skinning::SkinFrame>>,
    _skin_pipeline: Option<Arc<skinning::Pipeline>>,
    #[cfg(feature = "bench")]
    _meshlet_geometry: Option<Arc<[Buffer; 5]>>,
    #[cfg(feature = "bench")]
    _meshlet_staging: Option<Arc<Buffer>>,
    _transfer_timeline: Option<Arc<Timeline>>,
    _graphics_timeline: Option<Arc<Timeline>>,
    compute_timeline: Option<Arc<Timeline>>,
    needs_graphics_visibility: bool,
    _pipelines: Vec<Arc<Pipeline>>,
    _culling_pipelines: Option<Arc<culling::Pipelines>>,
    _light_pipeline: Option<Arc<lighting::Pipeline>>,
    _shadow_pipelines: Option<Arc<shadows::Pipelines>>,
    _exposure_buffers: Vec<Arc<Buffer>>,
    _temporal_resources: Option<(Arc<temporal::History>, Arc<Buffer>)>,
    _context: Arc<DeviceLifetime>,
    size: [usize; 2],
    stats: RenderStats,
    timings: Option<PendingTimings>,
    cancelled: Arc<AtomicBool>,
    failure: Option<VulkanError>,
}
struct FrameSlot {
    pools: FramePools,
    pending: Option<ProducerFlight>,
    resources: Option<FrameResources>,
    atlas: Option<AtlasGpu>,
    last_serial: u64,
    last_compute_serial: Option<u64>,
    timestamp_pool: Option<Arc<TimestampPool>>,
}

struct StagingUpload {
    buffer: Arc<Buffer>,
    offset: u64,
    ring_range: Option<Range<u64>>,
}

#[derive(Default)]
struct StagingRing {
    buffer: Option<Arc<Buffer>>,
    cursor: StagingCursor,
}

struct ProducerRetirement {
    slots: Vec<FrameSlot>,
    _pipelines: BTreeMap<String, Arc<Pipeline>>,
    _context: Arc<DeviceLifetime>,
}

struct OwnedShaderModule<'a>(&'a ash::Device, vk::ShaderModule);

impl Drop for OwnedShaderModule<'_> {
    fn drop(&mut self) {
        // SAFETY: This short-lived owner holds an unshared module on the creating device. Pipeline
        // creation consumes the shader code before the module drops.
        unsafe { self.0.destroy_shader_module(self.1, None) };
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        // SAFETY: The renderer and submitted frames retain pipeline ownership through completion.
        // These handles belong to the same device.
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
/// Work recorded by the most recent successful Vulkan queue submission.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct FrameWork {
    pub draw_calls: usize,
    /// Recorded color/G-buffer/normal-depth scene draw commands, excluding the Hi-Z seed.
    pub scene_draw_calls: usize,
    pub occluder_draw_calls: usize,
    pub culling_mode: Option<SceneCulling>,
    /// A small diagnostic readback, populated only after submission completion.
    pub culling_stats: Option<CullingStats>,
    #[cfg(feature = "bench")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meshlets: Option<meshlet_probe::MeshletWork>,
    /// Mesh transfers plus expanded vertex writes, including sorted transparent draws.
    pub vertex_write_bytes: usize,
    /// CPU-to-GPU mesh index writes, excluding copies within device memory.
    pub mesh_index_write_bytes: usize,
    /// Vertices written by compute skinning for this frame.
    pub skinned_vertices: usize,
    /// CPU-to-GPU vertex writes targeting the reusable CPU-pose suffix.
    pub deformed_vertex_write_bytes: usize,
    /// CPU-to-GPU index writes targeting the reusable CPU-pose suffix.
    pub deformed_index_write_bytes: usize,
    /// Indices rebuilt on the CPU for the posed suffix, before upload deduplication.
    pub deformed_index_pack_rows: usize,
    /// Per-vertex UV rows encoded anew for the posed suffix.
    pub deformed_uv_pack_rows: usize,
    pub instance_write_bytes: usize,
    pub material_row_write_bytes: usize,
    pub draw_write_bytes: usize,
    pub culling_input_write_bytes: usize,
    /// At least the opaque scene passes use GPU-resident geometry.
    pub resident_scene: bool,
    /// The trailing compute graph batch was submitted to a second queue.
    pub asynchronous_compute: bool,
    pub cpu_prepare_ms: f64,
    pub cpu_temporal_identity_ms: f64,
    pub temporal_geometry_hashed_vertices: usize,
    pub temporal_geometry_hashed_triangles: usize,
    pub temporal_identity_reused: usize,
    pub cpu_record_ms: f64,
    pub cpu_queue_submit_ms: f64,
    /// Synchronous diagnostic GPU wait. Native submissions do not block here.
    pub cpu_wait_ms: f64,
    pub atlas_upload_bytes: usize,
    pub material_images: usize,
    pub material_bc7_images: usize,
    pub punctual_lights: usize,
    pub clustered_local_lights: usize,
    pub shadow_views: usize,
    pub shadow_views_redrawn: usize,
    /// Shadow vertex bytes copied to this slot, excluding alpha texture uploads.
    pub shadow_vertex_write_bytes: u64,
    pub environment_lighting: bool,
    pub material_bc5_images: usize,
    pub material_uploaded_images: usize,
    pub material_upload_bytes: usize,
}

/// Adapter and legacy vertex-buffer limits for one known-size scene.
#[derive(Debug, serde::Serialize)]
pub struct VertexAllocation {
    pub adapter: String,
    pub driver_version_raw: u32,
    pub requested_bytes: u64,
    pub max_buffer_bytes: u64,
    pub max_single_allocation_bytes: u64,
    pub allocation_bytes: Option<u64>,
    pub heap_bytes: Option<u64>,
    pub heap_budget_bytes: Option<u64>,
    pub heap_usage_bytes: Option<u64>,
    pub blocked: Option<String>,
}

const VERTEX_BUFFER_MULTIPLIER: u64 = 2;

#[derive(Clone)]
struct RenderDevice {
    meshlets: bool,
    context: Arc<DeviceLifetime>,
    physical: vk::PhysicalDevice,
    capabilities: DeviceCapabilities,
    timestamp_valid_bits: u32,
}

impl RenderDevice {
    fn producer_slots(&self) -> usize {
        if self.capabilities.use_modern_device() {
            2
        } else {
            1
        }
    }

    fn graphics_queue(&self) -> vk::Queue {
        // SAFETY: Selection always requests queue zero of this graphics family.
        unsafe {
            self.context
                .device
                .get_device_queue(self.capabilities.graphics_family, 0)
        }
    }
}

/// The window and its Scene/Game producers share this logical device and queues.
#[derive(Clone)]
pub struct WindowTarget {
    device: RenderDevice,
    scheduling: WindowScheduling,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowScheduling {
    Default,
    UiFirst,
}

impl WindowTarget {
    pub fn prioritize_ui(mut self) -> Self {
        self.scheduling = WindowScheduling::UiFirst;
        self
    }

    pub fn renderer(&self, root: std::path::PathBuf) -> Result<VulkanRenderer, VulkanError> {
        let mut renderer =
            VulkanRenderer::on_device(root, &self.device, self.device.meshlets, None)?;
        renderer.window_target = Some(self.scheduling);
        Ok(renderer)
    }
}
impl module_engine_core::PresentationTarget for WindowTarget {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Owns the actual graph output until the UI has retired all sampling draws.
pub struct WindowFrame {
    image: Image,
    size: [usize; 2],
    context: Arc<DeviceLifetime>,
    ui_submission: Option<UiSubmission>,
}

struct UiSubmission {
    ready_at: Instant,
    submitted: AtomicBool,
}

impl UiSubmission {
    fn waiting(&self, now: Instant) -> bool {
        // Give the shell a chance to draw, even when the next producer is due.
        // An unpainted or minimized viewport may never sample this image.
        now.duration_since(self.ready_at) < Duration::from_millis(50)
            && !self.submitted.load(Ordering::Acquire)
    }
}

impl WindowFrame {
    pub fn view(&self) -> vk::ImageView {
        self.image.view
    }
    pub fn image(&self) -> vk::Image {
        self.image.image
    }
    pub fn size(&self) -> [usize; 2] {
        self.size
    }
    pub fn belongs_to(&self, target: &WindowTarget) -> bool {
        Arc::ptr_eq(&self.context, &target.device.context)
    }

    /// Release the scheduling hold after submitting a draw on the shared queue.
    pub fn note_ui_submission(&self) {
        if let Some(submission) = &self.ui_submission {
            submission.submitted.store(true, Ordering::Release);
        }
    }
}
impl std::fmt::Debug for WindowFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowFrame")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}
impl module_engine_core::GpuFrame for WindowFrame {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub struct VulkanRenderer {
    resource_root: std::path::PathBuf,
    shaders: Shaders,
    context: Arc<DeviceLifetime>,
    instance: ash::Instance,
    device: ash::Device,
    physical: vk::PhysicalDevice,
    memory: vk::PhysicalDeviceMemoryProperties,
    queue: vk::Queue,
    family: u32,
    window_target: Option<WindowScheduling>,
    window_frames: Vec<Arc<WindowFrame>>,
    slots: Vec<FrameSlot>,
    serial: u64,
    timeline: Option<Arc<Timeline>>,
    allocator: Option<Arc<DeviceAllocator>>,
    transfer: Option<TransferQueue>,
    compute: Option<ComputeQueue>,
    staging: StagingRing,
    staging_alignment: u64,
    capabilities: DeviceCapabilities,
    material_layout: Option<Arc<MaterialLayout>>,
    materials: Option<Arc<MaterialSet>>,
    gpu_scene: resident::GpuScene,
    culling_pipelines: Option<Arc<culling::Pipelines>>,
    light_pipeline: Option<Arc<lighting::Pipeline>>,
    shadow_pipelines: Option<Arc<shadows::Pipelines>>,
    skin_pipeline: Option<Arc<skinning::Pipeline>>,
    baked_environment: Option<(
        module_engine_core::EnvironmentSource,
        Arc<environment_bake::BakedEnvironment>,
    )>,
    exposure_meters: BTreeMap<String, exposure::Meter>,
    temporal_history: Option<temporal::State>,
    #[cfg(any(test, feature = "bench"))]
    exhaustive_light_reference: bool,
    culling_mode: SceneCulling,
    culling_stats: bool,
    #[cfg(feature = "bench")]
    meshlet_device: Option<ash::ext::mesh_shader::Device>,
    storage_buffer_limit: u64,
    max_indirect_draws: u32,
    trace: Option<u64>,
    name: String,
    pipelines: BTreeMap<String, Arc<Pipeline>>,
    next_ticket: u64,
    producer_error: Option<VulkanError>,
    prepared: Option<PreparedPlan>,
    diagnostics: Vec<String>,
    detailed_stats: bool,
    frame_profiling: bool,
    timestamp_valid_bits: u32,
    timestamp_period_ns: f64,
    prepared_inputs: Option<(Graph, BTreeMap<String, String>, Instant)>,
    rejected_inputs: Option<RejectedPreparation>,
    performance: RendererPerformance,
    last_frame_work: Option<FrameWork>,
    #[cfg(test)]
    allocation_fault: Option<AllocationFault>,
    #[cfg(test)]
    allocations: std::sync::Arc<AllocationCounts>,
}
struct ComputeQueue {
    family: u32,
    queue: vk::Queue,
    timeline: Arc<Timeline>,
}

fn has_window_frame_capacity<T>(frames: &[Arc<T>], in_flight: usize) -> bool {
    const MAX_LIVE_WINDOW_FRAMES: usize = 4;
    frames
        .iter()
        .filter(|frame| Arc::strong_count(frame) > 1)
        .count()
        + in_flight
        < MAX_LIVE_WINDOW_FRAMES
}

impl VulkanRenderer {
    pub fn new() -> Result<Self, VulkanError> {
        Self::new_at(crate::compiler::resource_root())
    }
    /// Bind this backend's shader compilation to one explicit package root.
    pub fn new_at(resource_root: std::path::PathBuf) -> Result<Self, VulkanError> {
        Self::new_headless(resource_root, false)
    }

    /// R8.1's explicit device creation path. Normal Editor and Player
    /// constructors leave the optional mesh stages disabled.
    #[cfg(feature = "bench")]
    pub fn new_meshlet_benchmark(
        resource_root: std::path::PathBuf,
        enable_meshlets: bool,
    ) -> Result<Self, VulkanError> {
        Self::new_headless(resource_root, enable_meshlets)
    }

    #[cfg(feature = "bench")]
    pub fn build_meshlet_probe(&self, scene: SceneSnapshot) -> Result<MeshletScene, VulkanError> {
        MeshletScene::new(self, scene)
    }

    #[cfg(feature = "bench")]
    pub fn meshlet_device_report(&self) -> Result<MeshletDeviceReport, VulkanError> {
        MeshletDeviceReport::query(self)
    }

    fn new_headless(
        resource_root: std::path::PathBuf,
        enable_meshlets: bool,
    ) -> Result<Self, VulkanError> {
        let selected = RenderDevice::create(
            Arc::new(InstanceLifetime::new(&[])?),
            enable_meshlets,
            #[cfg(feature = "window-surface")]
            None,
        )?;
        let trace = std::env::var_os("MODULE_ENGINE_VULKAN_TRACE")
            .map(|_| NEXT_TRACE_ID.fetch_add(1, Ordering::Relaxed));
        Self::on_device(resource_root, &selected, enable_meshlets, trace)
    }
}

impl RenderDevice {
    // Creating a presentation device must not open a game graph or its shader catalog.
    fn create(
        owner: Arc<InstanceLifetime>,
        enable_meshlets: bool,
        #[cfg(feature = "window-surface")] surface: Option<&editor_spike::Surface>,
    ) -> Result<Self, VulkanError> {
        // SAFETY: The instance owns the enumerated physical devices and Vulkan fills their names
        // with terminated strings. Device creation uses queried queues/features, borrowed create
        // info valid through the call, and retained instance/device owners for the resulting
        // handles.
        unsafe {
            let instance = owner.raw.clone();
            let candidates = instance
                .enumerate_physical_devices()
                .map_err(VulkanError::api("enumerate adapters"))?;
            let mut selection_error = None;
            let selected = candidates
                .into_iter()
                .filter_map(|physical| {
                    let properties = instance.get_physical_device_properties(physical);
                    if properties.api_version < vk::API_VERSION_1_3 {
                        return None;
                    }
                    let families = instance.get_physical_device_queue_family_properties(physical);
                    let graphics_compute = |p: &vk::QueueFamilyProperties| {
                        p.queue_count != 0
                            && p.queue_flags
                                .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
                    };
                    #[cfg(feature = "window-surface")]
                    let family = match surface {
                        Some(surface) => match surface.queue_family(physical, &families) {
                            Ok(family) => family?,
                            Err(error) => {
                                selection_error.get_or_insert(error);
                                return None;
                            }
                        },
                        None => families.iter().position(graphics_compute)?,
                    };
                    #[cfg(not(feature = "window-surface"))]
                    let family = families.iter().position(graphics_compute)?;
                    let extensions = match instance.enumerate_device_extension_properties(physical)
                    {
                        Ok(extensions) => extensions,
                        Err(error) => {
                            selection_error.get_or_insert(VulkanError::api(
                                "enumerate device extensions",
                            )(error));
                            return None;
                        }
                    };
                    #[cfg(feature = "window-surface")]
                    if surface.is_some()
                        && !extensions.iter().any(|extension| {
                            CStr::from_ptr(extension.extension_name.as_ptr())
                                == ash::khr::swapchain::NAME
                        })
                    {
                        return None;
                    }
                    let capabilities = DeviceCapabilities::query(
                        &instance,
                        physical,
                        &extensions,
                        family as u32,
                        &families,
                    )?;
                    Some((
                        physical,
                        capabilities,
                        properties,
                        families[family].timestamp_valid_bits,
                    ))
                })
                .max_by_key(|(_, _, p, _)| {
                    if p.device_type == vk::PhysicalDeviceType::DISCRETE_GPU {
                        2
                    } else {
                        1
                    }
                });
            let Some((physical, capabilities, properties, timestamp_valid_bits)) = selected else {
                if let Some(error) = selection_error {
                    return Err(error);
                }
                #[cfg(feature = "window-surface")]
                if surface.is_some() {
                    return Err(VulkanError::Presentation(
                        "No R2 Vulkan graphics+compute queue can present to the native window"
                            .into(),
                    ));
                }
                return Err(VulkanError::NoAdapter);
            };
            let name = CStr::from_ptr(properties.device_name.as_ptr())
                .to_string_lossy()
                .into_owned();
            let family = capabilities.graphics_family;
            let modern = capabilities.use_modern_device();
            let transfer_family = capabilities.dedicated_transfer_family.filter(|_| modern);
            let compute = capabilities.async_compute_queue;
            let priorities = [1., 1.];
            let queue_info = |family, count| {
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family)
                    .queue_priorities(&priorities[..count])
            };
            let graphics_count = if compute == Some([family, 1]) { 2 } else { 1 };
            let mut queues = vec![queue_info(family, graphics_count)];
            queues.extend(transfer_family.map(|family| queue_info(family, 1)));
            queues.extend(
                compute
                    .filter(|[compute, _]| *compute != family)
                    .map(|[compute, _]| queue_info(compute, 1)),
            );
            let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default()
                .dynamic_rendering(true)
                .synchronization2(capabilities.synchronization2);
            let bindless = capabilities.bindless_materials;
            let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default()
                .timeline_semaphore(modern || compute.is_some())
                .draw_indirect_count(capabilities.gpu_frustum_culling)
                .descriptor_indexing(bindless)
                .shader_sampled_image_array_non_uniform_indexing(bindless)
                .runtime_descriptor_array(bindless);
            let features = vk::PhysicalDeviceFeatures::default()
                .sampler_anisotropy(bindless)
                .texture_compression_bc(capabilities.material_block_compression)
                .multi_draw_indirect(capabilities.resident_scene)
                .draw_indirect_first_instance(capabilities.resident_scene);
            let mut extensions = Vec::new();
            #[cfg(feature = "window-surface")]
            if surface.is_some() {
                extensions.push(ash::khr::swapchain::NAME.as_ptr());
            }
            if enable_meshlets {
                if !capabilities.tier_b || !bindless {
                    return Err(VulkanError::Resource(format!(
                        "R8.1 meshlets unavailable on {name}: requires task/mesh shaders and indexed materials"
                    )));
                }
                extensions.push(ash::ext::mesh_shader::NAME.as_ptr());
            }
            let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default()
                .task_shader(true)
                .mesh_shader(true);
            let mut device_info = vk::DeviceCreateInfo::default()
                .queue_create_infos(&queues)
                .enabled_extension_names(&extensions)
                .enabled_features(&features)
                .push_next(&mut vulkan13)
                .push_next(&mut vulkan12);
            if enable_meshlets {
                device_info = device_info.push_next(&mut mesh);
            }
            let device = instance
                .create_device(physical, &device_info, None)
                .map_err(|source| VulkanError::CreateDevice {
                    name: name.clone(),
                    source,
                })?;
            let context = Arc::new(DeviceLifetime {
                instance: owner,
                device,
                queue_access: Default::default(),
            });
            Ok(Self {
                meshlets: enable_meshlets,
                context,
                physical,
                capabilities,
                timestamp_valid_bits,
            })
        }
    }
}

impl VulkanRenderer {
    fn on_device(
        resource_root: std::path::PathBuf,
        selected: &RenderDevice,
        _enable_meshlets: bool,
        trace: Option<u64>,
    ) -> Result<Self, VulkanError> {
        let shaders = Shaders::new(&resource_root)?;
        let RenderDevice {
            context,
            physical,
            capabilities,
            timestamp_valid_bits,
            ..
        } = selected.clone();
        let instance = context.instance.raw.clone();
        let device = context.device.clone();
        let family = capabilities.graphics_family;
        let modern = capabilities.use_modern_device();
        let transfer_family = capabilities.dedicated_transfer_family.filter(|_| modern);
        let bindless = capabilities.bindless_materials;
        // SAFETY: The selected device retains this instance and its physical
        // device; its queue families and enabled features were queried at creation.
        unsafe {
            let properties = instance.get_physical_device_properties(physical);
            let name = CStr::from_ptr(properties.device_name.as_ptr())
                .to_string_lossy()
                .into_owned();
            #[cfg(feature = "bench")]
            let meshlet_device =
                _enable_meshlets.then(|| ash::ext::mesh_shader::Device::new(&instance, &device));
            let material_layout = bindless
                .then(|| MaterialLayout::new(&context, capabilities.max_material_anisotropy))
                .transpose()?
                .map(Arc::new);
            let queue = selected.graphics_queue();
            #[cfg(debug_assertions)]
            eprintln!(
                "Vulkan debug device: {name}, type={:?}, API={}.{}.{}, driver={:#x}, queue={family}",
                properties.device_type,
                vk::api_version_major(properties.api_version),
                vk::api_version_minor(properties.api_version),
                vk::api_version_patch(properties.api_version),
                properties.driver_version,
            );
            context.name(device.handle(), || format!("ModuleEngine device ({name})"));
            context.name(queue, || {
                format!("ModuleEngine graphics+compute queue {family}")
            });
            let memory = instance.get_physical_device_memory_properties(physical);
            let transfer = transfer_family
                .map(|family| TransferQueue::new(&context, family))
                .transpose()?;
            let graphics_only = std::env::var_os("MODULE_ENGINE_GRAPH_COMPUTE")
                .is_some_and(|value| value == "graphics");
            let compute = capabilities
                .async_compute_queue
                .filter(|_| !graphics_only)
                .map(|[family, index]| {
                    let queue = device.get_device_queue(family, index);
                    context.name(queue, || {
                        format!("ModuleEngine async compute queue {family}:{index}")
                    });
                    Timeline::new(&context, "ModuleEngine compute timeline").map(|timeline| {
                        ComputeQueue {
                            family,
                            queue,
                            timeline,
                        }
                    })
                })
                .transpose()?;
            let timeline = (modern || compute.is_some())
                .then(|| Timeline::new(&context, "ModuleEngine graphics timeline"))
                .transpose()?;
            let allocator = modern
                .then(|| DeviceAllocator::new(&context, &instance, physical))
                .transpose()?;
            let mut slots = Vec::new();
            for _ in 0..selected.producer_slots() {
                slots.push(FrameSlot {
                    pools: FramePools::new(
                        &context,
                        family,
                        transfer_family,
                        compute.as_ref().map(|queue| queue.family),
                    )?,
                    pending: None,
                    resources: None,
                    atlas: None,
                    last_serial: 0,
                    last_compute_serial: None,
                    timestamp_pool: None,
                });
            }
            if let Some(trace) = trace {
                eprintln!(
                    "Vulkan device renderer={trace} adapter={name:?} driver={:#x} tier_a={} tier_b={} tier_c={} timeline={} bindless_materials={bindless} graphics_family={family} transfer_family={} slots={}",
                    properties.driver_version,
                    capabilities.tier_a,
                    capabilities.tier_b,
                    capabilities.tier_c,
                    timeline.is_some(),
                    transfer_family.unwrap_or(family),
                    slots.len(),
                );
            }
            Ok(Self {
                context,
                instance,
                device,
                physical,
                memory,
                queue,
                family,
                window_target: None,
                window_frames: Vec::new(),
                slots,
                serial: 0,
                timeline,
                allocator,
                transfer,
                compute,
                staging: StagingRing::default(),
                staging_alignment: properties
                    .limits
                    .optimal_buffer_copy_offset_alignment
                    .max(4),
                capabilities,
                material_layout,
                materials: None,
                gpu_scene: resident::GpuScene::default(),
                culling_pipelines: None,
                light_pipeline: None,
                shadow_pipelines: None,
                skin_pipeline: None,
                baked_environment: None,
                exposure_meters: BTreeMap::new(),
                temporal_history: None,
                culling_mode: SceneCulling::default(),
                culling_stats: false,
                #[cfg(feature = "bench")]
                meshlet_device,
                storage_buffer_limit: u64::from(properties.limits.max_storage_buffer_range),
                max_indirect_draws: properties.limits.max_draw_indirect_count,
                trace,
                name,
                pipelines: BTreeMap::new(),
                prepared: None,
                diagnostics: vec![],
                resource_root,
                shaders,
                next_ticket: 0,
                producer_error: None,
                detailed_stats: true,
                frame_profiling: false,
                #[cfg(any(test, feature = "bench"))]
                exhaustive_light_reference: false,
                timestamp_valid_bits,
                timestamp_period_ns: f64::from(properties.limits.timestamp_period),
                prepared_inputs: None,
                rejected_inputs: None,
                performance: RendererPerformance::default(),
                last_frame_work: None,
                #[cfg(test)]
                allocation_fault: None,
                #[cfg(test)]
                allocations: std::sync::Arc::default(),
            })
        }
    }
    pub fn device_name(&self) -> &str {
        &self.name
    }
    /// Installing a different GUI device is transactional: prepare a compatible
    /// backend before retiring the accepted one. Outstanding leases are never
    /// invalidated, and target churn cannot multiply the four-slot pool.
    fn require_idle_presentation_target(&self) -> Result<(), VulkanError> {
        if self.slots.iter().any(|slot| slot.pending.is_some())
            || self
                .window_frames
                .iter()
                .any(|frame| Arc::strong_count(frame) > 1)
        {
            return Err(VulkanError::Presentation(
                "GPU presentation target still has leased frames".into(),
            ));
        }
        Ok(())
    }

    pub fn set_window_target(&mut self, target: &WindowTarget) -> Result<(), VulkanError> {
        if self.window_target.is_some() && Arc::ptr_eq(&self.context, &target.device.context) {
            self.window_target = Some(target.scheduling);
            return Ok(());
        }
        self.require_idle_presentation_target()?;
        let mut replacement = Self::on_device(
            self.resource_root.clone(),
            &target.device,
            target.device.meshlets,
            self.trace,
        )?;
        replacement.window_target = Some(target.scheduling);
        replacement.detailed_stats = self.detailed_stats;
        replacement.frame_profiling = self.frame_profiling;
        replacement.next_ticket = self.next_ticket;
        if let Some((graph, sources, _)) = &self.prepared_inputs {
            replacement.prepare(graph, sources)?;
        }
        *self = replacement;
        Ok(())
    }

    pub fn clear_window_target(&mut self) -> Result<(), VulkanError> {
        if self.window_target.is_some() {
            self.require_idle_presentation_target()?;
            self.window_frames.clear();
            self.window_target = None;
        }
        Ok(())
    }
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
    /// Player mode avoids reading depth/normal/color diagnostics every frame.
    /// Geometry submission counts remain available; visibility counts are omitted.
    pub fn set_detailed_stats(&mut self, enabled: bool) {
        self.detailed_stats = enabled;
    }
    pub fn set_frame_profiling(&mut self, enabled: bool) {
        self.frame_profiling = enabled;
    }
    /// Populate every cluster with all local lights for untimed image comparisons.
    #[cfg(any(test, feature = "bench"))]
    pub fn set_exhaustive_light_reference(&mut self, enabled: bool) {
        self.exhaustive_light_reference = enabled;
    }
    pub fn performance(&self) -> RendererPerformance {
        self.performance
    }
    pub fn capabilities(&self) -> DeviceCapabilities {
        self.capabilities
    }
    pub fn frame_capacity(&self) -> usize {
        self.slots.len()
    }
    pub fn allocator_stats(&self) -> Option<[u64; 3]> {
        self.allocator.as_ref().map(|allocator| allocator.stats())
    }
    pub fn last_frame_work(&self) -> Option<FrameWork> {
        self.last_frame_work
    }

    /// Inspect the completed synchronous readback slot. Binding numbers are
    /// local to this report. Ranges on the same binding may be unioned to
    /// compare renderers that alias the storage of multiple images.
    #[cfg(feature = "bench")]
    pub fn synchronous_graph_image_allocations(&self) -> Option<Vec<GraphImageAllocation>> {
        let resources = self.slots[0].resources.as_ref()?;
        let mut bindings = BTreeMap::new();
        Some(
            resources
                .images
                .iter()
                .map(|(resource, image)| {
                    let (memory, offset_bytes) = image.memory.as_ref().unwrap().binding();
                    let next_binding = bindings.len();
                    let memory_binding = *bindings.entry(memory).or_insert(next_binding);
                    // The slot owns the image and its bound memory. This query
                    // is diagnostic and neither allocates nor submits work.
                    let required_bytes =
                        // SAFETY: The allocated image belongs to this device and its slot retains
                        // the handle during the query.
                        unsafe { self.device.get_image_memory_requirements(image.image).size };
                    GraphImageAllocation {
                        resource: resource.clone(),
                        format: format!("{:?}", image.format),
                        memory_binding,
                        offset_bytes,
                        required_bytes,
                    }
                })
                .collect(),
        )
    }

    /// Reuse the detailed capture of the completed synchronous frame.
    #[cfg(feature = "bench")]
    pub fn synchronous_graph_readback(&self, resource: &str) -> Result<Vec<u8>, VulkanError> {
        let slot = &self.slots[0];
        let resources = slot
            .resources
            .as_ref()
            .filter(|_| slot.pending.is_none())
            .ok_or(VulkanError::NoReadback)?;
        let staging = resources.staging.as_ref().ok_or(VulkanError::NoReadback)?;
        let plane = resources
            .key
            .readback
            .iter()
            .find(|plane| plane.resource == resource)
            .ok_or(VulkanError::NoReadback)?;
        let mut bytes = vec![0; plane.size];
        // SAFETY: The synchronous slot has completed its transfer-to-host barrier.
        // The readback plane is a range of the staging allocation owned by the slot.
        unsafe {
            staging
                .memory
                .as_ref()
                .unwrap()
                .access(staging.size, |mapped| {
                    std::ptr::copy_nonoverlapping(
                        mapped.add(plane.offset),
                        bytes.as_mut_ptr(),
                        bytes.len(),
                    );
                })?;
        }
        Ok(bytes)
    }

    pub fn set_scene_culling(&mut self, mode: SceneCulling) {
        self.culling_mode = mode;
    }

    pub fn set_culling_stats(&mut self, enabled: bool) {
        self.culling_stats = enabled;
    }

    /// Test the actual buffer size and memory type used by the current path,
    /// without allocating the buffer's backing memory or expanding geometry.
    pub fn probe_vertex_allocation(&self, triangles: usize) -> VertexAllocation {
        let requested_bytes = (triangles as u64)
            .saturating_mul((3 * geometry::VERTEX_BYTES) as u64 * VERTEX_BUFFER_MULTIPLIER)
            .max(4);
        let mut v11 = vk::PhysicalDeviceVulkan11Properties::default();
        let mut v13 = vk::PhysicalDeviceVulkan13Properties::default();
        let mut physical = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut v11)
            .push_next(&mut v13);
        // SAFETY: The selected physical device belongs to this live instance and both property
        // chain members remain writable.
        unsafe {
            self.instance
                .get_physical_device_properties2(self.physical, &mut physical)
        };
        let driver_version_raw = physical.properties.driver_version;
        let mut result = VertexAllocation {
            adapter: self.name.clone(),
            driver_version_raw,
            requested_bytes,
            max_buffer_bytes: v13.max_buffer_size,
            max_single_allocation_bytes: v11.max_memory_allocation_size,
            allocation_bytes: None,
            heap_bytes: None,
            heap_budget_bytes: None,
            heap_usage_bytes: None,
            blocked: None,
        };
        if requested_bytes > result.max_buffer_bytes
            || requested_bytes > result.max_single_allocation_bytes
        {
            result.blocked = Some(
                "Legacy vertex buffer exceeds the selected adapter's buffer or allocation limit"
                    .into(),
            );
            return result;
        }
        // SAFETY: This diagnostic creates and destroys a private, unbound buffer on the live
        // device. No commands can reference it.
        let requirements = unsafe {
            let buffer = match self.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(requested_bytes)
                    .usage(vk::BufferUsageFlags::VERTEX_BUFFER)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE),
                None,
            ) {
                Ok(buffer) => buffer,
                Err(error) => {
                    result.blocked = Some(format!("Create legacy vertex buffer: {error:?}"));
                    return result;
                }
            };
            let requirements = self.device.get_buffer_memory_requirements(buffer);
            self.device.destroy_buffer(buffer, None);
            requirements
        };
        result.allocation_bytes = Some(requirements.size);
        let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let memory_type = match self.memory_type(requirements.memory_type_bits, host) {
            Ok(index) => index,
            Err(error) => {
                result.blocked = Some(error.to_string());
                return result;
            }
        };
        let heap = self.memory.memory_types[memory_type as usize].heap_index as usize;
        result.heap_bytes = Some(self.memory.memory_heaps[heap].size);
        if requirements.size > self.memory.memory_heaps[heap].size
            || requirements.size > result.max_single_allocation_bytes
        {
            result.blocked = Some(
                "Legacy vertex allocation exceeds its host-visible heap or allocation limit".into(),
            );
            return result;
        }
        // SAFETY: The selected physical device was enumerated from this instance.
        let extensions = unsafe {
            self.instance
                .enumerate_device_extension_properties(self.physical)
        };
        if extensions.is_ok_and(|extensions| {
            // SAFETY: Device extension enumeration fills each fixed name array with a NUL-
            // terminated string.
            extensions.iter().any(|extension| unsafe {
                CStr::from_ptr(extension.extension_name.as_ptr()) == ash::ext::memory_budget::NAME
            })
        }) {
            let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
            let mut memory = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
            // SAFETY: The adapter advertised memory-budget properties. The query writes into the
            // live properties chain for that physical device.
            unsafe {
                self.instance
                    .get_physical_device_memory_properties2(self.physical, &mut memory)
            };
            result.heap_budget_bytes = Some(budget.heap_budget[heap]);
            result.heap_usage_bytes = Some(budget.heap_usage[heap]);
            if requirements.size > budget.heap_budget[heap].saturating_sub(budget.heap_usage[heap])
            {
                result.blocked = Some(
                    "Legacy vertex allocation exceeds currently available host-visible heap budget"
                        .into(),
                );
            }
        }
        result
    }
    /// Explicit preparation always fingerprints current include contents. Only
    /// ordinary render calls coalesce unchanged-source dependency scans.
    pub fn prepare(
        &mut self,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
    ) -> Result<(), VulkanError> {
        self.prepare_checked(graph, sources, false)
    }
    fn reject_preparation(
        &mut self,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        signature: Option<Arc<[String]>>,
        error: VulkanError,
    ) -> Result<(), VulkanError> {
        self.diagnostics = vec![error.to_string()];
        self.rejected_inputs = Some(RejectedPreparation {
            graph: graph.clone(),
            sources: sources.clone(),
            signature,
            checked: Instant::now(),
            error: error.clone(),
        });
        Err(error)
    }
    fn prepare_checked(
        &mut self,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        reuse_rejection: bool,
    ) -> Result<(), VulkanError> {
        self.performance.prepare_calls += 1;
        self.performance.plan_builds += 1;
        let started = Instant::now();
        let plan = match build_plan_at(graph, sources, &self.resource_root) {
            Ok(plan) => plan,
            Err(error) => {
                return self.reject_preparation(graph, sources, None, error);
            }
        };
        let signature: Arc<[String]> = plan.passes.iter().map(pipeline_key).collect();
        if reuse_rejection
            && let Some(rejected) = &mut self.rejected_inputs
            && rejected.matches(graph, sources)
            && rejected.signature.as_deref() == Some(signature.as_ref())
        {
            rejected.checked = Instant::now();
            self.performance.rejected_cache_hits += 1;
            return Err(rejected.error.clone());
        }
        if let Err(error) = self.prepare_plan(&plan, &signature) {
            return self.reject_preparation(graph, sources, Some(signature), error);
        }
        self.prepared = Some(PreparedPlan {
            plan,
            pipeline_keys: signature,
        });
        self.prepared_inputs = Some((graph.clone(), sources.clone(), Instant::now()));
        self.rejected_inputs = None;
        self.performance.prepare_ns += started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        self.diagnostics.clear();
        Ok(())
    }
    fn prepare_plan(&mut self, plan: &Plan, keys: &[String]) -> Result<(), VulkanError> {
        if let Err(error) = schedule_overrides(plan, &RenderOverrides::default()) {
            self.diagnostics = vec![error.to_string()];
            return Err(error);
        }
        if plan.passes.len() > 64 {
            return Err(VulkanError::PassLimit);
        }
        if self.pipelines.len() > 256 {
            let mut keep = BTreeSet::new();
            let previous = self.prepared.iter().flat_map(|prepared| {
                prepared
                    .plan
                    .passes
                    .iter()
                    .zip(prepared.pipeline_keys.iter())
            });
            for (pass, key) in plan.passes.iter().zip(keys).chain(previous) {
                if pass.has_bindless_variant() && self.material_layout.is_some() {
                    keep.insert(atlas_pipeline_key(key));
                }
                if pass.resident_geometry() && self.capabilities.resident_scene {
                    keep.insert(resident_pipeline_key(key));
                    if self.capabilities.gpu_frustum_culling {
                        keep.insert(culled_pipeline_key(key));
                    }
                }
                keep.insert(key.clone());
            }
            self.pipelines.retain(|key, _| keep.contains(key));
        }
        for (pass, key) in plan.passes.iter().zip(keys) {
            self.prepare_pipeline(pass, key.clone(), true, Geometry::Expanded)?;
            if pass.resident_geometry() && self.capabilities.resident_scene {
                self.prepare_pipeline(pass, resident_pipeline_key(key), true, Geometry::Resident)?;
                if self.capabilities.gpu_frustum_culling {
                    self.prepare_pipeline(pass, culled_pipeline_key(key), true, Geometry::Culled)?;
                }
            }
        }
        if self.capabilities.gpu_frustum_culling
            && self.culling_pipelines.is_none()
            && plan.passes.iter().any(Pass::resident_geometry)
        {
            self.culling_pipelines = Some(Arc::new(culling::Pipelines::new(self)?));
        }
        Ok(())
    }
    fn prepare_pipeline(
        &mut self,
        pass: &Pass,
        key: String,
        allow_indexed: bool,
        geometry: Geometry,
    ) -> Result<(), VulkanError> {
        if self.pipelines.contains_key(&key) {
            return Ok(());
        }
        self.performance.pipeline_build_attempts += 1;
        let pipeline = self
            .create_pipeline(pass, allow_indexed, geometry)
            .map_err(|error| VulkanError::Pass {
                pass: pass.id.clone(),
                source: Arc::new(error),
            })?;
        if crate::compiler::dependency_fingerprint_at(&self.resource_root, &pass.source)?
            != pass.dependency_hash
        {
            return Err(VulkanError::PassDependenciesChanged(pass.id.clone()));
        }
        self.pipelines.insert(key, Arc::new(pipeline));
        self.performance.pipeline_creations += 1;
        Ok(())
    }
    fn prepare_for_render(
        &mut self,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
    ) -> Result<(), VulkanError> {
        if let Some(rejected) = &self.rejected_inputs
            && rejected.matches(graph, sources)
        {
            if rejected.checked.elapsed() < INCLUDE_REFRESH_INTERVAL {
                self.performance.rejected_cache_hits += 1;
                return Err(rejected.error.clone());
            }
            return self.prepare_checked(graph, sources, true);
        }
        if self
            .prepared_inputs
            .as_ref()
            .is_some_and(|(previous, text, checked)| {
                checked.elapsed() < INCLUDE_REFRESH_INTERVAL
                    && previous.execution_eq(graph)
                    && text == sources
            })
        {
            self.performance.plan_cache_hits += 1;
            return Ok(());
        }
        self.prepare_checked(graph, sources, true)
    }
    fn memory_type(
        &self,
        bits: u32,
        required: vk::MemoryPropertyFlags,
    ) -> Result<u32, VulkanError> {
        (0..self.memory.memory_type_count)
            .find(|i| {
                bits & (1 << i) != 0
                    && self.memory.memory_types[*i as usize]
                        .property_flags
                        .contains(required)
            })
            .ok_or(VulkanError::MemoryType { bits, required })
    }
    fn allocate(
        &self,
        name: &str,
        mut requirements: vk::MemoryRequirements,
        memory_type: u32,
        linear: bool,
        dedicated: Option<AllocationScheme>,
    ) -> Result<ResourceMemory, VulkanError> {
        if let Some(allocator) = &self.allocator {
            requirements.memory_type_bits = 1 << memory_type;
            return allocator.allocate(
                name,
                requirements,
                linear,
                dedicated.unwrap_or(AllocationScheme::GpuAllocatorManaged),
            );
        }
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default();
        let mut info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type);
        if let Some(scheme) = dedicated {
            dedicated_info = match scheme {
                AllocationScheme::DedicatedBuffer(buffer) => dedicated_info.buffer(buffer),
                AllocationScheme::DedicatedImage(image) => dedicated_info.image(image),
                AllocationScheme::GpuAllocatorManaged => unreachable!(),
            };
            info = info.push_next(&mut dedicated_info);
        }
        // SAFETY: The memory index came from the resource requirements and device memory
        // properties. Any dedicated info refers to the live resource and remains available through
        // allocation.
        let memory = unsafe { self.device.allocate_memory(&info, None) }
            .map_err(VulkanError::api("allocate resource memory"))?;
        Ok(ResourceMemory::Standalone(self.context.clone(), memory))
    }
    fn buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<Buffer, VulkanError> {
        self.allocate_buffer(size, usage, false, &[])
    }

    fn device_buffer(&self, size: u64, usage: vk::BufferUsageFlags) -> Result<Buffer, VulkanError> {
        self.allocate_buffer(
            size,
            usage | vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC,
            true,
            &[],
        )
    }

    fn allocate_buffer(
        &self,
        size: u64,
        usage: vk::BufferUsageFlags,
        device_local: bool,
        concurrent: &[u32],
    ) -> Result<Buffer, VulkanError> {
        // SAFETY: The new buffer is private to this call until a compatible allocation is bound. It
        // and its requirements come from the same retained device. The local owner destroys any
        // unsubmitted buffer on error.
        unsafe {
            let size = size.max(4);
            let mut info = vk::BufferCreateInfo::default().size(size).usage(usage);
            if !concurrent.is_empty() {
                info = info
                    .sharing_mode(vk::SharingMode::CONCURRENT)
                    .queue_family_indices(concurrent);
            }
            let buffer = self
                .device
                .create_buffer(&info, None)
                .map_err(VulkanError::api("create buffer"))?;
            self.context
                .name(buffer, || format!("ModuleEngine {usage:?} buffer"));
            #[cfg(test)]
            self.allocations
                .buffers
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut allocated = Buffer {
                device: self.device.clone(),
                buffer,
                memory: None,
                size,
                #[cfg(test)]
                allocations: self.allocations.clone(),
            };
            #[cfg(test)]
            self.allocation_checkpoint(AllocationFault::BufferHandle)?;
            let mut dedicated = vk::MemoryDedicatedRequirements::default();
            let mut requirements = vk::MemoryRequirements2::default().push_next(&mut dedicated);
            self.device.get_buffer_memory_requirements2(
                &vk::BufferMemoryRequirementsInfo2::default().buffer(buffer),
                &mut requirements,
            );
            let requirements = requirements.memory_requirements;
            let host =
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            // CPU frame reads must prefer cached system memory. On a discrete
            // adapter the first HOST_VISIBLE type can be an uncached BAR mapping,
            // whose read bandwidth dominates a 1080p frame despite fast GPU work.
            let memory_type = if device_local {
                self.memory_type(
                    requirements.memory_type_bits,
                    vk::MemoryPropertyFlags::DEVICE_LOCAL,
                )?
            } else if usage.contains(vk::BufferUsageFlags::TRANSFER_DST) {
                self.memory_type(
                    requirements.memory_type_bits,
                    host | vk::MemoryPropertyFlags::HOST_CACHED,
                )
                .or_else(|_| self.memory_type(requirements.memory_type_bits, host))?
            } else {
                self.memory_type(requirements.memory_type_bits, host)?
            };
            allocated.memory = Some(
                self.allocate(
                    "buffer",
                    requirements,
                    memory_type,
                    true,
                    (dedicated.requires_dedicated_allocation != 0)
                        .then_some(AllocationScheme::DedicatedBuffer(buffer)),
                )?,
            );
            #[cfg(test)]
            self.allocations
                .memory
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            self.allocation_checkpoint(AllocationFault::BufferMemory)?;
            let (memory, offset) = allocated.memory.as_ref().unwrap().binding();
            self.device
                .bind_buffer_memory(buffer, memory, offset)
                .map_err(VulkanError::api("bind buffer memory"))?;
            Ok(allocated)
        }
    }
    fn image(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        depth: bool,
    ) -> Result<Image, VulkanError> {
        let pending = self.create_viewport_image(width, height, format, depth, false, None)?;
        let memory = self.allocate_image_memory(&pending)?;
        self.bind_image(pending, Arc::new(memory))
    }

    fn create_viewport_image(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        depth: bool,
        alias: bool,
        concurrent: Option<&[u32]>,
    ) -> Result<PendingImage, VulkanError> {
        // SAFETY: The live instance owns the selected physical device. The image format and
        // required usage flags are checked before allocation.
        unsafe {
            let props = self
                .instance
                .get_physical_device_format_properties(self.physical, format);
            let required = if depth {
                vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT
                    | vk::FormatFeatureFlags::TRANSFER_SRC
            } else {
                vk::FormatFeatureFlags::COLOR_ATTACHMENT
                    | vk::FormatFeatureFlags::STORAGE_IMAGE
                    | vk::FormatFeatureFlags::SAMPLED_IMAGE
                    | vk::FormatFeatureFlags::TRANSFER_SRC
                    | vk::FormatFeatureFlags::TRANSFER_DST
            };
            if !props.optimal_tiling_features.contains(required) {
                return Err(VulkanError::FormatSupport {
                    adapter: self.name.clone(),
                    format,
                    required,
                });
            }
            let usage = if depth {
                vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC
            } else {
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::STORAGE
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST
            };
            let mut info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(usage)
                .initial_layout(vk::ImageLayout::UNDEFINED);
            if alias {
                info = info.flags(vk::ImageCreateFlags::ALIAS);
            }
            if let Some(families) = concurrent {
                info = info
                    .sharing_mode(vk::SharingMode::CONCURRENT)
                    .queue_family_indices(families);
            }
            let aspect = if depth {
                vk::ImageAspectFlags::DEPTH
            } else {
                vk::ImageAspectFlags::COLOR
            };
            self.create_image(&info, aspect)
        }
    }

    fn allocate_image(
        &self,
        info: &vk::ImageCreateInfo<'_>,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Image, VulkanError> {
        let pending = self.create_image(info, aspect)?;
        let memory = self.allocate_image_memory(&pending)?;
        self.bind_image(pending, Arc::new(memory))
    }

    fn create_image(
        &self,
        info: &vk::ImageCreateInfo<'_>,
        aspect: vk::ImageAspectFlags,
    ) -> Result<PendingImage, VulkanError> {
        // SAFETY: The image info and its chains live through creation. On error
        // the local owner destroys any image that was already created.
        unsafe {
            let image = self
                .device
                .create_image(info, None)
                .map_err(VulkanError::api("create image"))?;
            #[cfg(test)]
            self.allocations
                .images
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let allocated = Image {
                device: self.device.clone(),
                image,
                view: vk::ImageView::null(),
                memory: None,
                format: info.format,
                aspect,
                levels: info.mip_levels,
                layers: info.array_layers,
                layout: vk::ImageLayout::UNDEFINED,
                stage: vk::PipelineStageFlags::TOP_OF_PIPE,
                access: vk::AccessFlags::empty(),
                aliased: false,
                recorded_on_compute: false,
                #[cfg(test)]
                allocations: self.allocations.clone(),
            };
            #[cfg(test)]
            self.allocation_checkpoint(AllocationFault::ImageHandle)?;
            let mut dedicated = vk::MemoryDedicatedRequirements::default();
            let mut requirements = vk::MemoryRequirements2::default().push_next(&mut dedicated);
            self.device.get_image_memory_requirements2(
                &vk::ImageMemoryRequirementsInfo2::default().image(image),
                &mut requirements,
            );
            let requirements = requirements.memory_requirements;
            Ok(PendingImage {
                image: allocated,
                requirements,
                dedicated: dedicated.requires_dedicated_allocation != 0,
                view_type: if info.flags.contains(vk::ImageCreateFlags::CUBE_COMPATIBLE) {
                    vk::ImageViewType::CUBE
                } else {
                    vk::ImageViewType::TYPE_2D
                },
            })
        }
    }

    fn allocate_image_memory(&self, pending: &PendingImage) -> Result<ResourceMemory, VulkanError> {
        let memory_type = self.memory_type(
            pending.requirements.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )?;
        self.allocate(
            "image",
            pending.requirements,
            memory_type,
            false,
            pending
                .dedicated
                .then_some(AllocationScheme::DedicatedImage(pending.image.image)),
        )
    }

    fn bind_image(
        &self,
        pending: PendingImage,
        memory: Arc<ResourceMemory>,
    ) -> Result<Image, VulkanError> {
        let PendingImage {
            image: mut allocated,
            view_type,
            ..
        } = pending;
        allocated.memory = Some(memory);
        // SAFETY: The caller supplies memory from the same device with a type,
        // size and alignment supported by this image. The image owns the binding.
        unsafe {
            #[cfg(test)]
            self.allocations
                .memory
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            self.allocation_checkpoint(AllocationFault::ImageMemory)?;
            let (memory, offset) = allocated.memory.as_ref().unwrap().binding();
            self.device
                .bind_image_memory(allocated.image, memory, offset)
                .map_err(VulkanError::api("bind image memory"))?;
            let view = self
                .device
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(allocated.image)
                        .view_type(view_type)
                        .format(allocated.format)
                        .subresource_range(
                            range(allocated.aspect)
                                .level_count(allocated.levels)
                                .layer_count(allocated.layers),
                        ),
                    None,
                )
                .map_err(VulkanError::api("create image view"))?;
            allocated.view = view;
            #[cfg(test)]
            self.allocations
                .views
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            #[cfg(test)]
            self.allocation_checkpoint(AllocationFault::ImageView)?;
            Ok(allocated)
        }
    }
    #[cfg(test)]
    fn allocation_checkpoint(&self, stage: AllocationFault) -> Result<(), VulkanError> {
        if self.allocation_fault == Some(stage) {
            Err(VulkanError::Resource(format!(
                "Injected Vulkan allocation failure: {stage:?}"
            )))
        } else {
            Ok(())
        }
    }
    fn stage_atlas(&mut self, bytes: &[u8]) -> Result<StagingUpload, VulkanError> {
        let size = bytes.len() as u64;
        let (buffer, ring_range) = if let Some(timeline) = &self.timeline {
            let completed = timeline
                .counter()
                .map_err(VulkanError::api("query completed staging ranges"))?;
            if self
                .staging
                .buffer
                .as_ref()
                .is_none_or(|buffer| buffer.size < size)
            {
                let capacity = (size + self.staging_alignment)
                    .next_power_of_two()
                    .max(1024 * 1024);
                let buffer = self.buffer(capacity, vk::BufferUsageFlags::TRANSFER_SRC)?;
                self.staging = StagingRing {
                    buffer: Some(Arc::new(buffer)),
                    cursor: StagingCursor::default(),
                };
            }
            let ring = self.staging.buffer.as_ref().unwrap();
            match self
                .staging
                .cursor
                .reserve(size, ring.size, self.staging_alignment, completed)
            {
                Some(region) => (ring.clone(), Some(region)),
                // One temporary upload can belong to each pending slot.
                None => (
                    Arc::new(self.buffer(size, vk::BufferUsageFlags::TRANSFER_SRC)?),
                    None,
                ),
            }
        } else {
            (
                Arc::new(self.buffer(size, vk::BufferUsageFlags::TRANSFER_SRC)?),
                None,
            )
        };
        let offset = ring_range.as_ref().map_or(0, |range| range.start);
        // SAFETY: The reservation is disjoint from pending staging ranges, or the buffer is new.
        // The host-visible allocation covers offset plus bytes.len() and does not overlap the
        // source slice.
        unsafe {
            buffer
                .memory
                .as_ref()
                .unwrap()
                .access(buffer.size, |mapped| {
                    std::ptr::copy_nonoverlapping(
                        bytes.as_ptr(),
                        mapped.add(offset as usize),
                        bytes.len(),
                    );
                })?;
        }
        Ok(StagingUpload {
            buffer,
            offset,
            ring_range,
        })
    }
    fn create_pipeline(
        &self,
        pass: &Pass,
        allow_indexed: bool,
        geometry: Geometry,
    ) -> Result<Pipeline, VulkanError> {
        // SAFETY: The compiled SPIR-V, entry-point strings, layout bindings and pipeline creation
        // arrays remain live until Vulkan consumes them. All modules, layouts and pipelines are
        // created on this device and unpublished handles are cleaned up locally.
        unsafe {
            let compute = pass.manifest.stage == "compute";
            let bindless = self
                .material_layout
                .as_ref()
                .filter(|_| allow_indexed && pass.has_bindless_variant());
            let variant = match (bindless.is_some(), geometry) {
                (true, Geometry::Culled) => PassShader::Culled,
                (true, _) => PassShader::Indexed,
                (false, _) => PassShader::Compatibility,
            };
            let (_, profile) = variant.entry_profile(pass);
            #[cfg(not(feature = "bench"))]
            let shader = self.shaders.pass(variant, pass)?;
            #[cfg(feature = "bench")]
            let (shader, profile) = if geometry.meshlets() {
                (
                    crate::compiler::compile_hlsl_at(
                        &self.resource_root,
                        meshlet_probe::SOURCE,
                        &pass.manifest.entry,
                        "ps_6_5",
                    )?,
                    "ps_6_5",
                )
            } else {
                (self.shaders.pass(variant, pass)?, profile)
            };
            #[cfg(feature = "bench")]
            if geometry.meshlets() {
                crate::compiler::verify_meshlet_fragment(pass, &shader.words)?;
            }
            if !geometry.meshlets() {
                variant.verify(pass, &shader.words)?;
            }
            if pass.is_custom() && pass.has_bindless_variant() {
                let other = if bindless.is_some() {
                    PassShader::Compatibility
                } else {
                    PassShader::Indexed
                };
                let artifact = self.shaders.pass(other, pass)?;
                other.verify(pass, &artifact.words)?;
            }
            // Compile geometry stages before allocating Vulkan handles.
            let mut geometry_artifacts = Vec::with_capacity(2);
            if !compute && !geometry.meshlets() {
                let (entry, profile) = PassShader::Vertex.entry_profile(pass);
                let artifact = match geometry {
                    Geometry::Culled => self.shaders.fixed(CULLED_VERTEX)?,
                    Geometry::Resident => self.shaders.fixed(RESIDENT_VERTEX)?,
                    _ => self.shaders.pass(PassShader::Vertex, pass)?,
                };
                if geometry != Geometry::Expanded {
                    verify_resident_vertex(&artifact.words, geometry == Geometry::Culled)?;
                } else {
                    verify_shader(pass, &artifact.words, true)?;
                }
                geometry_artifacts.push((vk::ShaderStageFlags::VERTEX, entry, profile, artifact));
            }
            #[cfg(feature = "bench")]
            if geometry.meshlets() {
                for (stage, entry, profile) in [
                    (vk::ShaderStageFlags::TASK_EXT, "mainTask", "as_6_5"),
                    (vk::ShaderStageFlags::MESH_EXT, "mainMesh", "ms_6_5"),
                ] {
                    let artifact = crate::compiler::compile_hlsl_at(
                        &self.resource_root,
                        meshlet_probe::SOURCE,
                        entry,
                        profile,
                    )?;
                    geometry_artifacts.push((stage, entry, profile, artifact));
                }
            }
            let inputs = pass
                .manifest
                .inputs
                .iter()
                .filter(|s| s.format != "scene")
                .count()
                + usize::from(pass.manifest.scene_materials && bindless.is_none());
            let descriptor_count = inputs
                + if compute {
                    pass.manifest.outputs.len()
                } else {
                    0
                };
            let mut bindings: Vec<_> = (0..descriptor_count)
                .map(|i| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(i as u32)
                        .descriptor_type(if i < inputs {
                            vk::DescriptorType::SAMPLED_IMAGE
                        } else {
                            vk::DescriptorType::STORAGE_IMAGE
                        })
                        .descriptor_count(1)
                        .stage_flags(if compute {
                            vk::ShaderStageFlags::COMPUTE
                        } else {
                            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT
                        })
                })
                .collect();
            if let Some(state) = pass.state() {
                bindings.extend(state.bindings().map(|(binding, resource)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(resource.descriptor_type())
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::COMPUTE)
                }));
            }
            if pass.surface_materials() && bindless.is_none() {
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(descriptor_count as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                );
            }
            if pass.clustered_lights && !geometry.meshlets() {
                bindings.extend(lighting::BINDINGS.map(|binding| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(if compute {
                            vk::ShaderStageFlags::COMPUTE
                        } else {
                            vk::ShaderStageFlags::FRAGMENT
                        })
                }));
            }
            if pass.shadow_atlas {
                bindings.push(
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(shadows::SHADOW_BINDING)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .descriptor_count(1)
                        .stage_flags(if compute {
                            vk::ShaderStageFlags::COMPUTE
                        } else {
                            vk::ShaderStageFlags::FRAGMENT
                        }),
                );
            }
            if pass.environment {
                bindings.extend(environment_bindings(pass.sky()).map(|(binding, kind)| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(kind)
                        .descriptor_count(1)
                        .stage_flags(if compute {
                            vk::ShaderStageFlags::COMPUTE
                        } else {
                            vk::ShaderStageFlags::FRAGMENT
                        })
                }));
            }
            if geometry != Geometry::Expanded {
                let last_binding = if geometry == Geometry::Culled || geometry.meshlets() {
                    5
                } else {
                    4
                };
                let stages = if geometry.meshlets() {
                    vk::ShaderStageFlags::MESH_EXT
                } else {
                    vk::ShaderStageFlags::VERTEX
                };
                bindings.extend((1..=last_binding).map(|binding| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(binding)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .descriptor_count(1)
                        .stage_flags(stages)
                }));
            }
            let set_layout = self
                .device
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .map_err(VulkanError::api("create descriptor set layout"))?;
            let mut pipeline = Pipeline {
                device: self.device.clone(),
                pipeline: vk::Pipeline::null(),
                layout: vk::PipelineLayout::null(),
                set_layout,
                compute,
                bindless_materials: bindless.is_some(),
                geometry,
            };
            self.context
                .name(set_layout, || format!("{} descriptor layout", pass.id));
            let mut layouts = vec![set_layout];
            layouts.extend(bindless.map(|material| material.layout));
            let push = [vk::PushConstantRange {
                stage_flags: geometry.push_stages(),
                offset: 0,
                size: 128,
            }];
            pipeline.layout = self
                .device
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(&layouts)
                        .push_constant_ranges(&push),
                    None,
                )
                .map_err(VulkanError::api("create pipeline layout"))?;
            let layout = pipeline.layout;
            self.context
                .name(layout, || format!("{} pipeline layout", pass.id));
            let module = self
                .device
                .create_shader_module(
                    &vk::ShaderModuleCreateInfo::default().code(&shader.words),
                    None,
                )
                .map_err(VulkanError::api("create shader module"))?;
            let module = OwnedShaderModule(&self.device, module);
            self.context.name(module.1, || {
                format!("{} {profile} {}", pass.id, pass.manifest.entry)
            });
            let entry = CString::new(pass.manifest.entry.as_str()).map_err(|source| {
                VulkanError::ShaderEntry {
                    stage: "Shader",
                    source,
                }
            })?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(if compute {
                    vk::ShaderStageFlags::COMPUTE
                } else {
                    vk::ShaderStageFlags::FRAGMENT
                })
                .module(module.1)
                .name(&entry);
            let result = if compute {
                self.device
                    .create_compute_pipelines(
                        vk::PipelineCache::null(),
                        &[vk::ComputePipelineCreateInfo::default()
                            .stage(stage)
                            .layout(layout)],
                        None,
                    )
                    .map(|p| p[0])
                    .map_err(|(partial, source)| {
                        for handle in partial {
                            self.device.destroy_pipeline(handle, None);
                        }
                        VulkanError::api("create compute pipeline")(source)
                    })
            } else {
                let geometry_modules = geometry_artifacts
                    .iter()
                    .map(|(stage, entry, profile, artifact)| {
                        let module = self
                            .device
                            .create_shader_module(
                                &vk::ShaderModuleCreateInfo::default().code(&artifact.words),
                                None,
                            )
                            .map_err(VulkanError::api("create geometry shader module"))?;
                        let module = OwnedShaderModule(&self.device, module);
                        self.context
                            .name(module.1, || format!("{} {profile} {entry}", pass.id));
                        let entry =
                            CString::new(*entry).map_err(|source| VulkanError::ShaderEntry {
                                stage: "Geometry",
                                source,
                            })?;
                        Ok((*stage, entry, module))
                    })
                    .collect::<Result<Vec<_>, VulkanError>>()?;
                let stages: Vec<_> = geometry_modules
                    .iter()
                    .map(|(stage, entry, module)| {
                        vk::PipelineShaderStageCreateInfo::default()
                            .stage(*stage)
                            .module(module.1)
                            .name(entry)
                    })
                    .chain(std::iter::once(stage))
                    .collect();
                let vertex_bindings = [vk::VertexInputBindingDescription {
                    binding: 0,
                    stride: geometry::VERTEX_BYTES as u32,
                    input_rate: vk::VertexInputRate::VERTEX,
                }];
                let attributes = [
                    vk::VertexInputAttributeDescription {
                        location: 0,
                        binding: 0,
                        format: vk::Format::R32G32B32_SFLOAT,
                        offset: 0,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 1,
                        binding: 0,
                        format: vk::Format::R32G32B32_SFLOAT,
                        offset: 12,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 2,
                        binding: 0,
                        format: vk::Format::R32G32B32A32_SFLOAT,
                        offset: 24,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 3,
                        binding: 0,
                        format: vk::Format::R32G32_SFLOAT,
                        offset: 40,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 4,
                        binding: 0,
                        format: vk::Format::R32G32_SFLOAT,
                        offset: 48,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 5,
                        binding: 0,
                        format: vk::Format::R32G32B32A32_SFLOAT,
                        offset: 56,
                    },
                    vk::VertexInputAttributeDescription {
                        location: 6,
                        binding: 0,
                        format: vk::Format::R32G32B32A32_SFLOAT,
                        offset: 72,
                    },
                ];
                let vertex_input = if pass.geometry() && geometry == Geometry::Expanded {
                    vk::PipelineVertexInputStateCreateInfo::default()
                        .vertex_binding_descriptions(&vertex_bindings)
                        .vertex_attribute_descriptions(&attributes)
                } else {
                    vk::PipelineVertexInputStateCreateInfo::default()
                };
                let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
                    .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
                let viewport = vk::PipelineViewportStateCreateInfo::default()
                    .viewport_count(1)
                    .scissor_count(1);
                let raster = vk::PipelineRasterizationStateCreateInfo::default()
                    .polygon_mode(vk::PolygonMode::FILL)
                    .cull_mode(vk::CullModeFlags::NONE)
                    .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
                    .line_width(1.);
                let multi = vk::PipelineMultisampleStateCreateInfo::default()
                    .rasterization_samples(vk::SampleCountFlags::TYPE_1);
                let depth = vk::PipelineDepthStencilStateCreateInfo::default()
                    .depth_test_enable(pass.hardware_depth())
                    .depth_write_enable(pass.hardware_depth())
                    .depth_compare_op(vk::CompareOp::LESS);
                let attachments: Vec<_> = pass
                    .manifest
                    .outputs
                    .iter()
                    .map(|_| {
                        if pass.transparency() {
                            let attachment = vk::PipelineColorBlendAttachmentState::default()
                                .color_write_mask(
                                    vk::ColorComponentFlags::R
                                        | vk::ColorComponentFlags::G
                                        | vk::ColorComponentFlags::B,
                                )
                                .blend_enable(true)
                                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                                .color_blend_op(vk::BlendOp::ADD);
                            if pass.reactive_alpha {
                                // Preserve normal RGB blending and stamp blended pixels with negative alpha.
                                attachment
                                    .color_write_mask(vk::ColorComponentFlags::RGBA)
                                    .src_alpha_blend_factor(vk::BlendFactor::ONE)
                                    .dst_alpha_blend_factor(vk::BlendFactor::ZERO)
                                    .alpha_blend_op(vk::BlendOp::REVERSE_SUBTRACT)
                            } else {
                                attachment
                            }
                        } else {
                            vk::PipelineColorBlendAttachmentState::default()
                                .color_write_mask(vk::ColorComponentFlags::RGBA)
                        }
                    })
                    .collect();
                let blend =
                    vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
                let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
                let dynamic =
                    vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
                let formats: Vec<_> = pass
                    .manifest
                    .outputs
                    .iter()
                    .map(|s| format(&s.format))
                    .collect::<Result<_, _>>()?;
                let mut rendering = vk::PipelineRenderingCreateInfo::default()
                    .color_attachment_formats(&formats)
                    .depth_attachment_format(if pass.hardware_depth() {
                        vk::Format::D32_SFLOAT
                    } else {
                        vk::Format::UNDEFINED
                    });
                let mut info = vk::GraphicsPipelineCreateInfo::default()
                    .stages(&stages)
                    .viewport_state(&viewport)
                    .rasterization_state(&raster)
                    .multisample_state(&multi)
                    .depth_stencil_state(&depth)
                    .color_blend_state(&blend)
                    .dynamic_state(&dynamic)
                    .layout(layout)
                    .push_next(&mut rendering);
                if !geometry.meshlets() {
                    info = info
                        .vertex_input_state(&vertex_input)
                        .input_assembly_state(&assembly);
                }
                self.device
                    .create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
                    .map(|p| p[0])
                    .map_err(|(partial, source)| {
                        for handle in partial {
                            self.device.destroy_pipeline(handle, None);
                        }
                        VulkanError::api("create graphics pipeline")(source)
                    })
            };
            pipeline.pipeline = result?;
            self.context.name(pipeline.pipeline, || {
                format!("{} ({}) pipeline", pass.id, pass.module)
            });
            Ok(pipeline)
        }
    }
    #[allow(clippy::too_many_arguments)] // Public integration boundary fixed by the shared renderer contract.
    pub fn render(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        overrides: &RenderOverrides,
    ) -> Result<Frame, VulkanError> {
        self.render_scene(
            SceneInput::Snapshot(scene),
            camera,
            width,
            height,
            graph,
            sources,
            overrides,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_scene(
        &mut self,
        scene: SceneInput<'_>,
        camera: Camera,
        width: usize,
        height: usize,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        overrides: &RenderOverrides,
    ) -> Result<Frame, VulkanError> {
        if self.slots.iter().any(|slot| slot.pending.is_some()) {
            return Err(VulkanError::ProducerBusy);
        }
        self.render_output(
            scene, camera, width, height, graph, sources, overrides, false, 0,
        )
        .and_then(|frame| frame.ok_or(VulkanError::NoReadback))
    }
    fn window_slot(&self, size: [usize; 2]) -> Option<usize> {
        let idle = self.slots.iter().position(|slot| slot.pending.is_none())?;
        if self.slots[idle]
            .resources
            .as_ref()
            .is_some_and(|resources| resources.key.size == size)
        {
            return Some(idle);
        }
        // After a restart the old ticket may be cancelled while the GPU
        // still owns its resources. Do not build a second cold working set
        // just to overlap that retiring frame. A resize or a live producer
        // keeps its normal admission policy. The next draw polls again.
        let retiring = self.slots.iter().any(|slot| {
            slot.pending.as_ref().is_some_and(|flight| {
                flight.size == size && flight.cancelled.load(Ordering::Acquire)
            })
        });
        (!retiring).then_some(idle)
    }

    /// Render to one of four leased shared images, without host pixel transfer.
    /// Backpressure does no GPU work and leaves portable resource commands pending.
    #[allow(clippy::too_many_arguments)]
    pub fn render_presented(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, VulkanError> {
        self.render_scene_presented(
            SceneInput::Snapshot(scene),
            camera,
            width,
            height,
            graph,
            sources,
            overrides,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_presented(
        &mut self,
        scene: SceneInput<'_>,
        camera: Camera,
        width: usize,
        height: usize,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, VulkanError> {
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || width
                .checked_mul(height)
                .is_none_or(|pixels| pixels > 16_777_216)
        {
            return Err(VulkanError::Viewport);
        }
        let Some(scheduling) = self.window_target else {
            // No presentation target is the explicit legacy/readback mode used
            // by headless callers. A rejected requested target never falls back.
            return self
                .render_scene(scene, camera, width, height, graph, sources, overrides)
                .map(RenderSubmission::Ready);
        };
        if let Some(error) = &self.producer_error {
            return Err(error.clone());
        }
        for index in 0..self.slots.len() {
            if let Some(flight) = &self.slots[index].pending
                && flight.cancelled.load(Ordering::Acquire)
            {
                let _ = self.poll_presented(flight.ticket)?;
            }
        }
        if scheduling == WindowScheduling::UiFirst
            && self.window_frames.last().is_some_and(|frame| {
                frame.size == [width, height]
                    && Arc::strong_count(frame) > 1
                    && frame
                        .ui_submission
                        .as_ref()
                        .is_some_and(|submission| submission.waiting(Instant::now()))
            })
        {
            // Waiting for the UI is a scheduling decision, independent of GPU capacity.
            return Ok(RenderSubmission::Busy);
        }
        let Some(index) = self.window_slot([width, height]) else {
            self.performance.gpu_busy_skips += 1;
            return Ok(RenderSubmission::Busy);
        };
        // The UI can retain a displayed image through resize, an outstanding
        // draw, or a hidden pane. Backpressure bounds those leases plus producers.
        if !has_window_frame_capacity(
            &self.window_frames,
            self.slots.iter().filter(|s| s.pending.is_some()).count(),
        ) {
            self.performance.gpu_busy_skips += 1;
            return Ok(RenderSubmission::Busy);
        }
        self.render_output(
            scene, camera, width, height, graph, sources, overrides, true, index,
        )?;
        Ok(RenderSubmission::Pending(self.next_ticket))
    }

    pub(crate) fn cancellation(&self, ticket: u64) -> Option<Arc<AtomicBool>> {
        self.slots
            .iter()
            .filter_map(|slot| slot.pending.as_ref())
            .find(|flight| flight.ticket == ticket)
            .map(|flight| flight.cancelled.clone())
    }
    /// Poll this exact request without waiting. Async output may need a graphics-queue
    /// visibility handoff before it can be published.
    pub fn poll_presented(&mut self, ticket: u64) -> Result<Option<Frame>, VulkanError> {
        self.poll_presented_for(ticket, std::time::Duration::ZERO)
    }

    pub(crate) fn poll_presented_for(
        &mut self,
        ticket: u64,
        timeout: std::time::Duration,
    ) -> Result<Option<Frame>, VulkanError> {
        if ticket == 0 || ticket > self.next_ticket {
            return Err(VulkanError::UnknownTicket(ticket));
        }
        if let Some(error) = &self.producer_error {
            return Err(error.clone());
        }
        let Some(slot) = self.slots.iter_mut().find(|slot| {
            slot.pending
                .as_ref()
                .is_some_and(|flight| flight.ticket == ticket)
        }) else {
            return Ok(None);
        };
        let flight = slot.pending.as_mut().unwrap();
        self.performance.gpu_completion_polls += 1;
        match flight.completion.ready_within(timeout) {
            Ok(false) => return Ok(None),
            Err(error) => {
                let error = VulkanError::ProducerUnconfirmed {
                    operation: "producer completion",
                    source: error,
                };
                flight.failure = Some(error.clone());
                self.producer_error = Some(error.clone());
                return Err(error);
            }
            Ok(true) => {}
        }
        if flight.needs_graphics_visibility && !flight.cancelled.load(Ordering::Acquire) {
            flight.completion = Completion::new(&self.context, None, 0)?;
            flight.needs_graphics_visibility = false;
            if let Err(source) = flight.completion.join_compute(
                self.queue,
                flight.compute_timeline.as_deref().unwrap(),
                flight.serial,
            ) {
                let error = VulkanError::ProducerUnconfirmed {
                    operation: "join async compute on graphics",
                    source,
                };
                flight.failure = Some(error.clone());
                self.producer_error = Some(error.clone());
                return Err(error);
            }
            return Ok(None);
        }
        let mut flight = slot.pending.take().unwrap();
        if let Some(trace) = self.trace {
            eprintln!(
                "Vulkan frame complete renderer={trace} serial={} ticket={ticket}",
                flight.serial
            );
        }
        if let Some(culling) = &flight.resources.culling {
            flight.work.culling_stats = culling.completed()?;
        }
        let frame = if flight.cancelled.load(Ordering::Acquire) {
            None
        } else {
            self.performance.gpu_presentation_frames += 1;
            self.performance.gpu_presentation_bytes += (flight.size[0] * flight.size[1] * 4) as u64;
            let output = flight
                .window_output
                .as_ref()
                .expect("presented flight output");
            let image = flight
                .resources
                .images
                .remove(output)
                .expect("recorded graph output");
            let gpu = Arc::new(WindowFrame {
                image,
                size: flight.size,
                context: self.context.clone(),
                ui_submission: (self.window_target == Some(WindowScheduling::UiFirst)).then(|| {
                    UiSubmission {
                        ready_at: Instant::now(),
                        submitted: AtomicBool::new(false),
                    }
                }),
            });
            self.window_frames.push(gpu.clone());
            Some(Frame {
                width: flight.size[0],
                height: flight.size[1],
                rgba: Vec::new(),
                gpu: Some(gpu),
                stats: flight.stats,
                timings: flight
                    .timings
                    .as_ref()
                    .map(|timings| Box::new(timings.completed())),
            })
        };
        self.last_frame_work = Some(flight.work);
        slot.resources = Some(flight.resources);
        slot.atlas = flight.atlas;
        Ok(frame)
    }
    pub fn discard_presented(&mut self, ticket: u64) -> Result<(), VulkanError> {
        if ticket == 0 || ticket > self.next_ticket {
            return Err(VulkanError::UnknownTicket(ticket));
        }
        if let Some(flight) = self
            .slots
            .iter()
            .filter_map(|slot| slot.pending.as_ref())
            .find(|flight| flight.ticket == ticket)
        {
            flight.cancelled.store(true, Ordering::Release);
        }
        // Do not wait and do not fabricate completion, even on a fast device.
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn render_output(
        &mut self,
        mut input: SceneInput<'_>,
        camera: Camera,
        width: usize,
        height: usize,
        graph: &Graph,
        sources: &BTreeMap<String, String>,
        overrides: &RenderOverrides,
        direct: bool,
        index: usize,
    ) -> Result<Option<Frame>, VulkanError> {
        if let Some(error) = &self.producer_error {
            return Err(error.clone());
        }
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || width.checked_mul(height).is_none_or(|p| p > 16_777_216)
        {
            return Err(VulkanError::Viewport);
        }
        let serial = self
            .serial
            .checked_add(1)
            .ok_or(VulkanError::TicketExhausted)?;
        let previous = self.slots[index].last_serial;
        if let Some(trace) = self.trace {
            let completed = self
                .timeline
                .as_ref()
                .and_then(|timeline| timeline.counter().ok());
            eprintln!(
                "Vulkan frame begin renderer={trace} serial={serial} slot={index} previous={previous} latest={} completed={completed:?}",
                self.serial
            );
        }
        let prepare_started = Instant::now();
        self.performance.render_calls += 1;
        self.prepare_for_render(graph, sources)?;
        let shadow_source = match &input {
            SceneInput::Retained(source) => Some(&**source),
            _ => None,
        };
        let scene = input.snapshot()?;
        let mut has_surfaces = false;
        let mut has_blend = false;
        let mut opaque_depth_seed = true;
        for surface in scene
            .items
            .iter()
            .filter_map(|item| item.material.pbr.as_ref())
        {
            has_surfaces = true;
            has_blend |= surface.alpha_mode == module_engine_core::AlphaMode::Blend;
            // The position-only depth seed cannot reject alpha cuts or single-sided backfaces.
            opaque_depth_seed &=
                surface.alpha_mode == module_engine_core::AlphaMode::Opaque && surface.double_sided;
        }
        let prepared = self.prepared.as_ref().unwrap();
        #[cfg(feature = "bench")]
        let accepts_lighting = !matches!(input, SceneInput::Meshlets(_));
        #[cfg(not(feature = "bench"))]
        let accepts_lighting = true;
        let has_lights = accepts_lighting && !scene.lights.is_empty();
        let has_environment = accepts_lighting && scene.environment.is_some();
        let material_plan = (has_surfaces || has_lights || has_environment)
            .then(|| prepared.plan.with_surface_payload())
            .flatten();
        // Scene-derived shader variants change manifests or pass flags. Use
        // the prepared keys only for the unchanged pass sequence and contents.
        let prepared_keys =
            (material_plan.is_none() && !has_blend && !has_lights && !has_environment)
                .then(|| prepared.pipeline_keys.clone());
        let mut plan = material_plan.unwrap_or_else(|| prepared.plan.clone());
        let temporal_enabled = plan
            .passes
            .iter()
            .any(|pass| pass.uses_temporal_history() && pass_enabled(pass, overrides));
        if has_blend {
            plan = plan.with_transparency(&self.resource_root)?;
            if temporal_enabled {
                for pass in plan.passes.iter_mut().filter(|pass| pass.transparency()) {
                    pass.reactive_alpha = true;
                }
            }
        }
        let want_shadows = has_lights && scene.lights.iter().any(|light| light.shadows.is_some());
        let clustered =
            (has_lights || has_environment) && plan.enable_clustered_lights(want_shadows);
        let environment_active = clustered && has_environment;
        if environment_active {
            plan = plan.with_environment(&self.resource_root)?;
        }
        let indexed_lights = if environment_active {
            self.capabilities.environment_indexed_materials
        } else if want_shadows {
            self.capabilities.shadowed_indexed_materials
        } else {
            self.capabilities.clustered_indexed_materials
        };
        let resident_lights = if environment_active {
            self.capabilities.environment_resident_scene
        } else if want_shadows {
            self.capabilities.shadowed_resident_scene
        } else {
            self.capabilities.clustered_resident_scene
        };
        let light_camera = geometry::camera_constants(camera, width, height);
        let shadow_plan = if clustered && want_shadows {
            Some(shadow_projection::Plan::new(
                &scene.lights,
                &light_camera,
                plan.shadow_policy,
            )?)
        } else {
            None
        };
        if shadow_plan.is_some() && self.shadow_pipelines.is_none() {
            self.shadow_pipelines = Some(Arc::new(shadows::Pipelines::new(self)?));
        }
        if clustered && self.light_pipeline.is_none() {
            self.light_pipeline = Some(Arc::new(lighting::Pipeline::new(self)?));
        }
        if has_surfaces || clustered {
            for pass in plan.passes.iter().filter(|pass| {
                pass.clustered_lights
                    || pass.environment
                    || pass.reads_surface_materials()
                    || pass.has_role(PassRole::GeometryBuffer) && pass.surface_materials()
                    || pass.transparency()
            }) {
                let key = pipeline_key(pass);
                self.prepare_pipeline(
                    pass,
                    key.clone(),
                    !pass.clustered_lights || indexed_lights,
                    Geometry::Expanded,
                )?;
                if pass.resident_geometry()
                    && self.capabilities.resident_scene
                    && (!clustered || resident_lights)
                {
                    self.prepare_pipeline(
                        pass,
                        resident_pipeline_key(&key),
                        true,
                        Geometry::Resident,
                    )?;
                    if self.capabilities.gpu_frustum_culling {
                        self.prepare_pipeline(
                            pass,
                            culled_pipeline_key(&key),
                            true,
                            Geometry::Culled,
                        )?;
                    }
                }
            }
        }
        let operations = schedule_overrides(&plan, overrides)?;
        let temporal_frame = plan
            .passes
            .iter()
            .find(|pass| pass.uses_temporal_history() && pass_enabled(pass, overrides))
            .map(|pass| {
                temporal::Frame::next(
                    self,
                    pass,
                    [width, height],
                    light_camera,
                    camera,
                    scene,
                    shadow_source,
                )
            })
            .transpose()?;
        let jitter = temporal_frame
            .as_ref()
            .map_or([0.; 2], |state| state.jitter);
        let mut exposure_meters = BTreeMap::new();
        let meter_time = Instant::now();
        for pass in plan.passes.iter().filter(|pass| {
            matches!(pass.state(), Some(PassState::Exposure { .. }))
                && pass_enabled(pass, overrides)
        }) {
            let meter = exposure::Meter::next(self, pass, [width, height], scene.time, meter_time)?;
            exposure_meters.insert(pass.id.clone(), meter);
        }
        let graphics = self.slots[index].pools.graphics.command;
        let compute = self.slots[index]
            .pools
            .compute
            .as_ref()
            .map(|pool| pool.command);
        // Limit the handoff to a trailing compute batch. A raster pass that
        // follows compute stays on graphics with its dependencies. Timestamp
        // profiling keeps all queries in one queue's timestamp domain.
        let compute_start = compute
            .filter(|_| {
                !self.frame_profiling
                    && !clustered
                    && exposure_meters.is_empty()
                    && temporal_frame.is_none()
            })
            .and_then(|_| {
                let first = plan
                    .passes
                    .iter()
                    .rposition(|pass| pass.manifest.stage == "raster")
                    .map_or(0, |last_raster| last_raster + 1);
                (first < plan.passes.len()).then_some(first)
            });
        let asynchronous_compute = compute_start.is_some();
        let synchronization2 = self.capabilities.synchronization2;
        let command = graphics;
        let descriptor_pool = self.slots[index].pools.descriptors;
        let active_passes = || {
            plan.passes
                .iter()
                .filter(|pass| pass_enabled(pass, overrides))
        };
        #[cfg(feature = "bench")]
        let meshlets = match &input {
            SceneInput::Meshlets(source) => {
                if self.meshlet_device.is_none() || !Arc::ptr_eq(&self.context, &source.context) {
                    return Err(VulkanError::Resource(
                        "R8.1 meshlet geometry belongs to another device".into(),
                    ));
                }
                let mut passes = active_passes().filter(|pass| pass.geometry());
                let pass = passes
                    .next()
                    .filter(|pass| {
                        pass.has_role(PassRole::ForwardLighting) && passes.next().is_none()
                    })
                    .ok_or_else(|| {
                        VulkanError::Resource("R8.1 uses one stock Forward scene pass".into())
                    })?;
                self.prepare_pipeline(
                    pass,
                    meshlet_pipeline_key(&pipeline_key(pass)),
                    true,
                    Geometry::Meshlets,
                )?;
                Some(&**source)
            }
            _ => None,
        };
        #[cfg(feature = "bench")]
        let meshlet_frame = meshlets.is_some();
        #[cfg(not(feature = "bench"))]
        let meshlet_frame = false;
        // Transparency still needs a depth-sorted expanded stream. Stock opaque
        // passes can keep the indexed scene and share its material descriptors.
        let transparent_pass = has_blend && active_passes().any(Pass::transparency);
        let mixed_geometry = transparent_pass
            && (!clustered || indexed_lights)
            && !scene.items.iter().any(|item| item.mesh.skin_pose.is_some());
        let resident = match &input {
            SceneInput::Retained(source)
                if self.capabilities.resident_scene
                    && (!clustered || resident_lights)
                    && active_passes().any(|pass| pass.geometry() && pass.resident_geometry())
                    && active_passes().filter(|pass| pass.geometry()).all(|pass| {
                        pass.resident_geometry()
                            || (mixed_geometry
                                && pass.transparency()
                                && pass.has_bindless_variant())
                    }) =>
            {
                match self.gpu_scene.prepare(self, source) {
                    Err(VulkanError::SceneBufferLimit) => None,
                    other => other?,
                }
            }
            _ => None,
        };
        let scene = input.snapshot()?;
        let skin_frame = resident.as_ref().and_then(|r| r.skin_frame.clone());
        if skin_frame.is_some() && self.skin_pipeline.is_none() {
            self.skin_pipeline = Some(Arc::new(skinning::Pipeline::new(self)?));
        }
        let cpu_scene =
            if resident.is_none() && scene.items.iter().any(|item| item.mesh.skin_pose.is_some()) {
                let mut resolved = scene.clone();
                for item in &mut resolved.items {
                    item.mesh.resolve_skin().map_err(VulkanError::Resource)?;
                }
                Some(resolved)
            } else {
                None
            };
        let scene = cpu_scene.as_ref().unwrap_or(scene);
        let objects = scene.items.len();
        let wants_indexed =
            self.material_layout.is_some() && active_passes().any(Pass::has_bindless_variant);
        let indexed = if resident.is_none() && wants_indexed && (!clustered || indexed_lights) {
            self.prepare_materials(scene)?
        } else {
            None
        };
        if meshlet_frame && indexed.is_none() {
            return Err(VulkanError::Resource(
                "R8.1 could not bind the indexed Forward materials".into(),
            ));
        }
        let atlas_overflow_fallback = resident.is_none() && wants_indexed && indexed.is_none();
        let needs_atlas = active_passes().any(|pass| {
            pass.manifest.scene_materials
                && (indexed.is_none() && resident.is_none() || !pass.has_bindless_variant())
        });
        let (materials, material_uploads) = indexed.map_or_else(
            || (None, materials::MaterialUploads::default()),
            |(materials, uploads)| (Some(materials), uploads),
        );
        let mut atlas = None;
        let mut atlas_needs_upload = false;
        if needs_atlas {
            let keys = geometry::texture_keys(scene);
            atlas = self.slots[index].atlas.take().filter(|a| a.keys == keys);
            if atlas.is_none() {
                let decoded = geometry::texture_atlas(scene)?;
                let image = self.image(
                    decoded.width,
                    decoded.height,
                    vk::Format::R8G8B8A8_UNORM,
                    false,
                )?;
                self.context.name(image.image, || "Base-color atlas".into());
                self.context
                    .name(image.view, || "Base-color atlas view".into());
                atlas = Some(AtlasGpu {
                    keys,
                    atlas: decoded,
                    image,
                    surfaces: None,
                });
                atlas_needs_upload = true;
            }
            if active_passes().any(Pass::surface_materials) {
                let atlas = atlas.as_mut().unwrap();
                let rows = materials::atlas_surface_rows(scene, &atlas.atlas.rects);
                if atlas
                    .surfaces
                    .as_ref()
                    .is_none_or(|(previous, _)| *previous != rows)
                {
                    let limit = self.storage_buffer_limit;
                    if std::mem::size_of_val(rows.as_slice()) as u64 > limit {
                        return Err(VulkanError::SceneBufferLimit);
                    }
                    atlas.surfaces = Some((rows.clone(), self.write_host_storage(&rows)?));
                }
            }
        }
        if atlas_overflow_fallback {
            for pass in active_passes().filter(|pass| pass.has_bindless_variant()) {
                self.prepare_pipeline(
                    pass,
                    atlas_pipeline_key(&pipeline_key(pass)),
                    false,
                    Geometry::Expanded,
                )?;
            }
        }
        let no_rects = BTreeMap::new();
        let rects = atlas.as_ref().map_or(&no_rects, |a| &a.atlas.rects);
        let view = [light_camera[12], light_camera[13], light_camera[14]];
        let (vertex_bytes, submitted, blend_draws) = match &resident {
            Some(upload) if mixed_geometry => {
                let slots = self.gpu_scene.material_slots(upload);
                let (bytes, _, draws) =
                    geometry::expanded_vertices(scene, rects, view, Some(slots));
                (bytes, upload.triangles, draws)
            }
            Some(resident) => (Vec::new(), resident.triangles, Vec::new()),
            #[cfg(feature = "bench")]
            None if meshlet_frame => (
                Vec::new(),
                meshlets.unwrap().build_report().source_triangles,
                Vec::new(),
            ),
            None => geometry::expanded_vertices(scene, rects, view, None),
        };
        let readback = if direct {
            Vec::new()
        } else {
            frame_readback(&plan, width, height, self.detailed_stats)
        };
        let mut resource_key = frame_resource_key(&plan, width, height, &readback);
        resource_key.leased_output = direct.then(|| plan.output.clone());
        let early_readback = !self.frame_profiling;
        resource_key.lifetimes = graph_memory::lifetimes(&plan, &operations);
        if !early_readback {
            // The graph timestamps exclude the terminal diagnostic copy.
            for plane in &readback {
                resource_key.lifetimes.get_mut(&plane.resource).unwrap().1 = plan.passes.len();
            }
        }
        let mut reused = self.slots[index]
            .resources
            .take()
            .filter(|r| r.key == resource_key);
        let mut vertex = reused
            .as_mut()
            .and_then(|resources| resources.vertex.take());
        let frame_lighting = if clustered {
            Some(lighting::Frame::prepare(
                self,
                reused
                    .as_mut()
                    .and_then(|resources| resources.lighting.take()),
                &scene.lights,
                &light_camera,
                [width as u32, height as u32],
                shadow_plan.as_ref(),
            )?)
        } else {
            None
        };
        let mut frame_shadows = shadow_plan
            .map(|plan| {
                shadows::Frame::prepare(
                    self,
                    reused.as_mut().and_then(|r| r.shadows.take()),
                    scene,
                    shadow_source,
                    plan,
                    resident
                        .as_ref()
                        .is_some_and(|r| !r.skin_shadows.is_empty()),
                )
            })
            .transpose()?;
        let mut frame_environment = if environment_active {
            Some(environment_gpu::Frame::prepare(
                self,
                reused.as_mut().and_then(|r| r.environment.take()),
                scene.environment.as_ref().unwrap(),
            )?)
        } else {
            None
        };
        // Hi-Z still requires integer-aligned samples. Frustum rejection uses
        // a conservative jitter footprint and keeps source logical ordinals.
        let mut scene_culling = if resident
            .as_ref()
            .is_some_and(|r| r.buffers.culling.is_some())
        {
            culling::Frame::prepare(
                self,
                reused
                    .as_mut()
                    .and_then(|resources| resources.culling.take()),
                [width as u32, height as u32],
                objects,
                opaque_depth_seed && temporal_frame.is_none(),
            )?
        } else {
            None
        };
        if !meshlet_frame && (resident.is_none() || mixed_geometry) {
            if vertex
                .as_ref()
                .is_none_or(|buffer| buffer.size < vertex_bytes.len() as u64)
            {
                vertex = Some(self.buffer(
                    vertex_bytes.len() as u64 * VERTEX_BUFFER_MULTIPLIER,
                    vk::BufferUsageFlags::VERTEX_BUFFER,
                )?);
            }
            let buffer = vertex.as_ref().unwrap();
            // SAFETY: The staging data is separate from the mapped buffer and
            // fits its allocation. The frame slot is available for CPU writes
            // because any previous GPU submission using this slot completed.
            unsafe {
                buffer
                    .memory
                    .as_ref()
                    .unwrap()
                    .access(buffer.size, |mapped| {
                        std::ptr::copy_nonoverlapping(
                            vertex_bytes.as_ptr(),
                            mapped,
                            vertex_bytes.len(),
                        );
                    })?;
            }
        }
        let mut images = reused
            .as_mut()
            .map(|r| std::mem::take(&mut r.images))
            .unwrap_or_default();
        let recycled = if direct {
            let pos = self
                .window_frames
                .iter()
                .position(|f| Arc::strong_count(f) == 1 && f.size == [width, height]);
            let result = pos
                .and_then(|i| Arc::into_inner(self.window_frames.swap_remove(i)))
                .map(|f| f.image);
            self.window_frames.retain(|f| Arc::strong_count(f) > 1);
            result
        } else {
            None
        };
        if let Some(image) = recycled {
            images.insert(plan.output.clone(), image);
        }
        self.populate_graph_images(&resource_key, &mut images)?;
        if synchronization2 {
            for image in images.values_mut() {
                // All graph attachments are overwritten on first use in the
                // reserved slot. Aliased images can no longer claim their
                // previous logical layout.
                image.layout = vk::ImageLayout::UNDEFINED;
            }
        }
        validate_frame_images(
            &plan,
            &images.keys().map(String::as_str).collect(),
            &readback,
        )?;
        let new_staging = if reused.is_none() && !direct {
            let last = readback.last().expect("final color readback");
            let graphics_family = self.family;
            let compute_family = self
                .compute
                .as_ref()
                .map_or(graphics_family, |queue| queue.family);
            let families = [graphics_family, compute_family];
            let concurrent = if graphics_family == compute_family {
                &[][..]
            } else {
                &families[..]
            };
            Some(self.allocate_buffer(
                last.end() as u64,
                vk::BufferUsageFlags::TRANSFER_DST,
                false,
                concurrent,
            )?)
        } else {
            None
        };
        let staging = new_staging.as_ref().or_else(|| {
            reused
                .as_ref()
                .and_then(|resources| resources.staging.as_ref())
        });
        let mut frame_work = FrameWork {
            asynchronous_compute,
            resident_scene: resident.is_some(),
            #[cfg(feature = "bench")]
            meshlets: meshlets.map(MeshletScene::work),
            culling_mode: scene_culling.as_ref().map(culling::Frame::mode),
            atlas_upload_bytes: if atlas_needs_upload {
                atlas.as_ref().unwrap().atlas.rgba.len()
            } else {
                0
            },
            ..Default::default()
        };
        let atlas_upload = atlas_needs_upload
            .then(|| self.stage_atlas(&atlas.as_ref().unwrap().atlas.rgba))
            .transpose()?;
        let uploads = resident
            .as_ref()
            .map_or(&material_uploads, |resident| &resident.uploads);
        let bound_materials = resident
            .as_ref()
            .map(|r| &r.materials)
            .or(materials.as_ref());
        frame_work.material_images = bound_materials.map_or(0, |set| set.image_count());
        [
            frame_work.material_bc7_images,
            frame_work.material_bc5_images,
        ] = bound_materials.map_or([0; 2], |set| set.block_image_counts());
        frame_work.material_uploaded_images = uploads.image_count();
        frame_work.material_upload_bytes = uploads.bytes;
        let material_upload = uploads.stage(self)?;
        let skin_scope = u32::from(skin_frame.is_some());
        if let Some(frame) = &temporal_frame {
            frame_work.cpu_temporal_identity_ms = frame.identity_ms;
            frame_work.temporal_geometry_hashed_vertices = frame.identity_work.vertices;
            frame_work.temporal_geometry_hashed_triangles = frame.identity_work.triangles;
            frame_work.temporal_identity_reused = frame.identity_work.reused;
        }
        let culling_scope = skin_scope + u32::from(scene_culling.is_some());
        let has_grid = frame_lighting
            .as_ref()
            .is_some_and(|frame| frame.local_count() != 0);
        let shadow_scope = culling_scope + u32::from(has_grid) + 1;
        let extra_scopes = shadow_scope - 1 + u32::from(frame_shadows.is_some());
        if let Some(frame) = &frame_shadows {
            frame_work.shadow_views = frame.view_count();
            frame_work.shadow_views_redrawn = frame.redrawn_views();
            frame_work.shadow_vertex_write_bytes = frame.vertex_write_bytes();
        }
        frame_work.environment_lighting = frame_environment.is_some();
        if let Some(frame) = &frame_lighting {
            frame_work.punctual_lights = scene.lights.len();
            frame_work.clustered_local_lights = frame.local_count();
        }
        let capture = self.frame_profiling.then(|| {
            TimestampCapture::new(
                &mut self.slots[index].timestamp_pool,
                &self.context,
                self.timestamp_valid_bits,
                self.timestamp_period_ns,
                skin_frame
                    .as_ref()
                    .map(|_| ("GPU skinning".into(), false))
                    .into_iter()
                    .chain(
                        scene_culling
                            .as_ref()
                            .map(|_| ("Scene culling".into(), false)),
                    )
                    .chain(has_grid.then(|| ("Light clustering".into(), false)))
                    .chain(
                        frame_shadows
                            .as_ref()
                            .map(|frame| ("Shadow atlas".into(), frame.redrawn_views() == 0)),
                    )
                    .chain(
                        plan.passes
                            .iter()
                            .map(|pass| (pass.id.clone(), !pass_enabled(pass, overrides))),
                    )
                    .collect(),
            )
        });
        let timestamps = capture.as_ref().and_then(|capture| capture.as_ref().ok());
        frame_work.cpu_prepare_ms = prepare_started.elapsed().as_secs_f64() * 1000.;
        let recording_started = Instant::now();
        // SAFETY: This descriptor pool belongs to the reserved slot and all prior commands using
        // its sets have completed.
        unsafe {
            self.device
                .reset_descriptor_pool(descriptor_pool, vk::DescriptorPoolResetFlags::empty())
                .map_err(VulkanError::api("reset descriptor pool"))?;
        }
        self.slots[index].pools.graphics.begin()?;
        if let Some(timestamps) = timestamps {
            timestamps.reset(command);
        }
        if let Some(resident) = &resident {
            self.gpu_scene
                .record(resident, &self.device, command, &mut frame_work);
        }
        let mesh_vertex_bytes = frame_work.vertex_write_bytes;
        frame_work.vertex_write_bytes += vertex_bytes.len();
        #[cfg(feature = "bench")]
        if let Some(meshlets) = meshlets {
            meshlets.record_upload(&self.device, command);
        }
        if let Some(staging) = &material_upload {
            uploads.record(&self.device, command, staging);
        }
        if let Some(environment) = &mut frame_environment {
            environment.record(&self.device, command);
        }
        let split_upload = atlas_upload.is_some() && self.transfer.is_some();
        if let (Some(atlas), Some(upload)) = (&mut atlas, &atlas_upload) {
            let region = vk::BufferImageCopy::default()
                .buffer_offset(upload.offset)
                .image_subresource(vk::ImageSubresourceLayers {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    mip_level: 0,
                    base_array_layer: 0,
                    layer_count: 1,
                })
                .image_extent(vk::Extent3D {
                    width: atlas.atlas.width,
                    height: atlas.atlas.height,
                    depth: 1,
                });
            if let Some(transfer) = &self.transfer {
                crate::transfer::record_upload(
                    &self.device,
                    self.slots[index].pools.transfer.as_ref().unwrap(),
                    command,
                    upload.buffer.buffer,
                    atlas.image.image,
                    region,
                    [transfer.family, self.family],
                )?;
                atlas.image.layout = vk::ImageLayout::GENERAL;
                atlas.image.stage = vk::PipelineStageFlags::FRAGMENT_SHADER;
                atlas.image.access = vk::AccessFlags::SHADER_READ;
            } else {
                transition(
                    &self.device,
                    command,
                    &mut atlas.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::AccessFlags::TRANSFER_WRITE,
                );
                // SAFETY: The command buffer is recording outside rendering. The whole atlas region
                // fits the retained upload and the image has been transitioned for transfer writes.
                unsafe {
                    self.device.cmd_copy_buffer_to_image(
                        command,
                        upload.buffer.buffer,
                        atlas.image.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &[region],
                    );
                }
            }
        }
        if let Some(atlas) = &mut atlas
            && !split_upload
        {
            transition(
                &self.device,
                command,
                &mut atlas.image,
                vk::ImageLayout::GENERAL,
                vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::AccessFlags::SHADER_READ,
            );
        }
        if let Some(timestamps) = timestamps {
            timestamps.begin(command, 0);
        }
        if let Some(skin) = &skin_frame {
            if let Some(timestamps) = timestamps {
                timestamps.begin(command, 1);
            }
            skin.record(
                &self.device,
                command,
                descriptor_pool,
                self.skin_pipeline.as_deref().unwrap(),
                &resident.as_ref().unwrap().buffers,
            )?;
            frame_work.skinned_vertices = skin.layout.vertex_count();
            if let Some(timestamps) = timestamps {
                timestamps.end(command, 1);
            }
        }
        if let Some(culling) = &mut scene_culling {
            if let Some(timestamps) = timestamps {
                timestamps.begin(command, 1 + skin_scope);
            }
            culling.record(
                &self.device,
                command,
                descriptor_pool,
                self.culling_pipelines.as_ref().unwrap(),
                resident.as_ref().unwrap(),
                temporal::conservative_culling_view(
                    geometry::camera_constants(camera, width, height),
                    [width, height],
                    jitter,
                ),
                [width as u32, height as u32],
                objects as u32,
            )?;
            if culling.mode() == SceneCulling::HiZ {
                frame_work.occluder_draw_calls = 1;
                frame_work.draw_calls += 1;
            }
            if let Some(timestamps) = timestamps {
                timestamps.end(command, 1 + skin_scope);
            }
        }
        if let Some(frame) = &frame_lighting
            && has_grid
        {
            if let Some(timestamps) = timestamps {
                timestamps.begin(command, 1 + culling_scope);
            }
            let mut cluster_view = light_camera;
            cluster_view[temporal::JITTER_X..temporal::JITTER_X + 2].copy_from_slice(&jitter);
            frame.record(
                &self.device,
                command,
                descriptor_pool,
                self.light_pipeline.as_deref().unwrap(),
                cluster_view,
            )?;
            if let Some(timestamps) = timestamps {
                timestamps.end(command, 1 + culling_scope);
            }
        }
        if let Some(shadows) = &mut frame_shadows {
            if let Some(timestamps) = timestamps {
                timestamps.begin(command, shadow_scope);
            }
            shadows.record(
                &self.device,
                command,
                descriptor_pool,
                self.shadow_pipelines.as_deref().unwrap(),
                resident
                    .as_ref()
                    .zip(self.skin_pipeline.as_ref())
                    .map(|(scene, pipe)| (scene, &pipe.shadows)),
            )?;
            if let Some(timestamps) = timestamps {
                timestamps.end(command, shadow_scope);
            }
        }
        let mut recorder = graph_record::Recorder {
            device: &self.device,
            command,
            synchronization2,
            compute_queue: false,
        };
        for (pass_index, pass) in plan.passes.iter().enumerate() {
            if compute_start == Some(pass_index) {
                if let Some(staging) = staging {
                    recorder.finish_host_read(staging);
                }
                // SAFETY: The graphics list is recording and all render scopes
                // are closed. The compute pool belongs to this reserved slot.
                unsafe { self.device.end_command_buffer(graphics) }
                    .map_err(VulkanError::api("end graphics batch"))?;
                let pool = self.slots[index].pools.compute.as_ref().unwrap();
                pool.begin()?;
                recorder.command = pool.command;
                recorder.compute_queue = true;
            }
            let command = recorder.command;
            if let Some(timestamps) = timestamps {
                timestamps.begin(command, pass_index as u32 + 1 + extra_scopes);
            }
            let enabled = pass_enabled(pass, overrides);
            let key = match &prepared_keys {
                Some(keys) => Cow::Borrowed(keys[pass_index].as_str()),
                None => Cow::Owned(pipeline_key(pass)),
            };
            let key = if resident.is_some() && enabled && pass.resident_geometry() {
                Cow::Owned(if scene_culling.is_some() {
                    culled_pipeline_key(&key)
                } else {
                    resident_pipeline_key(&key)
                })
            } else if atlas_overflow_fallback && enabled && pass.has_bindless_variant() {
                Cow::Owned(atlas_pipeline_key(&key))
            } else {
                key
            };
            #[cfg(feature = "bench")]
            let key = if meshlet_frame && enabled && pass.geometry() {
                Cow::Owned(meshlet_pipeline_key(&key))
            } else {
                key
            };
            let pipeline = &self.pipelines[key.as_ref()];
            let compute = pipeline.compute;
            let stage = if compute {
                vk::PipelineStageFlags::COMPUTE_SHADER
            } else {
                vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::VERTEX_SHADER
            };
            if !enabled {
                let from = &pass
                    .inputs
                    .iter()
                    .find(|(s, _)| s.format != "scene")
                    .unwrap()
                    .1;
                let to = pass.resource(&pass.manifest.outputs[0].name);
                copy_image(
                    recorder,
                    &mut images,
                    from,
                    &to,
                    width as u32,
                    height as u32,
                )?;
            } else {
                if pass.transparency() {
                    copy_image(
                        recorder,
                        &mut images,
                        &pass.inputs[1].1,
                        &pass.resource("color"),
                        width as u32,
                        height as u32,
                    )?;
                }
                for (_, resource) in pass.inputs.iter().filter(|(s, _)| s.format != "scene") {
                    recorder.use_image(
                        images.get_mut(resource).unwrap(),
                        vk::ImageLayout::GENERAL,
                        stage,
                        vk::AccessFlags::SHADER_READ,
                    );
                }
                for spec in &pass.manifest.outputs {
                    let image = images.get_mut(&pass.resource(&spec.name)).unwrap();
                    recorder.use_image(
                        image,
                        if compute {
                            vk::ImageLayout::GENERAL
                        } else {
                            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
                        },
                        if compute {
                            vk::PipelineStageFlags::COMPUTE_SHADER
                        } else {
                            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                        },
                        if compute {
                            vk::AccessFlags::SHADER_WRITE
                        } else {
                            vk::AccessFlags::COLOR_ATTACHMENT_WRITE
                                | if pass.transparency() {
                                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                                } else {
                                    vk::AccessFlags::empty()
                                }
                        },
                    );
                }
                let material_input = pass.manifest.scene_materials && !pipeline.bindless_materials;
                let descriptor_images: Vec<_> = pass
                    .inputs
                    .iter()
                    .filter(|(s, _)| s.format != "scene")
                    .map(|(_, name)| name.clone())
                    .chain(if material_input {
                        vec!["__material_atlas".into()]
                    } else {
                        vec![]
                    })
                    .chain(if compute {
                        pass.manifest
                            .outputs
                            .iter()
                            .map(|s| pass.resource(&s.name))
                            .collect::<Vec<_>>()
                    } else {
                        vec![]
                    })
                    .collect();
                // SAFETY: The live pool belongs to this reserved slot. The selected pipeline's set
                // layout is valid on the same device.
                let set = unsafe {
                    self.device
                        .allocate_descriptor_sets(
                            &vk::DescriptorSetAllocateInfo::default()
                                .descriptor_pool(descriptor_pool)
                                .set_layouts(&[pipeline.set_layout]),
                        )
                        .map_err(VulkanError::api("allocate descriptor set"))?[0]
                };
                let image_infos: Vec<_> = descriptor_images
                    .iter()
                    .map(|name| {
                        vk::DescriptorImageInfo::default()
                            .image_view(if name == "__material_atlas" {
                                atlas.as_ref().unwrap().image.view
                            } else {
                                images[name].view
                            })
                            .image_layout(vk::ImageLayout::GENERAL)
                    })
                    .collect();
                let input_count = pass
                    .inputs
                    .iter()
                    .filter(|(s, _)| s.format != "scene")
                    .count()
                    + usize::from(material_input);
                let mut writes: Vec<_> = image_infos
                    .iter()
                    .enumerate()
                    .map(|(i, info)| {
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(i as u32)
                            .descriptor_type(if i < input_count {
                                vk::DescriptorType::SAMPLED_IMAGE
                            } else {
                                vk::DescriptorType::STORAGE_IMAGE
                            })
                            .image_info(std::slice::from_ref(info))
                    })
                    .collect();
                let buffer_infos = resident
                    .as_ref()
                    .filter(|_| pipeline.geometry != Geometry::Expanded)
                    .map(|r| {
                        r.buffers.bind().map(|buffer| {
                            vk::DescriptorBufferInfo::default()
                                .buffer(buffer.buffer)
                                .range(buffer.size)
                        })
                    });
                let buffer_infos = buffer_infos.as_ref().map(|infos| infos.as_slice());
                let surface_info;
                if pass.surface_materials() && !pipeline.bindless_materials {
                    let (_, rows) = atlas.as_ref().unwrap().surfaces.as_ref().unwrap();
                    surface_info = vk::DescriptorBufferInfo::default()
                        .buffer(rows.buffer)
                        .range(rows.size);
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(descriptor_images.len() as u32)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(std::slice::from_ref(&surface_info)),
                    );
                }
                #[cfg(feature = "bench")]
                let meshlet_infos: Option<[_; 5]> = meshlets
                    .filter(|_| pipeline.geometry.meshlets())
                    .map(|meshlets| {
                        std::array::from_fn(|i| {
                            let buffer = &meshlets.buffers[i];
                            vk::DescriptorBufferInfo::default()
                                .buffer(buffer.buffer)
                                .range(buffer.size)
                        })
                    });
                #[cfg(feature = "bench")]
                let buffer_infos =
                    buffer_infos.or(meshlet_infos.as_ref().map(|infos| infos.as_slice()));
                if let Some(infos) = buffer_infos {
                    writes.extend(infos.iter().enumerate().map(|(index, info)| {
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(index as u32 + 1)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(std::slice::from_ref(info))
                    }));
                }
                let visible_info;
                if pipeline.geometry == Geometry::Culled {
                    let culling = scene_culling.as_ref().unwrap();
                    let buffer = culling.visible_buffer();
                    visible_info = vk::DescriptorBufferInfo::default()
                        .buffer(buffer.buffer)
                        .range(buffer.size);
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(5)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(std::slice::from_ref(&visible_info)),
                    );
                }
                let light_infos;
                if pass.clustered_lights && !pipeline.geometry.meshlets() {
                    light_infos = frame_lighting.as_ref().unwrap().descriptor_infos();
                    writes.extend(lighting::BINDINGS.into_iter().zip(light_infos.iter()).map(
                        |(binding, info)| {
                            vk::WriteDescriptorSet::default()
                                .dst_set(set)
                                .dst_binding(binding)
                                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                                .buffer_info(std::slice::from_ref(info))
                        },
                    ));
                }
                let shadow_info;
                if pass.shadow_atlas {
                    shadow_info = [frame_shadows.as_ref().unwrap().descriptor()];
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(shadows::SHADOW_BINDING)
                            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                            .image_info(&shadow_info),
                    );
                }
                let environment_image_infos;
                let environment_rows_info;
                if pass.environment {
                    let environment = frame_environment.as_ref().unwrap();
                    environment_image_infos = environment.image_infos();
                    environment_rows_info = environment.rows_info();
                    writes.extend(environment_bindings(pass.sky()).map(|(binding, kind)| {
                        let write = vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(binding)
                            .descriptor_type(kind);
                        if binding == environment_gpu::ROWS {
                            write.buffer_info(std::slice::from_ref(&environment_rows_info))
                        } else {
                            write.image_info(std::slice::from_ref(
                                &environment_image_infos
                                    [(binding - environment_gpu::CUBE) as usize],
                            ))
                        }
                    }));
                }
                let temporal = temporal_frame
                    .as_ref()
                    .filter(|_| pass.uses_temporal_history());
                let temporal_descriptors = temporal.map(temporal::Frame::descriptors);
                if let (
                    Some(([read, write], records)),
                    Some(PassState::TemporalResolve {
                        history_read,
                        history_write,
                        motion_records,
                    }),
                ) = (&temporal_descriptors, pass.state())
                {
                    writes.extend([
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(history_read)
                            .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                            .image_info(std::slice::from_ref(read)),
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(history_write)
                            .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                            .image_info(std::slice::from_ref(write)),
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(motion_records)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(std::slice::from_ref(records)),
                    ]);
                }
                let meter = exposure_meters.get(&pass.id);
                let exposure_descriptor = meter.map(exposure::Meter::descriptor);
                if let (Some(info), Some(PassState::Exposure { history })) =
                    (&exposure_descriptor, pass.state())
                {
                    writes.push(
                        vk::WriteDescriptorSet::default()
                            .dst_set(set)
                            .dst_binding(history)
                            .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                            .buffer_info(std::slice::from_ref(info)),
                    );
                }
                let mut constants = light_camera;
                for (i, name) in pass.manifest.parameters.iter().enumerate() {
                    let configured = overrides
                        .parameters
                        .get(&pass.id)
                        .and_then(|p| p.get(name))
                        .or_else(|| pass.params.get(name));
                    constants[16 + i] = if let Some(spec) = pass.scalar(name) {
                        configured.and_then(|v| v.as_f64()).unwrap_or(spec.default) as f32
                    } else if name == "mode" {
                        match configured.and_then(|v| v.as_str()) {
                            Some("aces") => 1.,
                            Some("reinhard") => 0.,
                            None => configured.and_then(|v| v.as_f64()).unwrap_or(1.) as f32,
                            Some(other) => {
                                return Err(VulkanError::Overrides(format!(
                                    "Unknown tone mapping mode {other}"
                                )));
                            }
                        }
                    } else {
                        configured
                            .and_then(|v| v.as_f64())
                            .unwrap_or(if name == "shift" { 0. } else { 1. })
                            as f32
                    };
                }
                if pipeline.bindless_materials {
                    constants[31] = f32::from_bits(materials::FIRST_MATERIAL_ROW);
                }
                if let Some(meter) = meter {
                    constants[exposure::ELAPSED_SECONDS_WORD] = meter.elapsed_seconds;
                    constants[exposure::HISTORY_VALID_WORD] =
                        f32::from(u8::from(meter.has_previous));
                }
                if temporal.is_some()
                    || matches!(
                        pass.role(),
                        Some(
                            PassRole::DeferredLighting
                                | PassRole::AmbientOcclusion
                                | PassRole::EnvironmentBackground
                        )
                    )
                {
                    constants[temporal::JITTER_X..temporal::JITTER_X + 2].copy_from_slice(&jitter);
                }
                if let Some(temporal) = temporal {
                    constants[temporal::VALID_HISTORY] = f32::from(u8::from(temporal.has_previous));
                    temporal.make_history_visible(&self.device, command);
                }
                if pipeline.geometry == Geometry::Culled {
                    constants[29] =
                        f32::from_bits(scene_culling.as_ref().unwrap().visible_offset());
                }
                #[cfg(feature = "bench")]
                if pipeline.geometry.meshlets() {
                    constants[28] = f32::from_bits(meshlets.unwrap().build_report().meshlets);
                }
                let mut push_bytes = Vec::with_capacity(128);
                for value in constants {
                    push_bytes.extend_from_slice(&value.to_ne_bytes());
                }
                let bind_point = if compute {
                    vk::PipelineBindPoint::COMPUTE
                } else {
                    vk::PipelineBindPoint::GRAPHICS
                };
                // SAFETY: The descriptor writes match the bound layout and reference resources
                // retained with this flight. The command buffer is recording on the graphics
                // family, with pass-specific attachment layouts and dynamic state.
                unsafe {
                    self.device.update_descriptor_sets(&writes, &[]);
                    self.device
                        .cmd_bind_pipeline(command, bind_point, pipeline.pipeline);
                    self.device.cmd_bind_descriptor_sets(
                        command,
                        bind_point,
                        pipeline.layout,
                        0,
                        &[set],
                        &[],
                    );
                    if pipeline.bindless_materials {
                        self.device.cmd_bind_descriptor_sets(
                            command,
                            bind_point,
                            pipeline.layout,
                            1,
                            &[bound_materials.unwrap().set],
                            &[],
                        );
                    }
                    if let Some(meter) = meter {
                        if meter.has_previous {
                            meter.synchronize(
                                &self.device,
                                command,
                                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                                vk::AccessFlags::SHADER_READ | vk::AccessFlags::SHADER_WRITE,
                            );
                        }
                        let mut metering_push = push_bytes.clone();
                        let start = exposure::METER_PHASE_WORD * size_of::<f32>();
                        metering_push[start..start + size_of::<f32>()]
                            .copy_from_slice(&1.0_f32.to_ne_bytes());
                        self.device.cmd_push_constants(
                            command,
                            pipeline.layout,
                            pipeline.geometry.push_stages(),
                            0,
                            &metering_push,
                        );
                        self.device.cmd_dispatch(command, 1, 1, 1);
                        meter.synchronize(
                            &self.device,
                            command,
                            vk::AccessFlags::SHADER_WRITE,
                            vk::AccessFlags::SHADER_READ,
                        );
                    }
                    self.device.cmd_push_constants(
                        command,
                        pipeline.layout,
                        pipeline.geometry.push_stages(),
                        0,
                        &push_bytes,
                    );
                    if compute {
                        self.device.cmd_dispatch(
                            command,
                            (width as u32).div_ceil(pass.manifest.workgroup[0]),
                            (height as u32).div_ceil(pass.manifest.workgroup[1]),
                            1,
                        );
                    } else {
                        let attachments: Vec<_> = pass
                            .manifest
                            .outputs
                            .iter()
                            .map(|spec| {
                                vk::RenderingAttachmentInfo::default()
                                    .image_view(images[&pass.resource(&spec.name)].view)
                                    .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                                    .load_op(if pass.transparency() {
                                        vk::AttachmentLoadOp::LOAD
                                    } else {
                                        vk::AttachmentLoadOp::CLEAR
                                    })
                                    .store_op(vk::AttachmentStoreOp::STORE)
                                    .clear_value(vk::ClearValue {
                                        color: vk::ClearColorValue {
                                            float32: if spec.semantic == "hdr_linear"
                                                || spec.semantic == "albedo_linear"
                                            {
                                                [0.02, 0.03, 0.055, 0.]
                                            } else {
                                                [0.; 4]
                                            },
                                        },
                                    })
                            })
                            .collect();
                        let mut rendering = vk::RenderingInfo::default()
                            .render_area(vk::Rect2D {
                                offset: vk::Offset2D { x: 0, y: 0 },
                                extent: vk::Extent2D {
                                    width: width as u32,
                                    height: height as u32,
                                },
                            })
                            .layer_count(1)
                            .color_attachments(&attachments);
                        let depth_attachment;
                        if pass.hardware_depth() {
                            let depth = images
                                .get_mut(&format!("{}.__hardware_depth", pass.id))
                                .unwrap();
                            recorder.use_image(
                                depth,
                                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                                vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
                                    | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS,
                                vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                                    | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                            );
                            depth_attachment = vk::RenderingAttachmentInfo::default()
                                .image_view(depth.view)
                                .image_layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL)
                                .load_op(vk::AttachmentLoadOp::CLEAR)
                                .store_op(vk::AttachmentStoreOp::STORE)
                                .clear_value(vk::ClearValue {
                                    depth_stencil: vk::ClearDepthStencilValue {
                                        depth: 1.,
                                        stencil: 0,
                                    },
                                });
                            rendering = rendering.depth_attachment(&depth_attachment);
                        }
                        self.device.cmd_begin_rendering(command, &rendering);
                        let origin = if pass.geometry() && !pass.is_custom() {
                            jitter
                        } else {
                            [0.; 2]
                        };
                        self.device.cmd_set_viewport(
                            command,
                            0,
                            &[vk::Viewport {
                                x: origin[0],
                                y: origin[1],
                                width: width as f32,
                                height: height as f32,
                                min_depth: 0.,
                                max_depth: 1.,
                            }],
                        );
                        self.device.cmd_set_scissor(
                            command,
                            0,
                            &[vk::Rect2D {
                                offset: vk::Offset2D { x: 0, y: 0 },
                                extent: vk::Extent2D {
                                    width: width as u32,
                                    height: height as u32,
                                },
                            }],
                        );
                        let draws = match pipeline.geometry {
                            #[cfg(feature = "bench")]
                            Geometry::Meshlets => {
                                self.meshlet_device.as_ref().unwrap().cmd_draw_mesh_tasks(
                                    command,
                                    frame_work.meshlets.unwrap().task_groups,
                                    1,
                                    1,
                                );
                                1
                            }
                            Geometry::Culled => {
                                scene_culling.as_ref().unwrap().draw(
                                    &self.device,
                                    command,
                                    &resident.as_ref().unwrap().buffers,
                                    objects as u32,
                                );
                                1
                            }
                            Geometry::Resident => {
                                let resident = resident.as_ref().unwrap();
                                resident.buffers.draw(
                                    &self.device,
                                    command,
                                    pipeline.layout,
                                    &resident.runs,
                                    self.max_indirect_draws,
                                )
                            }
                            Geometry::Expanded => {
                                if pass.geometry() {
                                    self.device.cmd_bind_vertex_buffers(
                                        command,
                                        0,
                                        &[vertex.as_ref().unwrap().buffer],
                                        &[0],
                                    );
                                    if pass.transparency() {
                                        for &(first, count) in &blend_draws {
                                            self.device.cmd_draw(command, count, 1, first, 0);
                                        }
                                        blend_draws.len()
                                    } else {
                                        self.device.cmd_draw(
                                            command,
                                            (submitted * 3) as u32,
                                            1,
                                            0,
                                            0,
                                        );
                                        1
                                    }
                                } else {
                                    self.device.cmd_draw(command, 3, 1, 0, 0);
                                    1
                                }
                            }
                        };
                        frame_work.draw_calls += draws;
                        if pass.geometry() {
                            frame_work.scene_draw_calls += draws;
                        }
                        self.device.cmd_end_rendering(command);
                    }
                }
            }
            if let Some(commands) = operations.get(&pass_index) {
                for operation in commands {
                    match operation {
                        RenderResourceCommand::ClearResource { name, value } => {
                            let image = images.get_mut(name).unwrap();
                            recorder.use_image(
                                image,
                                vk::ImageLayout::GENERAL,
                                vk::PipelineStageFlags::TRANSFER,
                                vk::AccessFlags::TRANSFER_WRITE,
                            );
                            // SAFETY: The copy destination is an allocated color image with
                            // transfer-destination usage in GENERAL. The full requested range
                            // belongs to it and the command is outside rendering.
                            unsafe {
                                self.device.cmd_clear_color_image(
                                    command,
                                    image.image,
                                    vk::ImageLayout::GENERAL,
                                    &vk::ClearColorValue { float32: *value },
                                    &[range(image.aspect)],
                                );
                            }
                        }
                        RenderResourceCommand::CopyResource { from, to } => copy_image(
                            recorder,
                            &mut images,
                            from,
                            to,
                            width as u32,
                            height as u32,
                        )?,
                    }
                }
            }
            if early_readback {
                for plane in &readback {
                    if resource_key.lifetimes[&plane.resource].1 == pass_index {
                        recorder.copy_to_host(
                            images.get_mut(&plane.resource).unwrap(),
                            staging.unwrap(),
                            plane,
                            width as u32,
                            height as u32,
                        );
                    }
                }
            }
            if let Some(timestamps) = timestamps {
                timestamps.end(command, pass_index as u32 + 1 + extra_scopes);
            }
        }
        let command = recorder.command;
        if let Some(timestamps) = timestamps {
            timestamps.end(command, 0);
        }
        if direct {
            let output = images
                .get_mut(&plan.output)
                .ok_or(VulkanError::Presentation(
                    "GPU presentation output has no allocated image".into(),
                ))?;
            if output.format != vk::Format::R8G8B8A8_UNORM {
                return Err(VulkanError::Presentation(
                    "GPU presentation requires RGBA8_UNORM graph output".into(),
                ));
            }
            let (stage, access) = if asynchronous_compute {
                (vk::PipelineStageFlags::empty(), vk::AccessFlags::empty())
            } else {
                (
                    vk::PipelineStageFlags::FRAGMENT_SHADER,
                    vk::AccessFlags::SHADER_READ,
                )
            };
            recorder.use_image(
                output,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                stage,
                access,
            );
        }
        if !early_readback {
            for plane in &readback {
                recorder.copy_to_host(
                    images.get_mut(&plane.resource).unwrap(),
                    staging.unwrap(),
                    plane,
                    width as u32,
                    height as u32,
                );
            }
        }
        if let Some(staging) = staging {
            recorder.finish_host_read(staging);
        }
        // SAFETY: Recording is outside rendering and complete for this batch.
        unsafe { self.device.end_command_buffer(command) }
            .map_err(VulkanError::api("end graph command buffer"))?;
        frame_work.cpu_record_ms = recording_started.elapsed().as_secs_f64() * 1000.;
        let recorded_passes = plan.passes.len() as u64;
        if prepared_keys.is_some() {
            self.performance.record_pipeline_key_cache_hits += recorded_passes;
        } else {
            self.performance.record_pipeline_key_computations += recorded_passes;
        }
        let timings = capture.map(|capture| PendingTimings {
            capture,
            prepare_ms: frame_work.cpu_prepare_ms,
            record_ms: frame_work.cpu_record_ms,
            submit_ms: None,
        });
        let resources = if let Some(mut resources) = reused {
            resources.images = images;
            resources.vertex = vertex;
            resources.culling = scene_culling;
            resources.lighting = frame_lighting;
            resources.shadows = frame_shadows;
            resources.environment = frame_environment;
            resources
        } else {
            FrameResources {
                key: resource_key,
                images,
                vertex,
                staging: new_staging,
                culling: scene_culling,
                lighting: frame_lighting,
                shadows: frame_shadows,
                environment: frame_environment,
            }
        };
        let ticket = if direct {
            self.next_ticket
                .checked_add(1)
                .ok_or(VulkanError::TicketExhausted)?
        } else {
            0
        };
        let async_queue = self.compute.as_ref().filter(|_| asynchronous_compute);
        let completion_timeline = async_queue
            .map(|queue| &queue.timeline)
            .or(self.timeline.as_ref());
        let completion = Completion::new(&self.context, completion_timeline, serial)?;
        let transfer = self.transfer.as_ref().filter(|_| split_upload);
        let compute_timeline = self.compute.as_ref().map(|queue| queue.timeline.clone());
        let previous_compute = self.slots[index].last_compute_serial;
        let staging_range = atlas_upload
            .as_ref()
            .and_then(|upload| upload.ring_range.clone());
        let transfer_command =
            transfer.map(|_| self.slots[index].pools.transfer.as_ref().unwrap().command);
        // Install ownership BEFORE submission. Any submit/completion failure
        // leaves this entire bundle pinned, including pools and upload buffers.
        self.slots[index].pending = Some(ProducerFlight {
            ticket,
            completion,
            serial,
            work: frame_work,
            window_output: direct.then(|| plan.output.clone()),
            resources,
            atlas,
            _upload: atlas_upload,
            materials: bound_materials.cloned(),
            _material_upload: material_upload,
            _skin_frame: skin_frame,
            _skin_pipeline: self.skin_pipeline.clone(),
            _scene_buffers: resident
                .as_ref()
                .map(|r| (r.buffers.clone(), self.gpu_scene.prior_buffers())),
            #[cfg(feature = "bench")]
            _meshlet_geometry: meshlets.map(|scene| scene.buffers.clone()),
            #[cfg(feature = "bench")]
            _meshlet_staging: meshlets.and_then(|scene| scene.staging.clone()),
            _transfer_timeline: transfer.map(|queue| queue.timeline.clone()),
            _graphics_timeline: self.timeline.clone(),
            compute_timeline: compute_timeline.clone(),
            needs_graphics_visibility: asynchronous_compute && direct,
            _pipelines: self.pipelines.values().cloned().collect(),
            _culling_pipelines: self.culling_pipelines.clone(),
            _light_pipeline: self.light_pipeline.clone(),
            _shadow_pipelines: self.shadow_pipelines.clone(),
            _temporal_resources: temporal_frame
                .as_ref()
                .map(|frame| (frame.state.images.clone(), frame.records.clone())),
            _exposure_buffers: exposure_meters
                .values()
                .map(|meter| meter.buffer.clone())
                .collect(),
            _context: self.context.clone(),
            size: [width, height],
            stats: RenderStats {
                objects,
                submitted_triangles: submitted,
                ..Default::default()
            },
            timings,
            cancelled: Arc::new(AtomicBool::new(false)),
            failure: None,
        });
        let submit_started = Instant::now();
        let flight = self.slots[index].pending.as_mut().unwrap();
        let result = if let (Some(queue), Some(command)) = (transfer, transfer_command) {
            queue
                .timeline
                .submit(queue.queue, command, serial, None)
                .inspect(|()| {
                    if let Some(trace) = self.trace {
                        eprintln!(
                            "Vulkan transfer submit renderer={trace} serial={serial} slot={index}"
                        );
                    }
                })
        } else {
            Ok(())
        }
        .and_then(|()| {
            let Some(timeline) = &self.timeline else {
                return flight.completion.submit(self.queue, graphics, None);
            };
            let transfer_wait = transfer.map(|queue| (queue.timeline.as_ref(), serial));
            // A reused slot may carry writes from its earlier compute batch.
            // The GPU wait pairs with that signal even after CPU completion.
            let reuse_wait = previous_compute
                .zip(compute_timeline.as_deref())
                .map(|(value, timeline)| (timeline, value));
            let waits: Vec<_> = transfer_wait.into_iter().chain(reuse_wait).collect();
            timeline.submit_waiting(self.queue, graphics, serial, &waits)?;
            if let Some(queue) = async_queue {
                flight
                    .completion
                    .submit(queue.queue, command, Some(timeline))?;
            }
            Ok(())
        });
        if let Err(error) = result {
            let error = VulkanError::ProducerUnconfirmed {
                operation: "producer submit",
                source: error,
            };
            flight.failure = Some(error.clone());
            self.producer_error = Some(error.clone());
            return Err(error);
        }
        // Material uploads and raster users are on the graphics queue.
        // An earlier flight keeps its immutable descriptor generation alive.
        frame_work.cpu_queue_submit_ms = submit_started.elapsed().as_secs_f64() * 1000.;
        flight.work = frame_work;
        if let Some(timings) = &mut flight.timings {
            timings.submit_ms = Some(frame_work.cpu_queue_submit_ms);
        }
        #[cfg(feature = "bench")]
        if let SceneInput::Meshlets(scene) = &mut input {
            scene.staging = None;
        }
        if let Some(resident) = resident {
            let SceneInput::Retained(source) = &mut input else {
                unreachable!()
            };
            self.gpu_scene.commit(resident, source);
        } else {
            if let SceneInput::Retained(source) = &mut input {
                // A compatibility draw leaves the resident buffers untouched.
                source.require_reconciliation();
            }
            self.materials = flight.materials.clone();
        }
        self.performance.mesh_upload_bytes +=
            (mesh_vertex_bytes + frame_work.mesh_index_write_bytes) as u64;
        self.performance.instance_upload_bytes += frame_work.instance_write_bytes as u64;
        self.performance.material_row_upload_bytes += frame_work.material_row_write_bytes as u64;
        self.serial = serial;
        self.exposure_meters = exposure_meters;
        self.temporal_history = temporal_frame.map(|frame| frame.state);
        self.slots[index].last_serial = serial;
        self.slots[index].last_compute_serial = asynchronous_compute.then_some(serial);
        if let Some(range) = staging_range {
            self.staging.cursor.commit(serial, range);
        }
        if let Some(trace) = self.trace {
            let pending = self
                .slots
                .iter()
                .filter(|slot| slot.pending.is_some())
                .count();
            eprintln!(
                "Vulkan frame submit renderer={trace} serial={serial} ticket={ticket} slot={index} previous={previous} pending={pending} timeline={}",
                self.timeline.is_some()
            );
        }
        let flight = self.slots[index].pending.as_mut().unwrap();
        self.last_frame_work = Some(frame_work);
        if direct {
            self.next_ticket = ticket;
            self.performance.gpu_submissions += 1;
            return Ok(None);
        }
        // Explicit CPU capture/readback is the only render call that waits.
        if let Some(trace) = self.trace {
            eprintln!(
                "Vulkan frame wait renderer={trace} reason=diagnostic serial={serial} latest={serial}"
            );
        }
        let wait_started = Instant::now();
        if let Err(error) = flight.completion.wait() {
            let error = VulkanError::ProducerUnconfirmed {
                operation: "diagnostic completion",
                source: error,
            };
            flight.failure = Some(error.clone());
            self.producer_error = Some(error.clone());
            return Err(error);
        }
        frame_work.cpu_wait_ms = wait_started.elapsed().as_secs_f64() * 1000.;
        let slot = &mut self.slots[index];
        let flight = slot.pending.take().unwrap();
        if let Some(culling) = &flight.resources.culling {
            frame_work.culling_stats = culling.completed()?;
        }
        self.last_frame_work = Some(frame_work);
        let staging = flight
            .resources
            .staging
            .as_ref()
            .expect("CPU readback allocation");
        let mut data = vec![0u8; staging.size as usize];
        // SAFETY: The flight has completed and made transfer writes visible. The host-visible
        // staging range is initialized and fits the separate output vector.
        unsafe {
            staging
                .memory
                .as_ref()
                .unwrap()
                .access(staging.size, |mapped| {
                    std::ptr::copy_nonoverlapping(mapped, data.as_mut_ptr(), data.len());
                })?;
        }
        self.performance.cpu_readback_bytes += staging.size;
        let mut stats = RenderStats {
            objects,
            submitted_triangles: submitted,
            ..Default::default()
        };
        let mut triangles = BTreeSet::new();
        let mut objects = BTreeSet::new();
        for plane in &readback {
            let bytes = &data[plane.offset..plane.end()];
            match plane.kind {
                1 => {
                    stats.shaded_pixels = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|v| f32::from_ne_bytes(**v) > 0.)
                        .count()
                }
                4 => {
                    stats.shaded_pixels = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|v| f32::from_ne_bytes(**v) < 1.)
                        .count()
                }
                2 | 3 => {
                    for pixel in bytes.as_chunks::<16>().0 {
                        let id = f32::from_ne_bytes(pixel[12..16].try_into().unwrap()) as u32;
                        if id > 0 {
                            if plane.kind == 2 {
                                objects.insert(id);
                            } else {
                                triangles.insert(id);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        stats.triangles = triangles.len();
        stats.rasterized_triangles = triangles.len();
        stats.visible_objects = objects.len();
        // Reuse the readback allocation as output instead of copying RGBA twice.
        data.truncate(width * height * 4);
        let frame = Frame {
            width,
            height,
            rgba: data,
            stats,
            gpu: None,
            timings: flight
                .timings
                .as_ref()
                .map(|timings| Box::new(timings.completed())),
        };
        slot.resources = Some(flight.resources);
        slot.atlas = flight.atlas;
        Ok(Some(frame))
    }
}
impl Drop for VulkanRenderer {
    fn drop(&mut self) {
        let bundle = ProducerRetirement {
            slots: std::mem::take(&mut self.slots),
            _pipelines: std::mem::take(&mut self.pipelines),
            _context: self.context.clone(),
        };
        self.window_frames.clear();
        if bundle.slots.iter().any(|slot| slot.pending.is_some()) {
            let trace = self.trace;
            let mut pinned = std::mem::ManuallyDrop::new(bundle);
            crate::retirement::retire(move || {
                let mut ready = true;
                let mut last_serial = 0;
                for flight in pinned.slots.iter().filter_map(|slot| slot.pending.as_ref()) {
                    if let Some(error) = &flight.failure {
                        return Poll::Ready(Err(error.clone()));
                    }
                    match flight.completion.ready() {
                        Ok(done) => ready &= done,
                        Err(source) => {
                            return Poll::Ready(Err(VulkanError::ProducerUnconfirmed {
                                operation: "producer retirement",
                                source,
                            }));
                        }
                    }
                    last_serial = last_serial.max(flight.serial);
                }
                if !ready {
                    return Poll::Pending;
                }
                if let Some(trace) = trace {
                    eprintln!("Vulkan retirement complete renderer={trace} serial={last_serial}");
                }
                // SAFETY: Every pending slot has confirmed completion, which
                // also covers that slot's semaphore waits and earlier batches.
                // Different slots can complete on independent queues.
                unsafe { std::mem::ManuallyDrop::drop(&mut pinned) };
                Poll::Ready(Ok(()))
            });
        }
    }
}
#[cfg(test)]
mod content_player_tests {
    use super::*;
    use crate::{RenderPath, default_graph, precompile_graph_at};
    use module_engine_core::{ObjectsWorld, WorldProvider};
    #[test]
    fn environment_radiance_reaches_materials_and_sky_in_both_graphs() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{EnvironmentSource, HdrPanorama, RenderEnvironment};
        let mut scene = ObjectsWorld::demo().snapshot();
        let environment = RenderEnvironment {
            source: EnvironmentSource::Panorama(Arc::new(HdrPanorama {
                width: 4,
                height: 2,
                pixels: [
                    [2., 0.07, 0.04],
                    [2., 0.07, 0.04],
                    [0.08, 0.3, 1.6],
                    [0.08, 0.3, 1.6],
                ]
                .repeat(2),
            })),
            intensity: 1.,
            rotation_degrees: 0.,
        };
        let mut renderer = VulkanRenderer::new().unwrap();
        renderer.set_detailed_stats(false);
        for route in [RenderPath::Forward, RenderPath::Deferred] {
            let graph = default_graph(route);
            let render = |renderer: &mut VulkanRenderer, scene: &SceneSnapshot| {
                renderer
                    .render(
                        scene,
                        Camera::default(),
                        128,
                        96,
                        &graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap()
                    .rgba
            };
            let legacy = render(&mut renderer, &scene);
            scene.environment = Some(environment.clone());
            let first = render(&mut renderer, &scene);
            assert!(renderer.last_frame_work().unwrap().environment_lighting);
            let center = (48 * 128 + 64) * 4;
            assert_ne!(&first[0..3], &legacy[0..3], "{route:?} sky");
            assert_ne!(
                &first[center..center + 3],
                &legacy[center..center + 3],
                "{route:?} material"
            );
            scene.environment.as_mut().unwrap().rotation_degrees = 180.;
            let rotated = render(&mut renderer, &scene);
            assert_ne!(&rotated[0..3], &first[0..3], "{route:?} rotation");
            scene.environment = None;
            assert_eq!(
                render(&mut renderer, &scene),
                legacy,
                "{route:?} stable compatibility"
            );
        }
    }

    #[test]
    fn clustered_punctual_lights_reach_both_stock_paths_and_exclude_other_cells() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            LightKind, Material, Mesh, RenderItem, SceneLight, identity_matrix,
        };

        let surface = RenderItem {
            id: 1,
            mesh: Mesh {
                vertices: vec![[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            },
            model: identity_matrix(),
            color: [255; 4],
            material: Material::default(),
        };
        let light = SceneLight {
            id: 2,
            kind: LightKind::Point,
            position: [0., 0., 2.],
            direction: [0., 0., -1.],
            color: [1., 0.01, 0.01],
            intensity: 12.,
            range: 4.,
            inner_angle_cos: 0.97,
            outer_angle_cos: 0.8,
            shadows: None,
        };
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 3.5,
            target: [0.; 3],
        };
        let mut results = Vec::<Vec<u8>>::new();
        for force_atlas in [true, false] {
            let mut renderer = VulkanRenderer::new().unwrap();
            if force_atlas {
                renderer.material_layout = None;
                renderer.capabilities.resident_scene = false;
            }
            for route in [RenderPath::Forward, RenderPath::Deferred] {
                let graph = default_graph(route);
                let mut pixel = |light| {
                    let frame = renderer
                        .render(
                            &SceneSnapshot {
                                items: vec![surface.clone()],
                                environment: None,
                                lights: vec![light],
                                time: 0.,
                            },
                            camera,
                            129,
                            97,
                            &graph,
                            &BTreeMap::new(),
                            &RenderOverrides::default(),
                        )
                        .unwrap();
                    let offset = (48 * 129 + 64) * 4;
                    assert_eq!(
                        renderer.last_frame_work().unwrap().clustered_local_lights,
                        usize::from(light.kind != LightKind::Directional)
                    );
                    frame.rgba[offset..offset + 3].to_vec()
                };
                let lit = pixel(light);
                let distant = pixel(SceneLight {
                    position: [60., 0., 2.],
                    ..light
                });
                assert!(
                    lit[0] > distant[0] + 12 && lit[0] > lit[1] + 12,
                    "{lit:?} {distant:?}"
                );
                let spot = pixel(SceneLight {
                    kind: LightKind::Spot,
                    ..light
                });
                let away = pixel(SceneLight {
                    kind: LightKind::Spot,
                    direction: [0., 0., 1.],
                    ..light
                });
                assert!(spot[0] > away[0] + 12, "{spot:?} {away:?}");
                let sun = pixel(SceneLight {
                    kind: LightKind::Directional,
                    intensity: 3.,
                    ..light
                });
                assert!(sun[0] > away[0] + 12, "{sun:?} {away:?}");
                if let Some(reference) = results.first() {
                    assert!(
                        lit.iter().zip(reference).all(|(a, &b)| a.abs_diff(b) <= 3),
                        "{lit:?} {reference:?}"
                    );
                }
                results.push(lit);

                let mut sloped = surface.clone();
                sloped.mesh.vertices[0][2] = 3.48;
                sloped.mesh.vertices[1][2] = 2.;
                sloped.mesh.vertices[2][2] = -2.;
                let mut lights: Vec<_> = (0..35)
                    .map(|id| SceneLight {
                        id: id + 10,
                        position: [30., 0., 0.],
                        ..light
                    })
                    .collect();
                lights[0].position = [-1., -1., 4.];
                lights[31].position = [0., 0.2, 3.];
                lights[32].position = [1.2, 0.4, 1.];
                lights[34].position = [-0.4, 0.5, 0.5];
                let scene = SceneSnapshot {
                    items: vec![sloped],
                    lights,
                    environment: None,
                    time: 0.,
                };
                let render = |renderer: &mut VulkanRenderer| {
                    renderer
                        .render(
                            &scene,
                            camera,
                            129,
                            97,
                            &graph,
                            &BTreeMap::new(),
                            &RenderOverrides::default(),
                        )
                        .unwrap()
                        .rgba
                };
                let clustered = render(&mut renderer);
                renderer.set_exhaustive_light_reference(true);
                assert_eq!(
                    render(&mut renderer),
                    clustered,
                    "{route:?}, atlas={force_atlas}"
                );
                renderer.set_exhaustive_light_reference(false);
            }
        }
    }

    #[test]
    fn skin_pool_tracks_pose_edits_in_culling_and_shadows() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            LightKind, LightShadows, Material, Mesh, RenderItem, SceneChange, SceneChangeKind,
            SceneLight, SceneUpdate, SkinGeometry, SkinInfluences, SkinPose, identity_matrix,
        };

        struct QuadSkin {
            bind: Mesh,
            weights: [SkinInfluences; 2],
        }
        impl SkinGeometry for QuadSkin {
            fn bind_mesh(&self) -> &Mesh {
                &self.bind
            }
            fn influences(&self) -> &[SkinInfluences] {
                &self.weights
            }
            fn deform_cpu(&self, palette: &[[[f32; 4]; 4]]) -> Result<Mesh, String> {
                let translation = (palette[0][0][3] + palette[1][0][3]) * 0.5;
                let mut mesh = self.bind.clone();
                for p in &mut mesh.vertices {
                    p[0] += translation;
                }
                Ok(mesh)
            }
        }

        let mut renderer = VulkanRenderer::new().unwrap();
        eprintln!("pose-parity adapter: {}", renderer.device_name());
        if !renderer.capabilities().shadowed_resident_scene
            || !renderer.capabilities().gpu_frustum_culling
        {
            eprintln!("GPU skinning test requires resident indexed shadows and frustum culling");
            return;
        }
        let quad = |radius: f32, z: f32| Mesh {
            vertices: vec![
                [-radius, -radius, z],
                [radius, -radius, z],
                [radius, radius, z],
                [-radius, radius, z],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            normals: vec![[0., 0., 1.]; 4],
            tangents: vec![[1., 0., 0., -1.]; 4],
            ..Mesh::default()
        };
        // Bind geometry is outside the view. A rest-pose bounds record would
        // reject the first two poses even though their triangles are visible.
        let mut bind = quad(0.45_f32, 1.5);
        for p in &mut bind.vertices {
            p[0] += 20.;
        }
        let geometry: Arc<dyn SkinGeometry> = Arc::new(QuadSkin {
            bind,
            weights: std::array::from_fn(|joint| SkinInfluences {
                joints: vec![[joint as u16; 4]; 4],
                weights: vec![[0.5, 0., 0., 0.]; 4],
            }),
        });
        let item = |id, mesh| RenderItem {
            id,
            mesh,
            model: identity_matrix(),
            color: [255; 4],
            material: Material::default(),
        };
        let receiver = item(1, quad(3., 0.));
        let light = SceneLight {
            id: 10,
            kind: LightKind::Directional,
            position: [-2., 0., 3.5],
            direction: [0.6, 0., -0.8],
            color: [1.; 3],
            intensity: 8.,
            range: 10.,
            inner_angle_cos: 0.866,
            outer_angle_cos: 0.7,
            shadows: Some(LightShadows { cache_static: true }),
        };
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 6.,
            target: [0.; 3],
        };
        let snapshot = |caster: RenderItem| SceneSnapshot {
            items: vec![receiver.clone(), caster],
            lights: vec![light],
            environment: None,
            time: 0.,
        };
        let overrides = RenderOverrides::default();
        let sources = BTreeMap::new();
        renderer.set_detailed_stats(true);
        renderer.set_culling_stats(true);
        let mut reference_renderer = VulkanRenderer::new().unwrap();
        reference_renderer.set_detailed_stats(true);
        reference_renderer.set_culling_stats(true);
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let graph = default_graph(path);
            let render = |renderer: &mut VulkanRenderer, scene: &mut ResidentScene| {
                renderer
                    .render_scene(
                        SceneInput::Retained(scene),
                        camera,
                        192,
                        144,
                        &graph,
                        &sources,
                        &overrides,
                    )
                    .unwrap()
                    .rgba
            };
            let mut gpu = ResidentScene::default();
            let mut cpu = ResidentScene::default();
            gpu.set_deformed_objects(&[2].into());
            cpu.set_deformed_objects(&[2].into());
            let mut previous = None;
            for (revision, x) in [-20., 0., -19.].into_iter().enumerate() {
                let revision = revision as u64;
                let palette = std::array::from_fn::<_, 2, _>(|i| {
                    let mut matrix = identity_matrix();
                    matrix[0][3] = x + if i == 0 { -0.25 } else { 0.25 };
                    matrix
                });
                let caster = item(
                    2,
                    Mesh {
                        skin_pose: Some(SkinPose {
                            geometry: geometry.clone(),
                            palette: Arc::from(palette),
                            extent: 44.,
                        }),
                        ..Mesh::default()
                    },
                );
                let mut cpu_caster = caster.clone();
                cpu_caster.mesh.resolve_skin().unwrap();
                let update = |scene: &mut ResidentScene, item: RenderItem| {
                    if revision == 0 {
                        scene.apply(SceneUpdate::Reset {
                            revision,
                            snapshot: snapshot(item),
                        })
                    } else {
                        scene.apply(SceneUpdate::Delta {
                            base: revision - 1,
                            revision,
                            time: revision as f32,
                            lights: &[light],
                            environment: None,
                            changes: &[SceneChange {
                                id: 2,
                                kind: SceneChangeKind::Edited {
                                    moved: false,
                                    material_changed: false,
                                    mesh_changed: true,
                                },
                                items: std::slice::from_ref(&item),
                            }],
                        })
                    }
                    .unwrap();
                };
                update(&mut gpu, caster);
                update(&mut cpu, cpu_caster);
                let reference = render(&mut reference_renderer, &mut cpu);
                let candidates = reference_renderer
                    .last_frame_work()
                    .unwrap()
                    .culling_stats
                    .unwrap()
                    .frustum_candidates;
                let actual = render(&mut renderer, &mut gpu);
                let work = renderer.last_frame_work().unwrap();
                assert_eq!(work.skinned_vertices, 4);
                assert_eq!(work.shadow_views_redrawn, 4);
                if revision != 0 {
                    assert_eq!(work.mesh_index_write_bytes, 0);
                    assert_eq!(work.shadow_vertex_write_bytes, 0);
                }
                assert_eq!(work.culling_stats.unwrap().frustum_candidates, candidates);
                assert_eq!(candidates, if revision == 1 { 1 } else { 2 });
                assert_eq!(actual, reference, "{path:?}, pose {revision}");
                assert_ne!(previous, Some(actual.clone()));
                previous = Some(actual.clone());
                assert_eq!(render(&mut renderer, &mut gpu), actual);
                assert_eq!(renderer.last_frame_work().unwrap().skinned_vertices, 0);
                assert_eq!(renderer.last_frame_work().unwrap().shadow_views_redrawn, 0);
            }
            renderer.capabilities.resident_scene = false;
            assert_eq!(
                render(&mut renderer, &mut gpu),
                previous.unwrap(),
                "CPU fallback"
            );
            assert_eq!(renderer.last_frame_work().unwrap().skinned_vertices, 0);
            renderer.capabilities.resident_scene = true;
        }
        eprintln!("skin pool parity passed");
    }

    #[test]
    fn shadow_atlas_projects_all_light_types_and_reuses_unchanged_tiles() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            AlphaMode, LightKind, LightShadows, Material, Mesh, MetallicRoughness, RenderItem,
            SceneLight, SceneUpdate, identity_matrix,
        };
        let quad = |id, x: f32, y: f32, z: f32, radius: f32| RenderItem {
            id,
            mesh: Mesh {
                vertices: vec![
                    [x - radius, y - radius, z],
                    [x + radius, y - radius, z],
                    [x + radius, y + radius, z],
                    [x - radius, y + radius, z],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
                ..Default::default()
            },
            model: identity_matrix(),
            color: [255; 4],
            material: Material::default(),
        };
        let receiver = quad(1, 0., 0., 0., 3.);
        let caster = quad(2, 0., 0., 1.5, 0.45);
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 6.,
            target: [0.; 3],
        };
        let light = SceneLight {
            id: 10,
            kind: LightKind::Directional,
            position: [-2., 0., 3.5],
            direction: [0.6, 0., -0.8],
            color: [1.; 3],
            intensity: 8.,
            range: 10.,
            inner_angle_cos: 0.866,
            outer_angle_cos: 0.7,
            shadows: None,
        };
        let mut renderer = VulkanRenderer::new().unwrap();
        renderer.set_detailed_stats(false);
        for route in [RenderPath::Forward, RenderPath::Deferred] {
            let graph = default_graph(route);
            let render = |renderer: &mut VulkanRenderer, resident: &mut ResidentScene| {
                renderer
                    .render_scene(
                        SceneInput::Retained(resident),
                        camera,
                        192,
                        144,
                        &graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap()
                    .rgba
            };
            for (kind, views) in [
                (LightKind::Directional, 4),
                (LightKind::Point, 6),
                (LightKind::Spot, 1),
            ] {
                let mut resident = ResidentScene::default();
                let unshadowed = SceneLight { kind, ..light };
                resident
                    .apply(SceneUpdate::Reset {
                        revision: 0,
                        snapshot: SceneSnapshot {
                            items: vec![receiver.clone(), caster.clone()],
                            environment: None,
                            lights: vec![unshadowed],
                            time: 0.,
                        },
                    })
                    .unwrap();
                let baseline = render(&mut renderer, &mut resident);
                let shadowed = SceneLight {
                    shadows: Some(LightShadows { cache_static: true }),
                    ..unshadowed
                };
                resident
                    .apply(SceneUpdate::Delta {
                        base: 0,
                        revision: 1,
                        time: 0.,
                        environment: None,
                        lights: &[shadowed],
                        changes: &[],
                    })
                    .unwrap();
                let shadow_image = render(&mut renderer, &mut resident);
                let work = renderer.last_frame_work().unwrap();
                assert_eq!(work.shadow_views, views);
                assert_eq!(work.shadow_views_redrawn, views);
                let dimmed = shadow_image
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(baseline.as_chunks::<4>().0)
                    .filter(|(lit, plain)| lit[0].saturating_add(5) < plain[0])
                    .count();
                assert!(dimmed > 18, "{route:?} {kind:?}: {dimmed} dimmed pixels");
                assert_eq!(render(&mut renderer, &mut resident), shadow_image);
                assert_eq!(renderer.last_frame_work().unwrap().shadow_views_redrawn, 0);
                let moved = SceneLight {
                    direction: [-0.6, 0., -0.8],
                    position: [2., 0., 3.5],
                    ..shadowed
                };
                resident
                    .apply(SceneUpdate::Delta {
                        base: 1,
                        revision: 2,
                        time: 0.,
                        environment: None,
                        lights: &[moved],
                        changes: &[],
                    })
                    .unwrap();
                assert_ne!(render(&mut renderer, &mut resident), shadow_image);
                assert_eq!(
                    renderer.last_frame_work().unwrap().shadow_views_redrawn,
                    views
                );
            }
            let mut resident = ResidentScene::default();
            resident.set_deformed_objects(&[caster.id].into());
            let shadowed = SceneLight {
                shadows: Some(LightShadows { cache_static: true }),
                ..light
            };
            let mut posed = caster.clone();
            let mut scene = SceneSnapshot {
                items: vec![receiver.clone(), posed.clone()],
                environment: None,
                lights: vec![shadowed],
                time: 0.,
            };
            resident
                .apply(SceneUpdate::Reset {
                    revision: 0,
                    snapshot: scene.clone(),
                })
                .unwrap();
            let initial = render(&mut renderer, &mut resident);
            for point in &mut posed.mesh.vertices {
                point[0] += 0.8;
            }
            resident
                .apply(SceneUpdate::Delta {
                    base: 0,
                    revision: 1,
                    time: 1.,
                    environment: None,
                    lights: &[shadowed],
                    changes: &[module_engine_core::SceneChange {
                        id: posed.id,
                        kind: module_engine_core::SceneChangeKind::Edited {
                            moved: false,
                            material_changed: false,
                            mesh_changed: true,
                        },
                        items: std::slice::from_ref(&posed),
                    }],
                })
                .unwrap();
            let changed = render(&mut renderer, &mut resident);
            assert_ne!(changed, initial);
            assert_eq!(renderer.last_frame_work().unwrap().shadow_views_redrawn, 4);
            assert_eq!(
                renderer
                    .last_frame_work()
                    .unwrap()
                    .shadow_vertex_write_bytes,
                72
            );
            scene.items[1] = posed;
            let mut fresh = ResidentScene::default();
            fresh
                .apply(SceneUpdate::Reset {
                    revision: 1,
                    snapshot: scene.clone(),
                })
                .unwrap();
            assert_eq!(changed, render(&mut renderer, &mut fresh));

            // Two edits before this slot renders again: a moved static receiver and a
            // new pose must both reach their original ranges.
            for (i, item) in scene.items.iter_mut().enumerate() {
                item.model[0][3] += 0.3;
                fresh
                    .apply(SceneUpdate::Delta {
                        base: 1 + i as u64,
                        revision: 2 + i as u64,
                        time: 2.,
                        environment: None,
                        lights: &[shadowed],
                        changes: &[module_engine_core::SceneChange {
                            id: item.id,
                            kind: module_engine_core::SceneChangeKind::Edited {
                                moved: true,
                                mesh_changed: false,
                                material_changed: false,
                            },
                            items: std::slice::from_ref(item),
                        }],
                    })
                    .unwrap();
            }
            let moved_both = render(&mut renderer, &mut fresh);
            assert_ne!(moved_both, changed);
            assert_eq!(
                renderer
                    .last_frame_work()
                    .unwrap()
                    .shadow_vertex_write_bytes,
                144
            );
            let mut rebuilt = ResidentScene::default();
            rebuilt
                .apply(SceneUpdate::Reset {
                    revision: 3,
                    snapshot: scene.clone(),
                })
                .unwrap();
            assert_eq!(moved_both, render(&mut renderer, &mut rebuilt));

            // A topology change that shifts the following range requires repacking.
            scene.items[0].mesh.triangles.pop();
            rebuilt
                .apply(SceneUpdate::Delta {
                    base: 3,
                    revision: 4,
                    time: 3.,
                    environment: None,
                    lights: &[shadowed],
                    changes: &[module_engine_core::SceneChange {
                        id: scene.items[0].id,
                        kind: module_engine_core::SceneChangeKind::Edited {
                            moved: false,
                            mesh_changed: true,
                            material_changed: false,
                        },
                        items: &scene.items[..1],
                    }],
                })
                .unwrap();
            let resized = render(&mut renderer, &mut rebuilt);
            assert_eq!(
                renderer
                    .last_frame_work()
                    .unwrap()
                    .shadow_vertex_write_bytes,
                108
            );
            let mut reference = ResidentScene::default();
            reference
                .apply(SceneUpdate::Reset {
                    revision: 4,
                    snapshot: scene,
                })
                .unwrap();
            assert_eq!(resized, render(&mut renderer, &mut reference));

            let mut resident = ResidentScene::default();
            let mut cutout = caster.clone();
            cutout.material.pbr = Some(MetallicRoughness {
                alpha_mode: AlphaMode::Mask,
                ..Default::default()
            });
            cutout.material.base_color_texture = Some(Arc::new(module_engine_core::TextureImage {
                width: 1,
                height: 1,
                rgba8: vec![255, 255, 255, 0],
                blocks: None,
            }));
            resident
                .apply(SceneUpdate::Reset {
                    revision: 0,
                    snapshot: SceneSnapshot {
                        items: vec![receiver.clone(), cutout],
                        environment: None,
                        lights: vec![light],
                        time: 0.,
                    },
                })
                .unwrap();
            let baseline = render(&mut renderer, &mut resident);
            resident
                .apply(SceneUpdate::Delta {
                    base: 0,
                    revision: 1,
                    time: 0.,
                    environment: None,
                    lights: &[SceneLight {
                        shadows: Some(LightShadows { cache_static: true }),
                        ..light
                    }],
                    changes: &[],
                })
                .unwrap();
            let shadow = render(&mut renderer, &mut resident);
            let false_shadow = shadow
                .as_chunks::<4>()
                .0
                .iter()
                .zip(baseline.as_chunks::<4>().0)
                .filter(|(lit, plain)| lit[0].saturating_add(5) < plain[0])
                .count();
            assert_eq!(false_shadow, 0, "{route:?}");

            // The new texture needs a fresh mask atlas, then a transform-only edit
            // can patch just the masked stream after the receiver's opaque vertices.
            let lights = [SceneLight {
                shadows: Some(LightShadows { cache_static: true }),
                ..light
            }];
            let mut mask = resident.snapshot().unwrap().items[1].clone();
            Arc::make_mut(mask.material.base_color_texture.as_mut().unwrap()).rgba8[3] = 255;
            for revision in [2, 3] {
                if revision == 3 {
                    mask.model[0][3] += 0.8;
                }
                resident
                    .apply(SceneUpdate::Delta {
                        base: revision - 1,
                        revision,
                        time: 0.,
                        environment: None,
                        lights: &lights,
                        changes: &[module_engine_core::SceneChange {
                            id: mask.id,
                            kind: module_engine_core::SceneChangeKind::Edited {
                                moved: revision == 3,
                                mesh_changed: false,
                                material_changed: revision == 2,
                            },
                            items: std::slice::from_ref(&mask),
                        }],
                    })
                    .unwrap();
                let image = render(&mut renderer, &mut resident);
                assert_eq!(
                    renderer
                        .last_frame_work()
                        .unwrap()
                        .shadow_vertex_write_bytes,
                    if revision == 2 { 336 } else { 264 }
                );
                assert_ne!(image, shadow);
                if revision == 3 {
                    let mut reference = ResidentScene::default();
                    reference
                        .apply(SceneUpdate::Reset {
                            revision,
                            snapshot: resident.snapshot().unwrap().clone(),
                        })
                        .unwrap();
                    assert_eq!(image, render(&mut renderer, &mut reference));
                }
            }
        }
    }

    #[test]
    fn masked_and_blended_surfaces_respect_alpha_order_and_opaque_depth() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            AlphaMode, Material, Mesh, MetallicRoughness, RenderItem, TextureImage, identity_matrix,
        };

        let item = |id, z, emissive, alpha_mode, alpha| RenderItem {
            id,
            mesh: Mesh {
                vertices: vec![[-1., -1., z], [1., -1., z], [1., 1., z], [-1., 1., z]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
                ..Mesh::default()
            },
            model: identity_matrix(),
            color: [255; 4],
            material: Material {
                base_color: [0., 0., 0., 1.],
                base_color_texture: Some(Arc::new(TextureImage {
                    width: 1,
                    height: 1,
                    rgba8: vec![255, 255, 255, alpha],
                    blocks: None,
                })),
                pbr: Some(MetallicRoughness {
                    emissive,
                    alpha_mode,
                    double_sided: true,
                    ..Default::default()
                }),
            },
        };
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 3.,
            target: [0.; 3],
        };
        let mut atlas = VulkanRenderer::new().unwrap();
        atlas.material_layout = None;
        atlas.capabilities.resident_scene = false;
        let mut indexed = VulkanRenderer::new().unwrap();
        let focused_pixel =
            |renderer: &mut VulkanRenderer, graph: &Graph, items: Vec<RenderItem>| {
                let frame = renderer
                    .render(
                        &SceneSnapshot {
                            environment: None,
                            lights: Vec::new(),
                            items,
                            time: 0.,
                        },
                        camera,
                        64,
                        64,
                        graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap();
                let start = (32 * 64 + 32) * 4;
                [
                    frame.rgba[start],
                    frame.rgba[start + 1],
                    frame.rgba[start + 2],
                ]
            };
        for renderer in [&mut atlas, &mut indexed] {
            for path in [RenderPath::Forward, RenderPath::Deferred] {
                let graph = default_graph(path);
                let background = focused_pixel(renderer, &graph, vec![]);
                let red = [0.6, 0., 0.];
                let green = [0., 0.6, 0.];
                let reject = focused_pixel(
                    renderer,
                    &graph,
                    vec![item(1, 0., red, AlphaMode::Mask, 63)],
                );
                let accept = focused_pixel(
                    renderer,
                    &graph,
                    vec![item(1, 0., red, AlphaMode::Mask, 255)],
                );
                let blended = focused_pixel(
                    renderer,
                    &graph,
                    vec![item(1, 0., red, AlphaMode::Blend, 90)],
                );
                assert_eq!(reject, background, "{path:?}");
                assert!(
                    background[0] < blended[0] && blended[0] < accept[0],
                    "{path:?}: {background:?} {blended:?} {accept:?}"
                );

                let near = item(2, 0.5, red, AlphaMode::Blend, 200);
                let far = item(3, -0.5, green, AlphaMode::Blend, 200);
                let sorted = focused_pixel(renderer, &graph, vec![near.clone(), far.clone()]);
                assert_eq!(
                    sorted,
                    focused_pixel(renderer, &graph, vec![far.clone(), near])
                );
                assert!(
                    sorted[0] > sorted[1],
                    "near red is composited last: {sorted:?}"
                );

                let opaque = item(4, 0., red, AlphaMode::Opaque, 40);
                let hidden = focused_pixel(renderer, &graph, vec![far, opaque.clone()]);
                assert_eq!(hidden, focused_pixel(renderer, &graph, vec![opaque]));

                if renderer.capabilities().resident_scene {
                    let mut scene = ResidentScene::default();
                    // Removing the first ID leaves a hole before both material slots.
                    // The stream must still sort by depth with stable ties.
                    for (revision, far_z) in [Some(-0.5), Some(-0.5), Some(0.5), None]
                        .into_iter()
                        .enumerate()
                    {
                        let mut items = vec![
                            item(2, 0.5, red, AlphaMode::Blend, 200),
                            item(3, far_z.unwrap_or(-0.5), green, AlphaMode::Blend, 200),
                        ];
                        if revision == 0 {
                            items.insert(0, item(1, -1., green, AlphaMode::Mask, 63));
                        }
                        if far_z.is_none() {
                            items.push(item(4, 0., red, AlphaMode::Opaque, 40));
                        }
                        let expected = focused_pixel(renderer, &graph, items.clone());
                        scene
                            .apply(module_engine_core::SceneUpdate::Reset {
                                revision: revision as u64,
                                snapshot: SceneSnapshot {
                                    items,
                                    ..Default::default()
                                },
                            })
                            .unwrap();
                        for _ in 0..2 {
                            let frame = renderer
                                .render_scene(
                                    SceneInput::Retained(&mut scene),
                                    camera,
                                    64,
                                    64,
                                    &graph,
                                    &BTreeMap::new(),
                                    &RenderOverrides::default(),
                                )
                                .unwrap();
                            let start = (32 * 64 + 32) * 4;
                            assert!(renderer.last_frame_work().unwrap().resident_scene);
                            assert_eq!(
                                frame.rgba[start..start + 3],
                                expected,
                                "{path:?} {revision}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn camera_exposure_stops_and_curves_reach_both_stock_render_paths() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut scene = ObjectsWorld::demo().snapshot();
        for item in &mut scene.items {
            item.material.pbr = Some(module_engine_core::MetallicRoughness {
                emissive: [18., 7., 2.],
                ..Default::default()
            });
        }
        let mut renderer = VulkanRenderer::new().unwrap();
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut graph = default_graph(path);
            let tonemap = graph
                .nodes
                .iter_mut()
                .find(|node| node.id == "tonemap")
                .unwrap();
            tonemap.module = crate::graph::CAMERA_TONEMAP.into();
            tonemap.params = serde_json::json!({});
            let mut render = |config: &[(&str, f64)]| {
                renderer.render(
                    &scene,
                    Camera::default(),
                    64,
                    64,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides {
                        parameters: BTreeMap::from([(
                            "tonemap".into(),
                            config
                                .iter()
                                .map(|&(name, value)| (name.to_owned(), serde_json::json!(value)))
                                .collect(),
                        )]),
                        ..Default::default()
                    },
                )
            };
            let base = render(&[]).unwrap();
            let brighter = render(&[("compensation_ev", 1.)]).unwrap();
            let longer = render(&[("shutter_seconds", 1. / 30.)]).unwrap();
            assert_ne!(base.rgba, brighter.rgba, "{path:?}: exposure has no effect");
            assert!(
                brighter
                    .rgba
                    .iter()
                    .zip(&longer.rgba)
                    .all(|(&x, &y)| x.abs_diff(y) <= 1)
            );
            assert_ne!(base.rgba, render(&[("tone_curve", 1.)]).unwrap().rgba);
            assert!(render(&[("f_number", 0.)]).is_err());
        }
    }

    #[test]
    fn hdr_bloom_adds_a_halo_and_zero_intensity_preserves_the_frame() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{make_edge, make_node};
        let mut scene = ObjectsWorld::demo().snapshot();
        scene.items.truncate(1);
        scene.items[0].material.pbr = Some(module_engine_core::MetallicRoughness {
            emissive: [12., 3., 1.],
            ..Default::default()
        });
        let mut baseline = default_graph(RenderPath::Forward);
        baseline
            .nodes
            .iter_mut()
            .find(|node| node.id == "tonemap")
            .unwrap()
            .params["exposure"] = serde_json::json!(0.1);
        let mut bloom = baseline.clone();
        bloom.nodes.push(make_node(
            "bloom",
            crate::graph::BLOOM,
            "Bloom",
            [810., 90.],
            serde_json::json!({}),
        ));
        bloom
            .edges
            .retain(|edge| edge.from_node != "ao" || edge.to_node != "tonemap");
        bloom.edges.extend([
            make_edge("ao", "color", "bloom", "color"),
            make_edge("bloom", "color", "tonemap", "color"),
        ]);
        let mut renderer = VulkanRenderer::new().unwrap();
        let mut render = |graph, intensity| {
            let mut overrides = RenderOverrides {
                enabled: BTreeMap::from([("aa".into(), false)]),
                ..Default::default()
            };
            if let Some(intensity) = intensity {
                overrides.parameters.insert(
                    "bloom".into(),
                    BTreeMap::from([("intensity".into(), serde_json::json!(intensity))]),
                );
            }
            renderer
                .render(
                    &scene,
                    Camera::default(),
                    80,
                    80,
                    graph,
                    &BTreeMap::new(),
                    &overrides,
                )
                .unwrap()
        };
        let before = render(&baseline, None::<f32>);
        let off = render(&bloom, Some(0.));
        let after = render(&bloom, Some(1.));
        assert_eq!(before.rgba, off.rgba);
        let before_pixels = before.rgba.as_chunks::<4>().0;
        let after_pixels = after.rgba.as_chunks::<4>().0;
        let background = &before_pixels[0];
        assert!(
            before_pixels
                .iter()
                .zip(after_pixels)
                .any(|(original, bloomed)| {
                    original == background
                        && bloomed[0] > original[0]
                        && bloomed[0].saturating_sub(original[0])
                            > bloomed[1].saturating_sub(original[1])
                }),
            "bloom did not extend beyond the reddish emissive mesh"
        );
    }

    #[test]
    fn automatic_exposure_adapts_between_submitted_frames_and_resets_on_time_rewind() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{make_edge, make_node};
        let mut graph = default_graph(RenderPath::Forward);
        graph.nodes.extend([
            make_node(
                "known-hdr",
                "gpu.custom",
                "Known HDR",
                [780., 90.],
                serde_json::json!({
                    "source_id":"test.hdr", "manifest":crate::custom_compute_manifest(), "gain":0.5,
                }),
            ),
            make_node(
                "meter",
                crate::graph::AUTO_EXPOSURE,
                "Meter",
                [850., 90.],
                serde_json::json!({
                    "target_luminance":0.5, "adaptation_half_life":0.1,
                }),
            ),
        ]);
        graph
            .edges
            .retain(|edge| edge.from_node != "ao" || edge.to_node != "tonemap");
        graph.edges.extend([
            make_edge("ao", "color", "known-hdr", "color"),
            make_edge("known-hdr", "color", "meter", "color"),
            make_edge("meter", "color", "tonemap", "color"),
        ]);
        let source = r#"
struct Config { float4 camera[4]; float4 values[4]; };
[[vk::push_constant]] ConstantBuffer<Config> config;
[[vk::binding(1,0),vk::image_format("rgba32f")]] RWTexture2D<float4> outputColor;
[numthreads(8,8,1)] void main(uint3 pixel:SV_DispatchThreadID) {
    outputColor[pixel.xy] = float4(config.values[0].xxx, 1.0);
}
"#;
        let sources = BTreeMap::from([("test.hdr".into(), source.into())]);
        let mut renderer = VulkanRenderer::new().unwrap();
        let mut render = |time, luminance, auto_enabled, max_ev| {
            renderer
                .render(
                    &SceneSnapshot {
                        time,
                        ..Default::default()
                    },
                    Camera::default(),
                    16,
                    16,
                    &graph,
                    &sources,
                    &RenderOverrides {
                        parameters: BTreeMap::from([
                            (
                                "known-hdr".into(),
                                BTreeMap::from([("gain".into(), serde_json::json!(luminance))]),
                            ),
                            (
                                "meter".into(),
                                BTreeMap::from([(
                                    "max_compensation_ev".into(),
                                    serde_json::json!(max_ev),
                                )]),
                            ),
                        ]),
                        enabled: BTreeMap::from([("meter".into(), auto_enabled)]),
                        ..Default::default()
                    },
                )
                .unwrap()
                .rgba[0]
        };
        let original = render(0., 0.5, true, 12.);
        let first_bright = render(1. / 60., 32., true, 12.);
        let mut converged = first_bright;
        for frame in 1..=14 {
            converged = render(1. / 60. + frame as f32 * 0.1, 32., true, 12.);
        }
        assert!(
            first_bright > original + 15,
            "the lighting step was not visible"
        );
        assert!(
            original.abs_diff(converged) <= 1,
            "meter failed to converge to the same gray"
        );
        let reset = render(0., 32., true, 12.);
        assert!(
            original.abs_diff(reset) <= 1,
            "the reset retained the wrong meter state"
        );
        let clamped = render(1. / 60., 32., true, 0.);
        let disabled = render(0.25, 32., false, 12.);
        assert!(disabled > reset + 15);
        assert_eq!(
            clamped, disabled,
            "a new zero limit must apply on its first frame"
        );
    }

    #[test]
    fn temporal_resolve_blends_in_motion_recovers_on_cuts_and_keeps_fxaa_available() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut scene = ObjectsWorld::demo().snapshot();
        scene.items.truncate(1);
        scene.items[0].material.pbr = Some(module_engine_core::MetallicRoughness {
            emissive: [0.8, 0.2, 0.08],
            ..Default::default()
        });
        let mut temporal = VulkanRenderer::new().unwrap();
        let mut no_history = VulkanRenderer::new().unwrap();
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut scene = scene.clone();
            let graph = crate::temporal_graph(path);
            let draw = |renderer: &mut VulkanRenderer,
                        scene: &SceneSnapshot,
                        camera,
                        graph: &Graph,
                        overrides: &RenderOverrides| {
                renderer
                    .render(scene, camera, 65, 63, graph, &BTreeMap::new(), overrides)
                    .unwrap()
                    .rgba
            };
            let off = RenderOverrides {
                enabled: BTreeMap::from([("taa".into(), false)]),
                ..Default::default()
            };
            let fxaa = RenderOverrides {
                enabled: BTreeMap::from([("taa".into(), false), ("aa".into(), true)]),
                ..Default::default()
            };
            let no_weight = RenderOverrides {
                parameters: BTreeMap::from([(
                    "taa".into(),
                    BTreeMap::from([("history_weight".into(), serde_json::json!(0.))]),
                )]),
                ..Default::default()
            };
            let current = RenderOverrides::default();
            let camera = Camera::default();
            assert_eq!(
                draw(&mut temporal, &scene, camera, &graph, &fxaa),
                draw(
                    &mut no_history,
                    &scene,
                    camera,
                    &default_graph(path),
                    &current
                )
            );
            assert_eq!(
                draw(&mut temporal, &scene, camera, &graph, &current),
                draw(&mut no_history, &scene, camera, &graph, &off)
            );
            draw(&mut no_history, &scene, camera, &graph, &no_weight);
            let mut different_in_motion = false;
            for frame in 1..=10 {
                scene.time = frame as f32 / 60.;
                scene.items[0].model[0][3] += 0.02;
                let camera = Camera {
                    yaw: camera.yaw + frame as f32 * 0.009,
                    ..camera
                };
                let accumulated = draw(&mut temporal, &scene, camera, &graph, &current);
                let sample = draw(&mut no_history, &scene, camera, &graph, &no_weight);
                different_in_motion |= accumulated != sample;
            }
            assert!(
                different_in_motion,
                "{path:?}: previous color was never used in motion"
            );
            let cut = Camera {
                yaw: camera.yaw + 2.,
                ..camera
            };
            assert_eq!(
                draw(&mut temporal, &scene, cut, &graph, &current),
                draw(&mut no_history, &scene, cut, &graph, &off)
            );
        }
    }

    #[test]
    fn actual_imported_uv_texture_changes_forward_and_deferred_gpu_pixels_and_cache_is_reused() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut content = module_engine_content::ContentLibrary::new(&root).unwrap();
        let mut scene = ObjectsWorld::demo().snapshot();
        scene.items[0].color = [255; 4];
        content
            .enrich_snapshot(
                &mut scene,
                &BTreeMap::from([(1, "assets/models/demo_crystal.glb".into())]),
            )
            .unwrap();
        let mut renderer = VulkanRenderer::new_at(root).unwrap();
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let graph = default_graph(path);
            let textured = renderer
                .render(
                    &scene,
                    Camera::default(),
                    160,
                    120,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap();
            let repeat = renderer
                .render(
                    &scene,
                    Camera::default(),
                    160,
                    120,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert_eq!(textured.rgba, repeat.rgba);
            assert!(textured.stats.shaded_pixels > 100);
            if renderer.capabilities().resident_scene {
                let mut retained = ResidentScene::default();
                retained
                    .apply(module_engine_core::SceneUpdate::Reset {
                        revision: 0,
                        snapshot: scene.clone(),
                    })
                    .unwrap();
                let resident = renderer
                    .render_scene(
                        SceneInput::Retained(&mut retained),
                        Camera::default(),
                        160,
                        120,
                        &graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap();
                assert!(renderer.last_frame_work().unwrap().resident_scene);
                assert_eq!(textured.rgba, resident.rgba, "{path:?}");
                assert_eq!(textured.stats, resident.stats);
            }

            if let Some(transfer) = renderer.transfer.take() {
                renderer.slots[0].atlas = None;
                let graphics_upload = renderer
                    .render(
                        &scene,
                        Camera::default(),
                        160,
                        120,
                        &graph,
                        &BTreeMap::new(),
                        &RenderOverrides::default(),
                    )
                    .unwrap();
                assert_eq!(textured.rgba, graphics_upload.rgba);
                renderer.transfer = Some(transfer);
            }
            let mut plain = scene.clone();
            plain.items[0].material.base_color_texture = None;
            let untextured = renderer
                .render(
                    &plain,
                    Camera::default(),
                    160,
                    120,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert!(
                textured
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(untextured.rgba.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count()
                    > 100,
                "Material UV/image must affect actual GPU output"
            );
        }
    }
    #[test]
    fn retained_alpha_transition_matches_the_snapshot() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            AlphaMode, LightKind, LightShadows, Material, Mesh, MetallicRoughness, RenderItem,
            SceneChange, SceneChangeKind, SceneLight, SceneUpdate, identity_matrix,
        };
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut renderer = VulkanRenderer::new_at(root.clone()).unwrap();
        if !renderer.capabilities().resident_scene {
            eprintln!("Adapter does not support resident geometry");
            return;
        }
        let mut reference = VulkanRenderer::new_at(root).unwrap();
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 3.,
            target: [0.; 3],
        };
        let controls = RenderOverrides::default();
        let sources = BTreeMap::new();
        let quad = |id, x, y, z, radius: f32, emissive, alpha_mode, alpha| {
            let mut model = identity_matrix();
            model[0][3] = x;
            model[1][3] = y;
            model[2][3] = z;
            RenderItem {
                id,
                mesh: Mesh {
                    vertices: vec![
                        [-radius, -radius, 0.],
                        [radius, -radius, 0.],
                        [radius, radius, 0.],
                        [-radius, radius, 0.],
                    ],
                    triangles: vec![[0, 1, 2], [0, 2, 3]],
                    ..Mesh::default()
                },
                model,
                color: [255; 4],
                material: Material {
                    base_color: [0., 0., 0., alpha],
                    pbr: Some(MetallicRoughness {
                        emissive,
                        alpha_mode,
                        double_sided: true,
                        ..Default::default()
                    }),
                    ..Material::default()
                },
            }
        };
        // One changing pane over 384 fixed tiles. Compare complete output with
        // the snapshot path on each edit and each subsequent unchanged frame.
        let tiles: Vec<_> = (0..384)
            .map(|i| {
                quad(
                    i + 1,
                    ((i % 24) as f32 - 11.5) * 0.125,
                    ((i / 24) as f32 - 7.5) * 0.125,
                    0.,
                    0.06,
                    [0., 0.3, 0.],
                    AlphaMode::Opaque,
                    1.,
                )
            })
            .collect();
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let graph = default_graph(path);
            let mut scene = ResidentScene::default();
            let mut frames = Vec::new();
            for (revision, mode) in [
                AlphaMode::Opaque,
                AlphaMode::Mask,
                AlphaMode::Blend,
                AlphaMode::Opaque,
            ]
            .into_iter()
            .enumerate()
            {
                let pane = quad(385, 0., 0., 0.5, 0.55, [0.7, 0., 0.], mode, 0.35);
                let revision = revision as u64;
                if revision == 0 {
                    let mut items = tiles.clone();
                    items.push(pane);
                    scene
                        .apply(SceneUpdate::Reset {
                            revision,
                            snapshot: SceneSnapshot {
                                items,
                                time: 0.,
                                lights: vec![],
                                environment: None,
                            },
                        })
                        .unwrap();
                } else {
                    scene
                        .apply(SceneUpdate::Delta {
                            base: revision - 1,
                            revision,
                            time: 0.,
                            lights: &[],
                            environment: None,
                            changes: &[SceneChange {
                                id: 385,
                                kind: SceneChangeKind::Edited {
                                    moved: false,
                                    material_changed: true,
                                    mesh_changed: false,
                                },
                                items: std::slice::from_ref(&pane),
                            }],
                        })
                        .unwrap();
                }
                let expected = reference
                    .render(
                        scene.snapshot().unwrap(),
                        camera,
                        192,
                        128,
                        &graph,
                        &sources,
                        &controls,
                    )
                    .unwrap();
                for repeat in 0..2 {
                    let actual = renderer
                        .render_scene(
                            SceneInput::Retained(&mut scene),
                            camera,
                            192,
                            128,
                            &graph,
                            &sources,
                            &controls,
                        )
                        .unwrap();
                    let work = renderer.last_frame_work().unwrap();
                    eprintln!(
                        "material-transition path={path:?} mode={mode:?} repeat={repeat} resident={} vertices={} indices={}",
                        work.resident_scene, work.vertex_write_bytes, work.mesh_index_write_bytes
                    );
                    assert!(work.resident_scene);
                    if revision > 0 || repeat > 0 {
                        let expanded = if mode == AlphaMode::Blend {
                            6 * geometry::VERTEX_BYTES
                        } else {
                            0
                        };
                        assert_eq!(
                            (work.vertex_write_bytes, work.mesh_index_write_bytes),
                            (expanded, 0)
                        );
                    }
                    assert!(
                        actual.rgba == expected.rgba,
                        "{path:?} {mode:?} repeat {repeat}"
                    );
                }
                frames.push(expected.rgba);
            }
            assert!(frames[0] == frames[3]);
            assert!(frames[0] != frames[1] && frames[1] != frames[2] && frames[0] != frames[2]);

            // Exercise the different descriptor layouts. The last case also
            // crosses a jitter change with an active reactive-alpha mask.
            let caps = renderer.capabilities();
            for (stage, resident_lit, indexed_lit) in [
                (
                    0,
                    caps.clustered_resident_scene,
                    caps.clustered_indexed_materials,
                ),
                (
                    1,
                    caps.shadowed_resident_scene,
                    caps.shadowed_indexed_materials,
                ),
                (
                    2,
                    caps.environment_resident_scene,
                    caps.environment_indexed_materials,
                ),
            ] {
                let mut mixed = ResidentScene::default();
                let mut wall = quad(1, 0., 0., 0., 0.9, [0.; 3], AlphaMode::Opaque, 1.);
                wall.material.base_color = [0.23, 0.18, 0.43, 1.];
                let mut pane = quad(2, 0., 0., 0.5, 0.55, [0.05, 0., 0.], AlphaMode::Blend, 0.4);
                pane.material.base_color = [0.45, 0.3, 0.12, 0.4];
                let light = SceneLight {
                    id: 3,
                    kind: LightKind::Directional,
                    position: [-2., 0., 3.5],
                    direction: [0.6, 0., -0.8],
                    color: [1.; 3],
                    intensity: 2.,
                    range: 10.,
                    inner_angle_cos: 0.866,
                    outer_angle_cos: 0.7,
                    shadows: (stage > 0).then_some(LightShadows { cache_static: true }),
                };
                let environment = (stage == 2).then(|| module_engine_core::RenderEnvironment {
                    source: module_engine_core::EnvironmentSource::Panorama(Arc::new(
                        module_engine_core::HdrPanorama {
                            width: 2,
                            height: 1,
                            pixels: vec![[0.2, 0.35, 0.7]; 2],
                        },
                    )),
                    rotation_degrees: 0.,
                    intensity: 1.,
                });
                mixed
                    .apply(SceneUpdate::Reset {
                        revision: 0,
                        snapshot: SceneSnapshot {
                            items: vec![wall, pane],
                            lights: vec![light],
                            time: 0.,
                            environment,
                        },
                    })
                    .unwrap();
                let graph = if stage == 2 {
                    crate::temporal_graph(path)
                } else {
                    default_graph(path)
                };
                for repeat in 0..2 {
                    let expected = reference
                        .render(
                            mixed.snapshot().unwrap(),
                            camera,
                            96,
                            64,
                            &graph,
                            &sources,
                            &controls,
                        )
                        .unwrap();
                    let actual = renderer
                        .render_scene(
                            SceneInput::Retained(&mut mixed),
                            camera,
                            96,
                            64,
                            &graph,
                            &sources,
                            &controls,
                        )
                        .unwrap();
                    let work = renderer.last_frame_work().unwrap();
                    assert_eq!(actual.rgba.len(), 96 * 64 * 4);
                    assert_eq!(expected.rgba.len(), actual.rgba.len());
                    let mismatch = actual
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(expected.rgba.as_chunks::<4>().0)
                        .filter(|(a, b)| a != b)
                        .count();
                    eprintln!(
                        "mixed-light path={path:?} stage={stage} repeat={repeat} resident={} vertices={} mismatch={mismatch}",
                        work.resident_scene, work.vertex_write_bytes
                    );
                    assert_eq!(work.resident_scene, resident_lit && indexed_lit);
                    assert_eq!(work.punctual_lights, 1);
                    assert_eq!(work.shadow_views > 0, stage > 0);
                    assert_eq!(work.environment_lighting, stage == 2);
                    assert_eq!(mismatch, 0, "{path:?} stage {stage} repeat {repeat}");
                    if work.resident_scene && repeat > 0 {
                        assert_eq!(work.vertex_write_bytes, 6 * geometry::VERTEX_BYTES);
                    }
                }
            }
        }
    }

    #[test]
    fn gpu_scene_capacity_fallback_does_not_keep_unsubmitted_meshes() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut renderer = VulkanRenderer::new_at(root).unwrap();
        if !renderer.capabilities().resident_scene {
            eprintln!("Adapter does not support resident geometry");
            return;
        }
        // Two cube meshes fit; a third would overflow either pool buffer.
        renderer.storage_buffer_limit =
            (2 * 8 * geometry::RESIDENT_VERTEX_BYTES).max(2 * 36 * 4) as u64;
        let scene = ObjectsWorld::demo().snapshot();
        let original = scene.items[0].clone();
        let item = |id, offset| {
            let mut item = original.clone();
            item.id = id;
            item.mesh.vertices[0][1] += offset;
            item
        };
        let first = vec![item(1, 0.)];
        // Three *live* cubes exceed the limit even after evicting the old prefix.
        let oversized = vec![item(1, 0.1), item(2, 0.2), item(3, 0.4)];
        let next = vec![item(1, 0.), item(2, 0.3)];
        let graph = default_graph(RenderPath::Forward);
        let sources = BTreeMap::new();
        let controls = RenderOverrides::default();
        let mut retained = ResidentScene::default();
        let mut render = |renderer: &mut VulkanRenderer, revision, items| {
            retained
                .apply(module_engine_core::SceneUpdate::Reset {
                    revision,
                    snapshot: SceneSnapshot {
                        environment: None,
                        lights: Vec::new(),
                        items,
                        time: 0.,
                    },
                })
                .unwrap();
            renderer
                .render_scene(
                    SceneInput::Retained(&mut retained),
                    Camera::default(),
                    96,
                    64,
                    &graph,
                    &sources,
                    &controls,
                )
                .unwrap()
        };
        render(&mut renderer, 0, first);
        assert!(renderer.last_frame_work().unwrap().resident_scene);
        render(&mut renderer, 1, oversized);
        assert!(!renderer.last_frame_work().unwrap().resident_scene);
        let actual = render(&mut renderer, 2, next.clone());
        let work = renderer.last_frame_work().unwrap();
        assert!(work.resident_scene, "Unsubmitted meshes exhausted the pool");
        assert_eq!(work.vertex_write_bytes, 8 * geometry::RESIDENT_VERTEX_BYTES);
        assert_eq!(work.mesh_index_write_bytes, 36 * 4);
        let reference = renderer
            .render(
                &SceneSnapshot {
                    environment: None,
                    lights: Vec::new(),
                    items: next.clone(),
                    time: 0.,
                },
                Camera::default(),
                96,
                64,
                &graph,
                &sources,
                &controls,
            )
            .unwrap();
        assert_eq!(actual.rgba, reference.rgba);

        // A sparse model delta that can overflow the world-point evaluation
        // must use the expanded compatibility stream and preserve its counts.
        let mut extreme = next.clone();
        extreme[0].model[0] = [f32::MAX, f32::MAX, 0., f32::MAX];
        for (revision, items) in [(3, &extreme), (4, &next)] {
            retained
                .apply(module_engine_core::SceneUpdate::Delta {
                    environment: None,
                    lights: &[],
                    base: revision - 1,
                    revision,
                    time: 0.,
                    changes: &[module_engine_core::SceneChange {
                        id: items[0].id,
                        kind: module_engine_core::SceneChangeKind::Edited {
                            moved: true,
                            material_changed: false,
                            mesh_changed: false,
                        },
                        items: &items[..1],
                    }],
                })
                .unwrap();
            let result = renderer
                .render_scene(
                    SceneInput::Retained(&mut retained),
                    Camera::default(),
                    96,
                    64,
                    &graph,
                    &sources,
                    &controls,
                )
                .unwrap();
            let work = renderer.last_frame_work().unwrap();
            assert_eq!(work.resident_scene, revision == 4);
            let reference = renderer
                .render(
                    &SceneSnapshot {
                        environment: None,
                        lights: Vec::new(),
                        items: items.clone(),
                        time: 0.,
                    },
                    Camera::default(),
                    96,
                    64,
                    &graph,
                    &sources,
                    &controls,
                )
                .unwrap();
            assert_eq!(result.rgba, reference.rgba);
            assert_eq!(result.stats, reference.stats);
            if revision == 4 {
                assert_eq!(work.vertex_write_bytes, 0);
                assert_eq!(work.mesh_index_write_bytes, 0);
                assert_eq!(work.instance_write_bytes, 0);
            }
        }
    }

    #[test]
    fn sealed_custom_root_eol_variants_render_equal_without_dxc_and_content_changes_fail() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let package = parent.join(format!(
            "module-native-sealed-eol-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&package).unwrap();
        let source = format!(
            "// unique fixture {}\n{}",
            package.file_name().unwrap().to_string_lossy(),
            crate::builtin_hlsl_source("gpu.fxaa")
                .unwrap()
                .replace("\r\n", "\n")
        );
        let mut graph = default_graph(RenderPath::Forward);
        let fxaa = graph
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.fxaa")
            .unwrap();
        fxaa.module = "gpu.custom".into();
        fxaa.params = serde_json::json!({
            "source_id": "eol-fxaa",
            "manifest": crate::graph::builtin_manifest("gpu.fxaa").unwrap()
        });
        let sources = BTreeMap::from([("eol-fxaa".into(), source.clone())]);
        let dxc_initial = crate::compiler::shader_performance().dxc_invocations;
        precompile_graph_at(
            &graph,
            &sources,
            &crate::compiler::resource_root(),
            &package,
        )
        .unwrap();
        assert!(
            crate::compiler::shader_performance().dxc_invocations > dxc_initial,
            "Unique Custom source must exercise real DXC before sealing"
        );
        let dxc_sealed = crate::compiler::shader_performance().dxc_invocations;
        let scene = ObjectsWorld::demo().snapshot();
        let mut baseline = None;
        for source in [
            &source,
            &source.replace('\n', "\r\n"),
            &source.replacen('\n', "\r\n", 1),
        ] {
            let mut renderer = VulkanRenderer::new_at(package.clone()).unwrap();
            renderer.set_detailed_stats(false);
            let frame = renderer
                .render(
                    &scene,
                    Camera::default(),
                    96,
                    72,
                    &graph,
                    &BTreeMap::from([("eol-fxaa".into(), source.to_string())]),
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert_eq!(frame.rgba.len(), 96 * 72 * 4);
            if let Some(baseline) = &baseline {
                assert_eq!(
                    &frame.rgba, baseline,
                    "Root EOL must preserve actual sealed GPU pixels"
                );
            } else {
                baseline = Some(frame.rgba);
            }
        }
        let mut missing = graph.clone();
        missing
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.custom")
            .unwrap()
            .params["source_id"] = serde_json::json!("unbound");
        let error = VulkanRenderer::new_at(package.clone())
            .unwrap()
            .prepare(&missing, &BTreeMap::new())
            .unwrap_err();
        assert!(
            error.to_string().contains("Precompiled Player shader")
                && error.to_string().contains("re-export"),
            "{error}"
        );
        let mut sealed = VulkanRenderer::new_at(package.clone()).unwrap();
        let rendered = sealed
            .render(
                &scene,
                Camera::default(),
                96,
                72,
                &graph,
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(Some(rendered.rgba), baseline);
        drop(sealed);
        let key = crate::compiler::shader_key(
            &crate::compiler::resource_root(),
            &source,
            "main",
            "cs_6_0",
        )
        .unwrap();
        std::fs::remove_file(package.join(format!(".spirv/{key}.spv"))).unwrap();
        let error = VulkanRenderer::new_at(package.clone())
            .unwrap()
            .prepare(&graph, &sources)
            .unwrap_err();
        assert!(
            error.to_string().contains("Precompiled Player shader")
                && error.to_string().contains("re-export"),
            "{error}"
        );
        // Native checks run serially; sealed consumers must not compile on PATH.
        assert_eq!(
            crate::compiler::shader_performance().dxc_invocations,
            dxc_sealed
        );
        assert!(!package.join(".work").exists());
        let cleanup = package.canonicalize().unwrap();
        assert_eq!(cleanup, package);
        assert_eq!(cleanup.parent(), Some(parent.as_path()));
        std::fs::remove_dir_all(cleanup).unwrap();
    }

    #[test]
    fn sealed_player_renders_from_exported_spirv_without_dxc_and_missing_artifact_fails() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let package = root.join(format!(
            ".work/precompiled-player-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&package).unwrap();
        let graph = default_graph(RenderPath::Forward);
        let taa_graph = crate::temporal_graph(RenderPath::Forward);
        let sources = BTreeMap::new();
        let scene = ObjectsWorld::demo().snapshot();
        let count = precompile_graph_at(&graph, &sources, &root, &package).unwrap();
        assert!(count > 3);
        precompile_graph_at(&taa_graph, &sources, &root, &package).unwrap();
        assert!(!package.join("tools/dxc/dxc.exe").exists());
        let sealed_invocations = crate::shader_performance().dxc_invocations;
        let mut renderer = VulkanRenderer::new_at(package.clone()).unwrap();
        renderer.set_detailed_stats(false);
        let frame = renderer
            .render(
                &scene,
                Camera::default(),
                96,
                72,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(frame.rgba.len(), 96 * 72 * 4);
        let mut lit_scene = scene.clone();
        lit_scene.lights.push(module_engine_core::SceneLight {
            id: 10001,
            kind: module_engine_core::LightKind::Point,
            position: [0., 2., 0.],
            direction: [0., -1., 0.],
            color: [0.02, 1., 0.02],
            intensity: 20.,
            range: 6.,
            inner_angle_cos: 1.,
            outer_angle_cos: 0.,
            shadows: None,
        });
        let lit = renderer
            .render(
                &lit_scene,
                Camera::default(),
                96,
                72,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(
            renderer.last_frame_work().unwrap().clustered_local_lights,
            1
        );
        assert_ne!(lit.rgba, frame.rgba);
        lit_scene.lights[0].shadows = Some(module_engine_core::LightShadows { cache_static: true });
        let shadowed = renderer
            .render(
                &lit_scene,
                Camera::default(),
                96,
                72,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(shadowed.rgba.len(), 96 * 72 * 4);
        assert_eq!(renderer.last_frame_work().unwrap().shadow_views_redrawn, 6);
        lit_scene.environment = Some(module_engine_core::RenderEnvironment {
            source: module_engine_core::EnvironmentSource::Panorama(Arc::new(
                module_engine_core::HdrPanorama {
                    width: 2,
                    height: 1,
                    pixels: vec![[0.2, 0.35, 0.7]; 2],
                },
            )),
            rotation_degrees: 0.,
            intensity: 1.,
        });
        let environment = renderer
            .render(
                &lit_scene,
                Camera::default(),
                96,
                72,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_ne!(environment.rgba, shadowed.rgba);
        assert!(renderer.last_frame_work().unwrap().environment_lighting);
        let mut camera = Camera::default();
        for frame in 0..3 {
            lit_scene.time = frame as f32 / 60.;
            camera.yaw += 0.01;
            let temporal = renderer
                .render(
                    &lit_scene,
                    camera,
                    96,
                    72,
                    &taa_graph,
                    &sources,
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert_eq!(temporal.rgba.len(), 96 * 72 * 4);
        }
        if renderer.capabilities().gpu_frustum_culling {
            let mut retained = ResidentScene::default();
            retained
                .apply(module_engine_core::SceneUpdate::Reset {
                    revision: 0,
                    snapshot: scene.clone(),
                })
                .unwrap();
            let culled = renderer
                .render_scene(
                    SceneInput::Retained(&mut retained),
                    Camera::default(),
                    96,
                    72,
                    &graph,
                    &sources,
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert!(renderer.last_frame_work().unwrap().culling_mode.is_some());
            assert_eq!(culled.rgba, frame.rgba);
        }
        assert_eq!(
            crate::shader_performance().dxc_invocations,
            sealed_invocations
        );
        let indexed = renderer.capabilities().bindless_materials;
        if indexed {
            use crate::capabilities::MATERIAL_IMAGE_COUNT;
            let mut overflow = scene.clone();
            let template = &scene.items[0];
            overflow.items = (0..MATERIAL_IMAGE_COUNT)
                .map(|i| {
                    let mut item = template.clone();
                    item.id = u64::from(i) + 1;
                    item.material.base_color_texture =
                        Some(Arc::new(module_engine_core::TextureImage {
                            width: 1,
                            height: 1,
                            rgba8: vec![i as u8, (i >> 8) as u8, 160, 255],
                            blocks: None,
                        }));
                    item
                })
                .collect();
            let render = |renderer: &mut VulkanRenderer, scene| {
                renderer
                    .render(
                        scene,
                        Camera::default(),
                        96,
                        72,
                        &graph,
                        &sources,
                        &RenderOverrides::default(),
                    )
                    .unwrap()
            };
            let legacy = render(&mut renderer, &overflow);
            assert_ne!(legacy.rgba, frame.rgba);
            let work = renderer.last_frame_work().unwrap();
            assert_eq!(
                work.atlas_upload_bytes,
                (MATERIAL_IMAGE_COUNT as usize + 1) * 4
            );
            assert_eq!(work.material_images, 0);
            assert_eq!(render(&mut renderer, &overflow).rgba, legacy.rgba);
            assert_eq!(renderer.last_frame_work().unwrap().atlas_upload_bytes, 0);
            assert_eq!(render(&mut renderer, &scene).rgba, frame.rgba);
            assert_eq!(renderer.last_frame_work().unwrap().atlas_upload_bytes, 0);
        }
        drop(renderer);
        let plan = build_plan_at(&graph, &sources, &root).unwrap();
        let pass = plan
            .passes
            .iter()
            .find(|p| p.module == "gpu.forward")
            .unwrap();
        let variant = if indexed {
            PassShader::Indexed
        } else {
            PassShader::Compatibility
        };
        let input = variant.input(pass);
        let key =
            crate::compiler::shader_key(&root, &input.source, input.entry, input.profile).unwrap();
        std::fs::remove_file(package.join(format!(".spirv/{key}.spv"))).unwrap();
        assert!(
            VulkanRenderer::new_at(package.clone())
                .unwrap()
                .prepare(&graph, &sources)
                .is_err()
        );
        std::fs::remove_dir_all(package).unwrap();
    }
}
fn environment_bindings(sky: bool) -> impl Iterator<Item = (u32, vk::DescriptorType)> {
    use environment_gpu::{CUBE, LUT, ROWS, SAMPLER};
    [
        (CUBE, vk::DescriptorType::SAMPLED_IMAGE),
        (LUT, vk::DescriptorType::SAMPLED_IMAGE),
        (SAMPLER, vk::DescriptorType::SAMPLER),
        (ROWS, vk::DescriptorType::STORAGE_BUFFER),
    ]
    .into_iter()
    .filter(move |(binding, _)| !sky || *binding != LUT)
}

impl StateResource {
    fn descriptor_type(self) -> vk::DescriptorType {
        match self {
            Self::SampledImage => vk::DescriptorType::SAMPLED_IMAGE,
            Self::StorageImage => vk::DescriptorType::STORAGE_IMAGE,
            Self::StorageBuffer => vk::DescriptorType::STORAGE_BUFFER,
        }
    }
}

fn pipeline_key(pass: &Pass) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    pass.role().hash(&mut h);
    pass.lighting_model.hash(&mut h);
    if let Some(state) = pass.state() {
        state.hash(&mut h);
    }
    pass.module.hash(&mut h);
    if pass.is_custom() {
        pass.params
            .get("source_id")
            .and_then(|v| v.as_str())
            .hash(&mut h);
    }
    pass.source.hash(&mut h);
    pass.dependency_hash.hash(&mut h);
    pass.clustered_lights.hash(&mut h);
    pass.shadow_atlas.hash(&mut h);
    pass.environment.hash(&mut h);
    pass.reactive_alpha.hash(&mut h);
    serde_json::to_string(&pass.manifest).unwrap().hash(&mut h);
    format!("{:016x}", h.finish())
}
fn resident_pipeline_key(default: &str) -> String {
    format!("{default}:resident")
}

fn culled_pipeline_key(default: &str) -> String {
    format!("{default}:culled")
}

#[cfg(feature = "bench")]
fn meshlet_pipeline_key(default: &str) -> String {
    format!("{default}:meshlets")
}
fn atlas_pipeline_key(default: &str) -> String {
    format!("atlas/{default}")
}
fn format(name: &str) -> Result<vk::Format, VulkanError> {
    match name {
        "rgba32float" => Ok(vk::Format::R32G32B32A32_SFLOAT),
        "r32float" => Ok(vk::Format::R32_SFLOAT),
        "rgba8unorm" => Ok(vk::Format::R8G8B8A8_UNORM),
        _ => Err(VulkanError::Resource(format!("Unknown GPU format {name}"))),
    }
}
fn range(aspect: vk::ImageAspectFlags) -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: aspect,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}
fn transition(
    device: &ash::Device,
    command: vk::CommandBuffer,
    image: &mut Image,
    layout: vk::ImageLayout,
    stage: vk::PipelineStageFlags,
    access: vk::AccessFlags,
) {
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(image.access)
        .dst_access_mask(access)
        .old_layout(image.layout)
        .new_layout(layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image.image)
        .subresource_range(
            range(image.aspect)
                .level_count(image.levels)
                .layer_count(image.layers),
        );
    // SAFETY: The live image belongs to this device and the command is recording outside rendering.
    // The tracked access and layout describe its previous use and the barrier covers the requested
    // aspect.
    unsafe {
        device.cmd_pipeline_barrier(
            command,
            image.stage,
            stage,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
    }
    image.layout = layout;
    image.stage = stage;
    image.access = access;
}
fn copy_image(
    recorder: graph_record::Recorder<'_>,
    images: &mut BTreeMap<String, Image>,
    from: &str,
    to: &str,
    width: u32,
    height: u32,
) -> Result<(), VulkanError> {
    if from == to {
        return Err(VulkanError::Resource(
            "Resource copy cannot alias itself".into(),
        ));
    }
    let source = images
        .get_mut(from)
        .ok_or_else(|| VulkanError::Resource(format!("Unknown GPU resource {from}")))?;
    recorder.use_image(
        source,
        vk::ImageLayout::GENERAL,
        vk::PipelineStageFlags::TRANSFER,
        vk::AccessFlags::TRANSFER_READ,
    );
    let image = source.image;
    let format = source.format;
    let target = images
        .get_mut(to)
        .ok_or_else(|| VulkanError::Resource(format!("Unknown GPU resource {to}")))?;
    if target.format != format {
        return Err(VulkanError::Resource(
            "Resource copy requires identical image formats".into(),
        ));
    }
    recorder.use_image(
        target,
        vk::ImageLayout::GENERAL,
        vk::PipelineStageFlags::TRANSFER,
        vk::AccessFlags::TRANSFER_WRITE,
    );
    let layer = vk::ImageSubresourceLayers {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    };
    let region = vk::ImageCopy::default()
        .src_subresource(layer)
        .dst_subresource(layer)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        });
    // SAFETY: The two resources are distinct same-format viewport images, both transitioned to
    // GENERAL with the required transfer access. The copy covers one color layer within both
    // images.
    unsafe {
        recorder.device.cmd_copy_image(
            recorder.command,
            image,
            vk::ImageLayout::GENERAL,
            target.image,
            vk::ImageLayout::GENERAL,
            &[region],
        );
    }
    Ok(())
}
fn schedule_overrides(
    plan: &Plan,
    overrides: &RenderOverrides,
) -> Result<BTreeMap<usize, Vec<RenderResourceCommand>>, VulkanError> {
    for (id, params) in &overrides.parameters {
        let pass = plan
            .passes
            .iter()
            .find(|p| &p.id == id)
            .ok_or_else(|| VulkanError::Overrides(format!("Unknown render pass {id}")))?;
        for (name, value) in params {
            if !pass.manifest.parameters.contains(name)
                || !value.as_f64().is_some_and(|v| {
                    if let Some(spec) = pass.scalar(name) {
                        spec.accepts(v)
                    } else {
                        v.is_finite()
                            && v.abs() <= f32::MAX as f64
                            && (name != "mode" || v == 0. || v == 1.)
                    }
                })
            {
                return Err(VulkanError::Overrides(format!(
                    "Pass {id}: unsupported/nonfinite scalar parameter {name}"
                )));
            }
        }
    }
    for id in overrides.enabled.keys() {
        if !plan.passes.iter().any(|pass| &pass.id == id) {
            return Err(VulkanError::Overrides(format!("Unknown render pass {id}")));
        }
    }
    for pass in &plan.passes {
        let id = &pass.id;
        if !pass_enabled(pass, overrides) {
            let input = pass
                .inputs
                .iter()
                .find(|(s, _)| s.format != "scene")
                .map(|(s, _)| s);
            let output = pass.manifest.outputs.first();
            if pass.manifest.outputs.len() != 1
                || !input
                    .zip(output)
                    .is_some_and(|(a, b)| a.format == b.format && a.semantic == b.semantic)
            {
                return Err(VulkanError::Overrides(format!(
                    "Pass {id} cannot be disabled: no type-preserving single-image bypass"
                )));
            }
        }
    }
    let mut producers = BTreeMap::new();
    let mut consumers = BTreeMap::<String, usize>::new();
    for (index, pass) in plan.passes.iter().enumerate() {
        for output in &pass.manifest.outputs {
            producers.insert(pass.resource(&output.name), (index, output));
        }
        for (_, input) in &pass.inputs {
            consumers.entry(input.clone()).or_insert(index);
        }
    }
    let mut schedule = BTreeMap::<usize, Vec<RenderResourceCommand>>::new();
    let mut last = 0;
    for command in &overrides.resource_commands {
        let (needed, destination) = match command {
            RenderResourceCommand::ClearResource { name, value } => {
                if !value.iter().all(|v| v.is_finite()) {
                    return Err(VulkanError::Overrides(
                        "Resource clear requires finite values".into(),
                    ));
                }
                (
                    producers
                        .get(name)
                        .ok_or_else(|| VulkanError::Overrides(format!("Unknown resource {name}")))?
                        .0,
                    name,
                )
            }
            RenderResourceCommand::CopyResource { from, to } => {
                if from == to {
                    return Err(VulkanError::Overrides(
                        "Resource copy must use distinct images".into(),
                    ));
                }
                let a = producers
                    .get(from)
                    .ok_or_else(|| VulkanError::Overrides(format!("Unknown resource {from}")))?;
                let b = producers
                    .get(to)
                    .ok_or_else(|| VulkanError::Overrides(format!("Unknown resource {to}")))?;
                if a.1.format != b.1.format || a.1.semantic != b.1.semantic {
                    return Err(VulkanError::Overrides(
                        "Resource copy requires matching format and semantic".into(),
                    ));
                }
                (a.0.max(b.0), to)
            }
        };
        last = last.max(needed);
        if consumers
            .get(destination)
            .is_some_and(|first| *first <= last)
        {
            return Err(VulkanError::Overrides(
                "Ordered resource operation would happen after its destination was consumed".into(),
            ));
        }
        schedule.entry(last).or_default().push(command.clone());
    }
    Ok(schedule)
}

/// Validate portable render controls using only graph resource/parameter metadata.
/// No shader compilation, world mutation, Vulkan work, or source replacement occurs.
pub fn validate_overrides(graph: &Graph, overrides: &RenderOverrides) -> Result<(), VulkanError> {
    RenderGraphValidator::new(graph)?.validate(overrides)
}
pub fn validate_overrides_at(
    graph: &Graph,
    overrides: &RenderOverrides,
    _resource_root: &std::path::Path,
) -> Result<(), VulkanError> {
    RenderGraphValidator::new(graph)?.validate(overrides)
}

/// Reuse one metadata plan to validate current settings, every advertised
/// preset, and live Rust controls. No sources, includes or GPU are consulted.
pub struct RenderGraphValidator {
    plan: Plan,
}
impl RenderGraphValidator {
    pub fn new(graph: &Graph) -> Result<Self, VulkanError> {
        Ok(Self {
            plan: build_metadata_plan(graph)?,
        })
    }
    pub fn validate(&self, overrides: &RenderOverrides) -> Result<(), VulkanError> {
        schedule_overrides(&self.plan, overrides).map(|_| ())
    }
}
#[cfg(test)]
#[path = "material_filtering_tests.rs"]
mod material_filtering_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn window_frame_budget_counts_held_images_and_pending_writes() {
        let pool: Vec<_> = (0..4).map(std::sync::Arc::new).collect();
        let mut consumers = pool.clone();
        assert!(!super::has_window_frame_capacity(&pool, 0));
        consumers.pop();
        assert!(super::has_window_frame_capacity(&pool, 0));
        assert!(!super::has_window_frame_capacity(&pool, 1));
        drop(consumers);
        assert!(super::has_window_frame_capacity(&pool, 3));
        assert!(!super::has_window_frame_capacity(&pool, 4));
    }

    use super::*;
    use crate::{RenderPath, custom_compute_manifest, default_graph, demo_custom_compute_source};
    use module_engine_core::{ObjectsWorld, WorldProvider, make_edge};

    #[test]
    fn window_ui_hold_ends_on_submission_or_deadline() {
        let ready_at = Instant::now();
        let submission = UiSubmission {
            ready_at,
            submitted: AtomicBool::new(false),
        };
        assert!(submission.waiting(ready_at + Duration::from_millis(49)));
        assert!(!submission.waiting(ready_at + Duration::from_millis(50)));
        submission.submitted.store(true, Ordering::Release);
        assert!(!submission.waiting(ready_at));
    }

    #[test]
    fn held_window_output_owns_separate_memory_across_new_frames_and_resize() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        renderer.window_target = Some(WindowScheduling::Default);
        let scene = ObjectsWorld::demo().snapshot();
        let graph = default_graph(RenderPath::Deferred);
        let render = |renderer: &mut VulkanRenderer, width| {
            let RenderSubmission::Pending(ticket) = renderer
                .render_presented(
                    &scene,
                    Camera::default(),
                    width,
                    64,
                    &graph,
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )
                .unwrap()
            else {
                panic!("expected a Vulkan window flight");
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(frame) = renderer.poll_presented(ticket).unwrap() {
                    return frame.gpu.unwrap();
                }
                assert!(Instant::now() < deadline, "window flight did not complete");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let first_lease = render(&mut renderer, 96);
        let first = first_lease.as_any().downcast_ref::<WindowFrame>().unwrap();
        let output_memory = first.image.memory.as_ref().unwrap();
        assert!(
            renderer.slots[0]
                .resources
                .as_ref()
                .unwrap()
                .images
                .values()
                .all(|image| { !Arc::ptr_eq(image.memory.as_ref().unwrap(), output_memory) })
        );
        for width in [96, 128, 96] {
            let next = render(&mut renderer, width);
            let next = next.as_any().downcast_ref::<WindowFrame>().unwrap();
            assert_ne!(next.image(), first.image());
            assert!(!Arc::ptr_eq(
                next.image.memory.as_ref().unwrap(),
                output_memory
            ));
        }

        // Cancellation retires the compute flight without publishing its image.
        let RenderSubmission::Pending(ticket) = renderer
            .render_presented(
                &scene,
                Camera::default(),
                96,
                64,
                &graph,
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap()
        else {
            panic!("expected a cancellable Vulkan window flight");
        };
        let other = (renderer.slots.len() > 1).then_some(1);
        assert_eq!(renderer.window_slot([96, 64]), other);
        renderer.discard_presented(ticket).unwrap();
        // No poll between cancellation and these checks: even a fast GPU
        // cannot make an unobserved completion safe for reuse.
        assert_eq!(renderer.window_slot([96, 64]), None);
        assert_eq!(renderer.window_slot([128, 64]), other);
        let deadline = Instant::now() + Duration::from_secs(10);
        while renderer.slots.iter().any(|slot| slot.pending.is_some()) {
            assert!(renderer.poll_presented(ticket).unwrap().is_none());
            assert!(
                Instant::now() < deadline,
                "cancelled window flight did not retire"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(renderer.window_slot([96, 64]), Some(0));
        let next = render(&mut renderer, 96);
        assert_ne!(
            next.as_any().downcast_ref::<WindowFrame>().unwrap().image(),
            first.image()
        );
    }

    #[test]
    fn failed_partial_native_allocations_release_owned_handles_and_device_recovers() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        let counts = renderer.allocations.clone();
        let initial = counts.snapshot();
        // Exercise standalone allocations even on a device that offers the allocator.
        let allocator = renderer.allocator.take();
        for allocator in allocator.into_iter().map(Some).chain([None]) {
            renderer.allocator = allocator;
            for fault in [
                AllocationFault::BufferHandle,
                AllocationFault::BufferMemory,
                AllocationFault::ImageHandle,
                AllocationFault::ImageMemory,
                AllocationFault::ImageView,
            ] {
                renderer.allocation_fault = Some(fault);
                let error = match fault {
                    AllocationFault::BufferHandle | AllocationFault::BufferMemory => renderer
                        .buffer(4096, vk::BufferUsageFlags::VERTEX_BUFFER)
                        .err(),
                    _ => renderer
                        .image(32, 32, vk::Format::R8G8B8A8_UNORM, false)
                        .err(),
                }
                .expect("injected allocation point must reject the partial object");
                assert!(
                    error
                        .to_string()
                        .contains("Injected Vulkan allocation failure"),
                    "{error}"
                );
                assert_eq!(
                    counts.snapshot(),
                    initial,
                    "no handle or device-memory allocation may survive {fault:?}"
                );
            }
        }
        renderer.allocation_fault = None;
        let frame = renderer
            .render(
                &ObjectsWorld::demo().snapshot(),
                Camera::default(),
                96,
                64,
                &default_graph(RenderPath::Forward),
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(frame.rgba.len(), 96 * 64 * 4);
        assert!(counts.snapshot().into_iter().all(|count| count > 0));
        drop(renderer);
        assert_eq!(
            counts.snapshot(),
            [0; 4],
            "successful retained resources also release exactly once"
        );
    }
    fn rename_pass(graph: &mut Graph, previous: &str, next: &str) {
        graph
            .nodes
            .iter_mut()
            .find(|node| node.id == previous)
            .unwrap()
            .id = next.into();
        for edge in &mut graph.edges {
            if edge.from_node == previous {
                edge.from_node = next.into();
            }
            if edge.to_node == previous {
                edge.to_node = next.into();
            }
        }
    }
    #[test]
    fn detailed_readback_aligns_float4_planes_on_odd_viewports() {
        let plan = build_metadata_plan(&default_graph(RenderPath::Forward)).unwrap();
        let planes = frame_readback(&plan, 7, 5, true);
        assert_eq!(
            planes
                .iter()
                .map(|plane| (plane.offset, plane.size))
                .collect::<Vec<_>>(),
            [(0, 140), (140, 140), (288, 560), (848, 560)],
        );
    }

    #[test]
    fn frame_allocation_identity_includes_resource_ids_readback_and_viewport() {
        let graph = default_graph(RenderPath::Forward);
        let plan = build_metadata_plan(&graph).unwrap();
        let readback = frame_readback(&plan, 96, 64, true);
        let key = frame_resource_key(&plan, 96, 64, &readback);
        let mut renamed = graph.clone();
        rename_pass(&mut renamed, "ao", "gpu_ssao_added");
        let renamed_plan = build_metadata_plan(&renamed).unwrap();
        assert_eq!(
            plan.passes.iter().map(pipeline_key).collect::<Vec<_>>(),
            renamed_plan
                .passes
                .iter()
                .map(pipeline_key)
                .collect::<Vec<_>>(),
            "this was the insufficient old resource cache key"
        );
        let renamed_readback = frame_readback(&renamed_plan, 96, 64, true);
        assert_ne!(
            key,
            frame_resource_key(&renamed_plan, 96, 64, &renamed_readback)
        );
        let available = key
            .images
            .iter()
            .map(|(name, _, _)| name.as_str())
            .collect();
        let error =
            validate_frame_images(&renamed_plan, &available, &renamed_readback).unwrap_err();
        assert!(
            error.to_string().contains("gpu_ssao_added.color")
                && error.to_string().contains("allocated image"),
            "{error}"
        );
        assert_ne!(
            key,
            frame_resource_key(&plan, 96, 64, &frame_readback(&plan, 96, 64, false))
        );
        assert_ne!(
            key,
            frame_resource_key(&plan, 128, 72, &frame_readback(&plan, 128, 72, true))
        );
        let mut same_allocations = plan.clone();
        same_allocations
            .passes
            .iter_mut()
            .find(|pass| pass.id == "tonemap")
            .unwrap()
            .source
            .push_str("\n// shader-only edit\n");
        assert_eq!(
            key,
            frame_resource_key(&same_allocations, 96, 64, &readback),
            "a new shader must not force new image allocations"
        );
    }
    #[test]
    fn gpu_resource_cache_renames_ssao_geometry_and_output_without_stale_images() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let scene = ObjectsWorld::demo().snapshot();
        let camera = Camera::default();
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut renderer = VulkanRenderer::new().unwrap();
            let mut graph = default_graph(path);
            let sources = BTreeMap::new();
            let controls = RenderOverrides::default();
            let original = renderer
                .render(&scene, camera, 96, 64, &graph, &sources, &controls)
                .unwrap();
            let pipeline_count = renderer.performance.pipeline_creations;
            for (previous, next) in [
                ("ao", "gpu_ssao_added"),
                ("geometry", "geometry_added"),
                ("encode", "encode_added"),
            ] {
                rename_pass(&mut graph, previous, next);
                let frame = renderer
                    .render(&scene, camera, 96, 64, &graph, &sources, &controls)
                    .unwrap();
                assert_eq!(
                    frame.rgba, original.rgba,
                    "resource rename must preserve actual GPU pixels"
                );
                assert_eq!(
                    renderer.performance.pipeline_creations, pipeline_count,
                    "resource IDs change while pipeline identities remain reusable"
                );
                let resources = renderer.slots[0].resources.as_ref().unwrap();
                assert!(
                    resources
                        .images
                        .keys()
                        .any(|resource| resource.starts_with(&format!("{next}.")))
                );
                assert!(
                    !resources
                        .images
                        .keys()
                        .any(|resource| resource.starts_with(&format!("{previous}.")))
                );
                assert_eq!(
                    resources.staging.as_ref().unwrap().size,
                    resources.key.readback.last().unwrap().end() as u64
                );
            }
            renderer.set_detailed_stats(false);
            let resized = renderer
                .render(&scene, camera, 128, 72, &graph, &sources, &controls)
                .unwrap();
            assert_eq!(resized.rgba.len(), 128 * 72 * 4);
            assert_eq!(
                renderer.slots[0]
                    .resources
                    .as_ref()
                    .unwrap()
                    .staging
                    .as_ref()
                    .unwrap()
                    .size,
                128 * 72 * 4
            );
        }
    }
    #[test]
    fn metadata_validator_reuses_declared_contracts_without_any_shader_root() {
        let absent = std::env::temp_dir().join("module-engine-no-root-for-render-controls");
        let (graph, _) = custom_graph();
        let validator = RenderGraphValidator::new(&graph).unwrap();
        for _ in 0..120 {
            validator.validate(&RenderOverrides::default()).unwrap();
            validate_overrides_at(&graph, &RenderOverrides::default(), &absent).unwrap();
        }
        let mut controls = RenderOverrides::default();
        controls.enabled.insert("missing".into(), false);
        assert!(
            validator
                .validate(&controls)
                .unwrap_err()
                .to_string()
                .contains("Unknown render pass")
        );
    }
    #[test]
    fn prepared_plan_reuse_skips_layout_rebuilds_but_keeps_real_edits_and_explicit_freshness() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        let mut graph = default_graph(RenderPath::Forward);
        let mut sources = BTreeMap::new();
        renderer.prepare(&graph, &sources).unwrap();
        let initial = renderer.performance();
        for index in 0..120 {
            graph.nodes[0].position[0] = index as f32;
            graph.nodes[0].label = format!("Layout {index}");
            renderer.prepared_inputs.as_mut().unwrap().2 = Instant::now();
            renderer.prepare_for_render(&graph, &sources).unwrap();
        }
        let stable = renderer.performance();
        assert_eq!(stable.plan_builds, initial.plan_builds);
        assert_eq!(stable.plan_cache_hits - initial.plan_cache_hits, 120);
        assert_eq!(stable.pipeline_creations, initial.pipeline_creations);
        graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "tonemap")
            .unwrap()
            .params["exposure"] = serde_json::json!(1.25);
        renderer.prepare_for_render(&graph, &sources).unwrap();
        assert_eq!(renderer.performance().plan_builds, stable.plan_builds + 1);
        sources.insert("new-inline-source".into(), "float gain = 1.;".into());
        renderer.prepare_for_render(&graph, &sources).unwrap();
        assert_eq!(renderer.performance().plan_builds, stable.plan_builds + 2);
        renderer.prepared_inputs.as_mut().unwrap().2 = Instant::now() - INCLUDE_REFRESH_INTERVAL;
        renderer.prepare_for_render(&graph, &sources).unwrap();
        assert_eq!(renderer.performance().plan_builds, stable.plan_builds + 3);
        renderer.prepare(&graph, &sources).unwrap();
        assert_eq!(renderer.performance().plan_builds, stable.plan_builds + 4);
    }
    fn custom_graph() -> (Graph, BTreeMap<String, String>) {
        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|n| n.id == "ao").unwrap();
        node.module = "gpu.custom".into();
        node.params = serde_json::json!({"source_id":"custom","manifest":custom_compute_manifest(),"gain":0.5});
        graph
            .edges
            .retain(|e| e.to_node != "ao" || e.to_port == "color");
        (
            graph,
            BTreeMap::from([("custom".into(), demo_custom_compute_source())]),
        )
    }
    #[test]
    fn metadata_rejects_cycles_semantics_formats_and_missing_resources() {
        let mut graph = default_graph(RenderPath::Forward);
        graph.edges.retain(|e| e.to_node != "tonemap");
        graph
            .edges
            .push(make_edge("aa", "color", "tonemap", "color"));
        assert!(
            build_plan(&graph, &BTreeMap::new())
                .unwrap_err()
                .to_string()
                .contains("cycle")
        );
        let (mut graph, sources) = custom_graph();
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == "ao")
            .unwrap()
            .params["manifest"]["outputs"][0]["semantic"] = serde_json::json!("ldr_linear");
        assert!(
            build_plan(&graph, &sources)
                .unwrap_err()
                .to_string()
                .contains("expects")
        );
        let mut overrides = RenderOverrides::default();
        overrides.parameters.insert(
            "unknown".into(),
            BTreeMap::from([("exposure".into(), serde_json::json!(1.))]),
        );
        assert!(validate_overrides(&default_graph(RenderPath::Forward), &overrides).is_err());
        overrides = RenderOverrides::default();
        overrides.enabled.insert("tonemap".into(), false);
        assert!(
            validate_overrides(&default_graph(RenderPath::Forward), &overrides)
                .unwrap_err()
                .to_string()
                .contains("type-preserving")
        );
        overrides = RenderOverrides::default();
        overrides
            .resource_commands
            .push(RenderResourceCommand::CopyResource {
                from: "geometry.normals".into(),
                to: "ao.color".into(),
            });
        assert!(
            validate_overrides(&default_graph(RenderPath::Forward), &overrides)
                .unwrap_err()
                .to_string()
                .contains("semantic")
        );
    }
    #[test]
    fn compiled_hlsl_must_match_manifest_bindings_workgroup_and_storage_format() {
        crate::requires_capabilities!(Dxc);
        let (graph, sources) = custom_graph();
        let plan = build_plan(&graph, &sources).unwrap();
        let pass = plan.passes.iter().find(|p| p.id == "ao").unwrap();
        for (source, expected) in [
            (
                pass.source
                    .replace("numthreads(8,8,1)", "numthreads(4,4,1)"),
                "workgroup",
            ),
            (
                pass.source.replace("binding(1,0)", "binding(9,0)"),
                "outside",
            ),
            (
                pass.source
                    .replace("image_format(\"rgba32f\")", "image_format(\"rgba8\")"),
                "format decoration",
            ),
        ] {
            let shader = compile_hlsl(&source, "main", "cs_6_0").unwrap();
            assert!(
                verify_shader(pass, &shader.words, false)
                    .unwrap_err()
                    .to_string()
                    .contains(expected)
            );
        }
    }
    #[test]
    fn actual_gpu_bypass_and_copy_agree_and_invalid_candidate_retains_prepared_graph() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().expect("GPU regression requires Vulkan1.3 driver");
        let scene = ObjectsWorld::demo().snapshot();
        let graph = default_graph(RenderPath::Forward);
        let sources = BTreeMap::new();
        let base = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert!(base.stats.shaded_pixels > 500);
        assert!(
            base.timings.is_none(),
            "ordinary frames do not collect timestamps"
        );
        renderer.set_frame_profiling(true);
        let mut bypass = RenderOverrides::default();
        bypass.enabled.insert("ao".into(), false);
        let no_ao = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &bypass,
            )
            .unwrap();
        let timings = no_ao.timings.as_ref().expect("profiled frame");
        assert!(timings.cpu_prepare_ms.unwrap() > 0.);
        assert!(timings.cpu_record_ms.unwrap() > 0.);
        assert!(timings.cpu_submit_ms.unwrap() > 0.);
        match timings.gpu.as_ref().expect("explicit GPU timing state") {
            module_engine_core::GpuTimings::Available { graph_ms, passes } => {
                assert!(graph_ms.is_finite() && *graph_ms > 0.);
                assert_eq!(
                    passes
                        .iter()
                        .map(|pass| pass.id.as_str())
                        .collect::<Vec<_>>(),
                    renderer
                        .prepared
                        .as_ref()
                        .unwrap()
                        .plan
                        .passes
                        .iter()
                        .map(|pass| pass.id.as_str())
                        .collect::<Vec<_>>()
                );
                assert!(
                    passes
                        .iter()
                        .all(|pass| pass.ms.is_finite() && pass.ms >= 0.)
                );
                assert!(passes.iter().any(|pass| pass.id == "ao" && pass.bypassed));
            }
            module_engine_core::GpuTimings::Unavailable { reason } => {
                assert_eq!(renderer.timestamp_valid_bits, 0, "{reason}");
            }
        }
        assert_ne!(
            base.rgba, no_ao.rgba,
            "SSAO executes on GPU and must affect actual pixels"
        );
        let mut copying = RenderOverrides::default();
        copying
            .resource_commands
            .push(RenderResourceCommand::CopyResource {
                from: "geometry.color".into(),
                to: "ao.color".into(),
            });
        let copied = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &copying,
            )
            .unwrap();
        assert_eq!(
            copied.rgba, no_ao.rgba,
            "vkCmdCopyImage must match explicitly bypassing AO"
        );
        if let Some(module_engine_core::GpuTimings::Available { passes, .. }) = copied
            .timings
            .as_ref()
            .and_then(|timings| timings.gpu.as_ref())
        {
            assert!(passes.iter().any(|pass| pass.id == "ao" && !pass.bypassed));
        }
        let (custom_graph, mut custom_sources) = custom_graph();
        renderer.prepare(&custom_graph, &custom_sources).unwrap();
        let previous = renderer.prepared.as_ref().unwrap();
        let previous_keys = previous.pipeline_keys.clone();
        let previous = previous.plan.clone();
        custom_sources.insert("custom".into(), "not HLSL".into());
        assert!(renderer.prepare(&custom_graph, &custom_sources).is_err());
        let retained = renderer.prepared.as_ref().unwrap();
        assert!(Arc::ptr_eq(&retained.pipeline_keys, &previous_keys));
        assert_eq!(retained.plan.output, previous.output);
        assert_eq!(
            retained.plan.passes.last().unwrap().id,
            previous.passes.last().unwrap().id
        );
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;
    use crate::{
        RenderPath, custom_compute_manifest, custom_fullscreen_manifest, default_graph,
        demo_custom_compute_source, demo_custom_fullscreen_source,
    };
    use module_engine_core::{ObjectsWorld, WorldProvider};
    #[test]
    fn independent_fullscreen_raster_and_compute_execute_equivalent_shader_math() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        let scene = ObjectsWorld::demo().snapshot();
        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|n| n.id == "ao").unwrap();
        node.module = "gpu.custom".into();
        node.params = serde_json::json!({"source_id":"custom","manifest":custom_compute_manifest(),"gain":0.4});
        graph
            .edges
            .retain(|e| e.to_node != "ao" || e.to_port == "color");
        let mut sources = BTreeMap::from([("custom".into(), demo_custom_compute_source())]);
        let compute = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == "ao")
            .unwrap()
            .params["manifest"] = serde_json::to_value(custom_fullscreen_manifest()).unwrap();
        sources.insert("custom".into(), demo_custom_fullscreen_source());
        let raster = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(compute.rgba, raster.rgba);
    }
}
#[cfg(test)]
mod conversion_tests {
    use super::*;
    use crate::{RenderPath, builtin_hlsl_source, builtin_manifest, default_graph};
    use module_engine_core::{ObjectsWorld, WorldProvider};

    #[test]
    fn alternate_pass_and_node_ids_keep_vulkan_frames_byte_identical() {
        crate::requires_capabilities!(Vulkan, Dxc);
        use module_engine_core::{
            AlphaMode, EnvironmentSource, HdrPanorama, MetallicRoughness, RenderEnvironment,
            make_edge, make_node,
        };
        let mut scene = ObjectsWorld::demo().snapshot();
        scene.environment = Some(RenderEnvironment {
            source: EnvironmentSource::Panorama(Arc::new(HdrPanorama {
                width: 4,
                height: 2,
                pixels: [[0.7, 0.15, 0.1], [0.06, 0.3, 0.8]].repeat(4),
            })),
            intensity: 1.,
            rotation_degrees: 0.,
        });
        scene.items[0].material.pbr = Some(MetallicRoughness {
            emissive: [0.5, 0.1, 0.04],
            ..Default::default()
        });
        scene.items[1].material.pbr = Some(MetallicRoughness {
            alpha_mode: AlphaMode::Blend,
            double_sided: true,
            ..Default::default()
        });
        scene.items[1].material.base_color[3] = 0.6;

        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut graph = crate::temporal_graph(path);
            graph.nodes.push(make_node(
                "meter",
                crate::graph::AUTO_EXPOSURE,
                "Exposure",
                [0., 0.],
                serde_json::json!({}),
            ));
            graph
                .edges
                .retain(|edge| edge.from_node != "ao" || edge.to_node != "tonemap");
            graph.edges.extend([
                make_edge("ao", "color", "meter", "color"),
                make_edge("meter", "color", "tonemap", "color"),
            ]);
            let mut renamed = graph.clone();
            crate::graph::use_fixture_pass_ids(&mut renamed);
            let mut reference = VulkanRenderer::new().unwrap();
            let mut candidate = VulkanRenderer::new().unwrap();
            for index in 0..5 {
                scene.time = index as f32 / 60.;
                let camera = Camera {
                    yaw: Camera::default().yaw + index as f32 * 0.018,
                    ..Camera::default()
                };
                let render = |renderer: &mut VulkanRenderer, graph: &Graph| {
                    let frame = renderer
                        .render(
                            &scene,
                            camera,
                            112,
                            84,
                            graph,
                            &BTreeMap::new(),
                            &RenderOverrides::default(),
                        )
                        .unwrap();
                    assert!(renderer.last_frame_work().unwrap().environment_lighting);
                    assert!(renderer.temporal_history.is_some());
                    let meter = renderer.exposure_meters.values().next().unwrap();
                    assert_eq!(meter.has_previous, index != 0);
                    assert!(frame.stats.shaded_pixels > 100);
                    frame.rgba
                };
                assert!(
                    render(&mut reference, &graph) == render(&mut candidate, &renamed),
                    "{path:?} frame {index} differs after changing module and graph node IDs"
                );
            }
        }
    }

    #[test]
    fn builtins_including_fxaa_and_color_encode_become_editable_custom_without_pixel_changes() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer = VulkanRenderer::new().unwrap();
        let mut scene = ObjectsWorld::demo().snapshot();
        let item = &mut scene.items[0];
        item.mesh.texcoords = vec![[0.38, 0.63]; item.mesh.vertices.len()];
        item.material.base_color_texture = Some(Arc::new(module_engine_core::TextureImage {
            width: 3,
            height: 2,
            rgba8: vec![
                232, 163, 38, 255, 16, 18, 193, 255, 49, 224, 58, 255, 186, 24, 139, 255, 22, 175,
                98, 255, 243, 201, 143, 255,
            ],
            blocks: None,
        }));
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            let mut graph = default_graph(path);
            let mut sources = BTreeMap::new();
            let before = renderer
                .render(
                    &scene,
                    Camera::default(),
                    128,
                    96,
                    &graph,
                    &sources,
                    &RenderOverrides::default(),
                )
                .unwrap();
            for node in graph
                .nodes
                .iter_mut()
                .filter(|n| n.module.starts_with("gpu."))
            {
                let mut manifest = builtin_manifest(&node.module).unwrap();
                if manifest.stage == "raster" {
                    manifest.vertex_entry = Some("mainVS".into());
                }
                let key = format!("editable_{}", node.id);
                sources.insert(
                    key.clone(),
                    builtin_hlsl_source(&node.module).unwrap().into(),
                );
                node.module = "gpu.custom".into();
                node.params["source_id"] = serde_json::json!(key);
                node.params["manifest"] = serde_json::to_value(manifest).unwrap();
            }
            let after = renderer
                .render(
                    &scene,
                    Camera::default(),
                    128,
                    96,
                    &graph,
                    &sources,
                    &RenderOverrides::default(),
                )
                .unwrap();
            assert_eq!(
                before.rgba, after.rgba,
                "Converting shaders to editable HLSL must preserve the complete pass graph behavior"
            );
        }
    }
}

fn pass_enabled(pass: &Pass, overrides: &RenderOverrides) -> bool {
    overrides
        .enabled
        .get(&pass.id)
        .copied()
        .or_else(|| pass.params.get("enabled").and_then(|v| v.as_bool()))
        .unwrap_or(true)
}
#[cfg(test)]
mod authored_configuration_tests {
    use super::*;
    use crate::{RenderPath, custom_compute_manifest, default_graph};
    use module_engine_core::{ObjectsWorld, WorldProvider};
    #[test]
    fn authored_config_typos_are_rejected_by_metadata_validation() {
        let mut graph = default_graph(RenderPath::Forward);
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == "tonemap")
            .unwrap()
            .params["exposue"] = serde_json::json!(2.0);
        assert!(
            validate_overrides(&graph, &RenderOverrides::default())
                .unwrap_err()
                .to_string()
                .contains("unknown parameter exposue")
        );
        let mut value = serde_json::to_value(custom_compute_manifest()).unwrap();
        value["entri"] = serde_json::json!("main");
        assert!(
            serde_json::from_value::<crate::PassManifest>(value)
                .unwrap_err()
                .to_string()
                .contains("unknown field")
        );
        let mut value = serde_json::to_value(custom_compute_manifest()).unwrap();
        value["inputs"][0]["samplez"] = serde_json::json!(4);
        assert!(
            serde_json::from_value::<crate::PassManifest>(value)
                .unwrap_err()
                .to_string()
                .contains("unknown field")
        );
        graph = default_graph(RenderPath::Forward);
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == "tonemap")
            .unwrap()
            .params["enabled"] = serde_json::json!(false);
        assert!(
            validate_overrides(&graph, &RenderOverrides::default())
                .unwrap_err()
                .to_string()
                .contains("cannot be disabled")
        );
    }

    #[test]
    fn authored_disable_has_explicit_precedence_in_rendered_frames() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut graph = default_graph(RenderPath::Forward);
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == "ao")
            .unwrap()
            .params["enabled"] = serde_json::json!(false);
        validate_overrides(&graph, &RenderOverrides::default()).unwrap();
        let mut renderer = VulkanRenderer::new().unwrap();
        let scene = ObjectsWorld::demo().snapshot();
        let sources = BTreeMap::new();
        let authored = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        let mut explicit = RenderOverrides::default();
        explicit.enabled.insert("ao".into(), false);
        let baseline_graph = default_graph(RenderPath::Forward);
        let controlled = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &baseline_graph,
                &sources,
                &explicit,
            )
            .unwrap();
        assert_eq!(
            authored.rgba, controlled.rgba,
            "Authored enabled:false must execute the same native bypass as a portable command"
        );
        explicit.enabled.insert("ao".into(), true);
        let restored = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &graph,
                &sources,
                &explicit,
            )
            .unwrap();
        let baseline = renderer
            .render(
                &scene,
                Camera::default(),
                128,
                96,
                &baseline_graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_eq!(
            restored.rgba, baseline.rgba,
            "Explicit command override takes precedence over authored disabled state"
        );
        assert_ne!(baseline.rgba, authored.rgba);
    }
}

#[cfg(test)]
mod include_regression {
    use super::*;
    use crate::{
        RenderPath, compile_hlsl, custom_compute_manifest, default_graph,
        demo_custom_compute_source,
    };
    use module_engine_core::{ObjectsWorld, WorldProvider};
    #[test]
    fn actual_nested_include_mutation_recompiles_unchanged_inline_shader_and_gpu_pipeline() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let mut renderer =
            VulkanRenderer::new().expect("Real Vulkan adapter required for GPU regression");
        let name = format!("include-regression-{}", std::process::id());
        let workspace = crate::compiler::resource_root();
        let directory = workspace.join(".work").join(&name);
        std::fs::create_dir_all(directory.join("child")).unwrap();
        std::fs::write(
            directory.join("main.hlsli"),
            "#ifndef TEST_MAIN\n#define TEST_MAIN\n#include \"child/gain.hlsli\"\n#endif\n",
        )
        .unwrap();
        let child = directory.join("child/gain.hlsli");
        let child_source = "#ifndef TEST_GAIN\n#define TEST_GAIN\n#include \"../main.hlsli\"\nfloat header_gain() {return 0.2;}\n#endif\n";
        std::fs::write(&child, child_source).unwrap();
        let source = format!(
            "#include \".work/{name}/main.hlsli\"\n{}",
            demo_custom_compute_source()
                .replace("c.rgb*values[0].x", "c.rgb*values[0].x*header_gain()")
        );
        let mut graph = default_graph(RenderPath::Forward);
        let node = graph.nodes.iter_mut().find(|n| n.id == "ao").unwrap();
        node.module = "gpu.custom".into();
        node.params = serde_json::json!({"source_id":"nested","manifest":custom_compute_manifest(),"gain":1.0});
        graph
            .edges
            .retain(|e| e.to_node != "ao" || e.to_port == "color");
        let sources = BTreeMap::from([("nested".into(), source.clone())]);
        let scene = ObjectsWorld::demo().snapshot();
        let first_spirv = compile_hlsl(&source, "main", "cs_6_0").unwrap().words;
        let first = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        let pipeline_count = renderer.pipelines.len();
        let prepared_ao_key = |renderer: &VulkanRenderer| {
            let prepared = renderer.prepared.as_ref().unwrap();
            let index = prepared
                .plan
                .passes
                .iter()
                .position(|pass| pass.id == "ao")
                .unwrap();
            prepared.pipeline_keys[index].clone()
        };
        let key = prepared_ao_key(&renderer);
        let first_counters = renderer.performance();
        assert_eq!(first_counters.record_pipeline_key_computations, 0);
        assert_eq!(
            first_counters.record_pipeline_key_cache_hits,
            renderer.prepared.as_ref().unwrap().plan.passes.len() as u64
        );
        renderer.prepare(&graph, &sources).unwrap();
        assert_eq!(
            renderer.pipelines.len(),
            pipeline_count,
            "Unchanged dependencies must reuse GPU pipelines"
        );
        std::fs::write(&child, child_source.replace("return 0.2", "return 0.8")).unwrap();
        let second_spirv = compile_hlsl(&source, "main", "cs_6_0").unwrap().words;
        assert_ne!(
            first_spirv, second_spirv,
            "DXC must consume changed nested include with identical inline text"
        );
        renderer.prepare(&graph, &sources).unwrap();
        let changed_key = prepared_ao_key(&renderer);
        assert_ne!(key, changed_key);
        assert_eq!(
            renderer.pipelines.len(),
            pipeline_count + 1,
            "Changed include needs a new compiled pipeline"
        );
        let second = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        let pixels = first
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(second.rgba.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            pixels > 100,
            "Changed nested include must change actual GPU pixels"
        );
        assert_eq!(
            sources["nested"], source,
            "Inline authored source remains byte-identical"
        );
        std::fs::write(&child, "this is invalid included HLSL\n").unwrap();
        let error = renderer.prepare(&graph, &sources).unwrap_err();
        let VulkanError::Pass { pass, source } = &error else {
            panic!("expected pass preparation context: {error}");
        };
        assert_eq!(pass, "ao");
        assert!(matches!(
            source.as_ref(),
            VulkanError::Shader(crate::ShaderError::Compile { status, .. }) if !status.success()
        ));
        assert!(error.to_string().contains("HLSL compilation failed"));
        let rejected = renderer.performance();
        for _ in 0..120 {
            renderer.rejected_inputs.as_mut().unwrap().checked = Instant::now();
            assert!(
                renderer
                    .render(
                        &scene,
                        Camera::default(),
                        160,
                        120,
                        &graph,
                        &sources,
                        &RenderOverrides::default()
                    )
                    .unwrap_err()
                    .to_string()
                    .contains("HLSL compilation failed")
            );
        }
        assert_eq!(
            renderer.performance().prepare_calls,
            rejected.prepare_calls,
            "failing hot reload must not compile on every UI frame"
        );
        assert_eq!(
            renderer.performance().pipeline_build_attempts,
            rejected.pipeline_build_attempts
        );
        renderer.rejected_inputs.as_mut().unwrap().checked =
            Instant::now() - INCLUDE_REFRESH_INTERVAL;
        assert!(
            renderer
                .render(
                    &scene,
                    Camera::default(),
                    160,
                    120,
                    &graph,
                    &sources,
                    &RenderOverrides::default()
                )
                .is_err()
        );
        assert_eq!(
            renderer.performance().pipeline_build_attempts,
            rejected.pipeline_build_attempts,
            "unchanged failed include bytes must not invoke DXC again after polling"
        );
        assert_eq!(
            prepared_ao_key(&renderer),
            changed_key,
            "last good GPU plan survives every rejected reload"
        );
        std::fs::write(&child, child_source.replace("return 0.2", "return 0.8")).unwrap();
        renderer.rejected_inputs.as_mut().unwrap().checked =
            Instant::now() - INCLUDE_REFRESH_INTERVAL;
        assert_eq!(
            renderer
                .render(
                    &scene,
                    Camera::default(),
                    160,
                    120,
                    &graph,
                    &sources,
                    &RenderOverrides::default()
                )
                .unwrap()
                .rgba,
            second.rgba,
            "Failed include candidate must retain valid pipeline behavior"
        );
        assert!(renderer.rejected_inputs.is_none());
        assert!(renderer.diagnostics().is_empty());
        std::fs::write(&child, child_source.replace("return 0.2", "return 0.6")).unwrap();
        renderer.prepared_inputs.as_mut().unwrap().2 = Instant::now() - INCLUDE_REFRESH_INTERVAL;
        let third = renderer
            .render(
                &scene,
                Camera::default(),
                160,
                120,
                &graph,
                &sources,
                &RenderOverrides::default(),
            )
            .unwrap();
        assert_ne!(
            third.rgba, second.rgba,
            "disk-only repair/change must reach real pixels without an inline edit"
        );
        assert!(renderer.performance().pipeline_build_attempts > rejected.pipeline_build_attempts);
    }
}
