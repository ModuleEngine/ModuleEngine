//! Executable renderer boundary. The core never owns a graphics API device.

use crate::{
    Camera, Frame, Graph, GraphDocument, ModuleRegistry, Node, RenderOverrides, SceneSnapshot,
    render_scene,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};

/// Measured cumulative work. Unsupported backend operations remain zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RendererPerformance {
    pub mesh_upload_bytes: u64,
    pub instance_upload_bytes: u64,
    pub material_row_upload_bytes: u64,
    pub render_calls: u64,
    pub prepare_calls: u64,
    pub plan_builds: u64,
    pub plan_cache_hits: u64,
    pub rejected_cache_hits: u64,
    pub pipeline_creations: u64,
    pub pipeline_build_attempts: u64,
    /// Roots hashed during completed graph command recording.
    pub record_pipeline_key_computations: u64,
    /// Recorded passes that used a key from the prepared graph.
    pub record_pipeline_key_cache_hits: u64,
    pub prepare_ns: u64,
    /// Actual pixel bytes mapped/copied to CPU by explicit render/readback.
    pub cpu_readback_bytes: u64,
    /// Successful GPU-resident producer frames, excluding skipped pool rents.
    pub gpu_presentation_frames: u64,
    pub gpu_presentation_bytes: u64,
    /// Accepted native producer submissions, distinct from completed frames.
    pub gpu_submissions: u64,
    /// Nonblocking native producer completion status checks.
    pub gpu_completion_polls: u64,
    /// Native requests rejected before submission because resources are busy.
    pub gpu_busy_skips: u64,
}

/// Adapter-discovered stable identities, independent of graphics API handles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderControlTargets {
    pub controls: BTreeSet<String>,
    pub resources: BTreeSet<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RendererError {
    #[error("No renderer registered for '{0}'")]
    MissingRenderer(String),
    #[error("{0}")]
    Unsupported(&'static str),
    #[error("{0}")]
    Unavailable(&'static str),
    #[error("GPU is preparing a new configuration; showing the last frame")]
    Preparing,
    #[error("{0}")]
    Scene(String),
    #[error("{0}")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

impl RendererError {
    pub fn backend(error: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Backend(Box::new(error))
    }
}

// Existing application and report APIs format errors at their text boundary.
impl From<RendererError> for String {
    fn from(error: RendererError) -> Self {
        error.to_string()
    }
}

/// Files supplied by the Full backend for this renderer's Team authoring tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct TeamDeliveryTool {
    pub directory: &'static str,
    pub required_files: &'static [&'static str],
}

/// Requirements for delivering the selected renderer to Team and Player.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RendererDelivery {
    pub shader_cache: Option<&'static str>,
    pub bake_textures: bool,
    pub team_tools: &'static [TeamDeliveryTool],
}

/// A renderer-owned, device-independent starting graph.
pub struct RenderGraphPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub build: fn() -> Graph,
}

/// Cheap installation metadata available even when device preparation fails.
pub trait RendererAdapter: Send + Sync {
    fn default_graph(&self) -> Option<Graph> {
        None
    }

    /// A renderer with authored passes and root-level path selection.
    fn graph_presets(&self) -> &'static [RenderGraphPreset] {
        &[]
    }

    fn prepares_in_background(&self) -> bool {
        false
    }

    /// Offscreen renderer configured for an isolated material studio.
    fn create_material_preview(&self) -> Result<Option<Box<dyn FrameRenderer>>, RendererError> {
        Ok(None)
    }

    fn delivery(&self) -> RendererDelivery {
        RendererDelivery::default()
    }

    fn precompile_delivery(
        &self,
        _node: &Node,
        _document: &GraphDocument,
        _destination: &std::path::Path,
    ) -> Result<(), RendererError> {
        Err(RendererError::Unsupported(
            "Renderer does not precompile shaders for delivery",
        ))
    }

    fn configuration_key(&self, node: &Node, document: &GraphDocument) -> Value {
        json!({"node":renderer_node_configuration(node),"shader_sources":document.shader_sources})
    }
    /// Installed metadata is available for adapters with registry-aware keys.
    fn configuration_key_with_registry(
        &self,
        node: &Node,
        document: &GraphDocument,
        registry: &ModuleRegistry,
    ) -> Value {
        let mut node = node.clone();
        strip_script_layout(&mut node, registry);
        self.configuration_key(&node, document)
    }

    fn dependency_revision(
        &self,
        _node: &Node,
        _document: &GraphDocument,
    ) -> Result<u64, RendererError> {
        Ok(0)
    }
    fn control_targets(
        &self,
        _node: &Node,
        _document: &GraphDocument,
    ) -> Result<Option<RenderControlTargets>, RendererError> {
        Ok(None)
    }
    /// No device creation, shader compilation or live configuration mutation.
    fn validate_controls(
        &self,
        _node: &Node,
        _document: &GraphDocument,
        controls: &RenderOverrides,
    ) -> Result<(), RendererError> {
        reject_unsupported_controls(controls)
    }

    fn validate_controls_with_registry(
        &self,
        node: &Node,
        document: &GraphDocument,
        controls: &RenderOverrides,
        _registry: &ModuleRegistry,
    ) -> Result<(), RendererError> {
        self.validate_controls(node, document, controls)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DefaultRendererAdapter;
impl RendererAdapter for DefaultRendererAdapter {}

/// Executable node JSON with exactly the graph presentation exclusions used by
/// Graph::execution_eq, shared by source renderer adapters.
pub fn renderer_node_configuration(node: &Node) -> Value {
    fn normalize_canvas(node: &mut Node) {
        node.label.clear();
        node.position = [0.; 2];
        if let Some(graph) = &mut node.subgraph {
            for child in &mut graph.nodes {
                normalize_canvas(child);
            }
        }
    }
    let mut node = node.clone();
    strip_script_layout(&mut node, ModuleRegistry::builtin_ref());
    normalize_canvas(&mut node);
    serde_json::to_value(node).expect("Node contains portable JSON")
}

fn strip_script_layout(node: &mut Node, registry: &ModuleRegistry) {
    if registry.script_mode(&node.module).is_some()
        && let Some(params) = node.params.as_object_mut()
    {
        params.remove("code_layout");
        params.remove("code_layout_keys");
    }
    if let Some(graph) = &mut node.subgraph {
        for child in &mut graph.nodes {
            strip_script_layout(child, registry);
        }
    }
}

fn reject_unsupported_controls(controls: &RenderOverrides) -> Result<(), RendererError> {
    if controls.parameters.is_empty()
        && controls.enabled.is_empty()
        && controls.resource_commands.is_empty()
    {
        Ok(())
    } else {
        Err(RendererError::Unsupported(
            "This renderer does not implement portable render controls",
        ))
    }
}

/// Admission of one native presentation request. A pending ticket means the
/// renderer accepted the request and owns its resources through actual GPU
/// completion, even if publication is discarded. Busy admits no work and
/// consumes no one-shot commands.
#[derive(Debug)]
pub enum RenderSubmission {
    Ready(Frame),
    Pending(u64),
    Busy,
}

/// A compiled-in rendering module with an API-independent scene/control input.
/// A host may share one device between candidates, but each candidate owns its
/// graph configuration. Returning an error allows the host to retain the last
/// working configuration rather than silently display a fabricated frame.
pub trait FrameRenderer: Send {
    fn render(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError>;

    /// Optional retained scene input; synchronization is independent of GPU
    /// submission. Busy, cancellation and polling do not acknowledge a delta.
    fn scene_sync(&self) -> crate::SceneSync {
        crate::SceneSync::SnapshotOnly
    }

    /// Accept bind geometry and a joint palette in retained scene updates.
    fn supports_deferred_skinning(&self) -> bool {
        false
    }

    /// Classify CPU-posed object groups before synchronizing the scene. Returning
    /// false requests the full posed snapshot for this presentation.
    fn set_deformed_objects(&mut self, objects: &BTreeSet<u64>) -> bool {
        objects.is_empty()
    }

    fn update_scene(&mut self, _update: crate::SceneUpdate<'_>) -> Result<(), RendererError> {
        Err(RendererError::Unsupported(
            "Renderer does not support retained scene input",
        ))
    }

    fn render_retained(
        &mut self,
        _camera: Camera,
        _width: usize,
        _height: usize,
        _overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError> {
        Err(RendererError::Unsupported(
            "Renderer does not support retained scene input",
        ))
    }

    fn render_retained_presented(
        &mut self,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, RendererError> {
        self.render_retained(camera, width, height, overrides)
            .map(RenderSubmission::Ready)
    }

    /// Install a typed native endpoint. CPU/software renderers need no endpoint.
    /// Unsupported GPU endpoints must be reported by their rendering module.
    fn set_presentation_target(
        &mut self,
        _target: Option<Arc<dyn crate::PresentationTarget>>,
    ) -> Result<(), RendererError> {
        Ok(())
    }

    /// Native display output. Busy submits no work. Pending accepts the frozen
    /// request, including its one-shot commands; only polling publishes a frame.
    /// The explicit `render` contract remains CPU-readable for tools/capture.
    fn render_presented(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, RendererError> {
        self.render(scene, camera, width, height, overrides)
            .map(RenderSubmission::Ready)
    }

    /// Check one accepted request without waiting or admitting new GPU work.
    /// A completed frame is returned once and belongs to the ticket's inputs.
    fn poll_presented(&mut self, _ticket: u64) -> Result<Option<Frame>, RendererError> {
        Err(RendererError::Unsupported(
            "This renderer has no pending presentation ticket",
        ))
    }

    /// Give an outstanding ticket up to this long to become publishable.
    /// Backends with a completion signal can return as soon as it fires.
    fn poll_presented_for(
        &mut self,
        ticket: u64,
        timeout: std::time::Duration,
    ) -> Result<Option<Frame>, RendererError> {
        let frame = self.poll_presented(ticket)?;
        if frame.is_none() && !timeout.is_zero() {
            std::thread::sleep(timeout);
        }
        Ok(frame)
    }

    /// Abandon publication without waiting. Native resources remain owned by
    /// the backend until actual GPU completion; discard is never completion.
    fn discard_presented(&mut self, _ticket: u64) -> Result<(), RendererError> {
        Ok(())
    }

    fn backend_name(&self) -> &str;
    fn performance(&self) -> RendererPerformance {
        RendererPerformance::default()
    }
    fn set_detailed_stats(&mut self, _enabled: bool) {}
    /// Profile future submissions. In-flight and completed frames keep their
    /// original capture state regardless of later requests.
    fn set_frame_profiling(&mut self, _enabled: bool) {}
    /// Return a separate configuration sharing reusable caches if supported.
    /// Cache warming must not change the active configuration on rejection.
    /// None asks the host to call its registered isolated factory instead.
    fn prepare_candidate(
        &mut self,
        _node: &Node,
        _document: &GraphDocument,
    ) -> Result<Option<Box<dyn FrameRenderer>>, RendererError> {
        Ok(None)
    }
    fn validate_overrides(&self, overrides: &RenderOverrides) -> Result<(), RendererError> {
        reject_unsupported_controls(overrides)
    }
}

pub struct SoftwareRenderer;

pub(crate) struct SoftwareRendererAdapter;
impl RendererAdapter for SoftwareRendererAdapter {
    fn default_graph(&self) -> Option<Graph> {
        Some(crate::software3d_graph())
    }

    fn validate_controls(
        &self,
        node: &Node,
        document: &GraphDocument,
        controls: &RenderOverrides,
    ) -> Result<(), RendererError> {
        self.validate_controls_with_registry(
            node,
            document,
            controls,
            ModuleRegistry::builtin_ref(),
        )
    }

    fn validate_controls_with_registry(
        &self,
        node: &Node,
        _: &GraphDocument,
        controls: &RenderOverrides,
        registry: &ModuleRegistry,
    ) -> Result<(), RendererError> {
        crate::runtime::validate_software_renderer(node, registry)
            .map_err(RendererError::backend)?;
        reject_unsupported_controls(controls)
    }
}

impl FrameRenderer for SoftwareRenderer {
    fn render(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        _overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError> {
        Ok(render_scene(scene, width, height, camera))
    }

    fn backend_name(&self) -> &str {
        "CPU / Software3D"
    }
}
