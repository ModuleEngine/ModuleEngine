//! Installation metadata and the core renderer boundary for Vulkan.
use crate::VulkanError;

use crate::{
    RenderGraphValidator, RenderPath, ResidentScene, SceneInput, VulkanRenderer,
    module_descriptors, render_graph_targets, shader_dependency_revision_at,
};
use module_engine_core::{
    Camera, DeliverySourceKind, Frame, FrameRenderer, Graph, GraphDocument, ModuleDescriptor,
    ModuleRegistry, ModuleRole, Node, PortDescriptor, RenderControlTargets, RenderGraphPreset,
    RenderOverrides, RenderSubmission, RendererAdapter, RendererDelivery, RendererError,
    RendererPerformance, SceneSnapshot, SceneSync, SceneUpdate, TeamDeliveryTool,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
};

/// Install contracts and factories without opening a device or loading tools.
/// Each factory invocation owns a fresh backend, so background preparation
/// cannot block or reconfigure a previously accepted renderer.
pub fn install(registry: &mut ModuleRegistry, resource_root: &Path) -> Result<(), VulkanError> {
    for descriptor in module_descriptors() {
        let metadata = module_engine_core::CapabilityMetadata::new(
            &descriptor.label,
            &descriptor.description,
            module_engine_core::CapabilityOwner::Engine,
            module_engine_core::CapabilityKind::RenderPass,
            env!("CARGO_PKG_NAME"),
        )
        .configured_by([
            module_engine_core::CapabilityConfiguration::RenderGraph,
            module_engine_core::CapabilityConfiguration::HlslSource,
        ]);
        let id = descriptor.id.clone();
        registry
            .register_module(descriptor)
            .map_err(VulkanError::Registration)?;
        registry
            .describe_module(&id, metadata)
            .map_err(VulkanError::Registration)?;
    }
    registry
        .declare_delivery_source("gpu.custom", DeliverySourceKind::Hlsl)
        .map_err(VulkanError::Registration)?;
    let resource_root = resource_root.to_path_buf();
    registry
        .register_renderer_with_adapter(
            renderer_descriptor(),
            VulkanAdapter::new(resource_root.clone()),
            move |node, document| {
                Ok(Box::new(
                    VulkanFrameRenderer::new(&resource_root, node, document)
                        .map_err(RendererError::backend)?,
                ))
            },
        )
        .map_err(VulkanError::Registration)?;
    let descriptor = renderer_descriptor();
    registry
        .describe_module(
            "render.vulkan",
            module_engine_core::CapabilityMetadata::new(
                &descriptor.label,
                &descriptor.description,
                module_engine_core::CapabilityOwner::Engine,
                module_engine_core::CapabilityKind::Renderer,
                env!("CARGO_PKG_NAME"),
            )
            .configured_by([
                module_engine_core::CapabilityConfiguration::RootGraph,
                module_engine_core::CapabilityConfiguration::RenderGraph,
            ]),
        )
        .map_err(VulkanError::Registration)
}

fn renderer_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        id: "render.vulkan".into(),
        label: "Vulkan renderer".into(),
        description:
            "Editable Vulkan graphics/compute passes compiled from HLSL. Inspect the nested graph."
                .into(),
        inputs: vec![
            PortDescriptor {
                name: "scene".into(),
                data_type: "Scene3D".into(),
                required: true,
            },
            PortDescriptor {
                name: "commands".into(),
                data_type: "RenderCommands".into(),
                required: false,
            },
        ],
        outputs: vec![PortDescriptor {
            name: "frame".into(),
            data_type: "Frame3D".into(),
            required: false,
        }],
        properties: vec![],
        roles: vec![ModuleRole::Renderer, ModuleRole::RenderComponents],
    }
}

fn renderer_graph(node: &Node) -> Result<&Graph, VulkanError> {
    if !node.params.is_null()
        && !node
            .params
            .as_object()
            .is_some_and(|params| params.is_empty())
    {
        return Err(VulkanError::Graph(
            "Vulkan module parameters are declared in its passes; outer parameters must be empty"
                .into(),
        ));
    }
    node.subgraph
        .as_deref()
        .ok_or_else(|| VulkanError::Graph("Vulkan renderer needs a pass graph".into()))
}

/// Cheap metadata remains available even when the first shader candidate fails.
#[derive(Clone, Debug)]
pub struct VulkanAdapter {
    resource_root: PathBuf,
}

impl VulkanAdapter {
    pub fn new(resource_root: PathBuf) -> Self {
        Self { resource_root }
    }
}

struct MaterialStudioRenderer {
    backend: VulkanRenderer,
    graph: Graph,
}

impl FrameRenderer for MaterialStudioRenderer {
    fn render(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError> {
        let mut overrides = overrides.clone();
        for pass in &self.graph.nodes {
            if crate::builtin_pass_role(&pass.module) == Some(crate::PassRole::AmbientOcclusion) {
                overrides.enabled.insert(pass.id.clone(), false);
            }
        }
        self.backend
            .render(
                scene,
                camera,
                width,
                height,
                &self.graph,
                &BTreeMap::new(),
                &overrides,
            )
            .map_err(RendererError::backend)
    }

    fn backend_name(&self) -> &str {
        self.backend.device_name()
    }
}

const TEAM_DXC_FILES: &[&str] = &[
    #[cfg(windows)]
    "tools/dxc/dxc.exe",
    #[cfg(windows)]
    "tools/dxc/dxcompiler.dll",
    #[cfg(windows)]
    "tools/dxc/dxil.dll",
    #[cfg(windows)]
    "tools/dxc/LICENSE-MS.txt",
    #[cfg(windows)]
    "tools/dxc/LICENSE-LLVM.txt",
    #[cfg(target_os = "linux")]
    "tools/dxc/bin/dxc",
    #[cfg(target_os = "linux")]
    "tools/dxc/lib/libdxcompiler.so",
];

impl RendererAdapter for VulkanAdapter {
    fn default_graph(&self) -> Option<Graph> {
        Some(crate::default_graph(RenderPath::Deferred))
    }

    fn graph_presets(&self) -> &'static [RenderGraphPreset] {
        &[
            RenderGraphPreset {
                id: "forward",
                label: "GPU Forward",
                build: || crate::default_graph(RenderPath::Forward),
            },
            RenderGraphPreset {
                id: "deferred",
                label: "GPU Deferred",
                build: || crate::default_graph(RenderPath::Deferred),
            },
        ]
    }

    fn prepares_in_background(&self) -> bool {
        true
    }

    fn create_material_preview(&self) -> Result<Option<Box<dyn FrameRenderer>>, RendererError> {
        Ok(Some(Box::new(MaterialStudioRenderer {
            backend: VulkanRenderer::new_at(self.resource_root.clone())
                .map_err(RendererError::backend)?,
            graph: crate::default_graph(RenderPath::Forward),
        })))
    }

    fn delivery(&self) -> RendererDelivery {
        RendererDelivery {
            shader_cache: Some(".spirv"),
            bake_textures: true,
            team_tools: &[TeamDeliveryTool {
                directory: "tools/dxc",
                required_files: TEAM_DXC_FILES,
            }],
        }
    }

    fn precompile_delivery(
        &self,
        node: &Node,
        document: &GraphDocument,
        destination: &Path,
    ) -> Result<(), RendererError> {
        crate::precompile_graph_at(
            renderer_graph(node).map_err(RendererError::backend)?,
            &document.shader_sources,
            &self.resource_root,
            destination,
        )
        .map(|_| ())
        .map_err(RendererError::backend)
    }

    fn validate_delivery(
        &self,
        node: &Node,
        root: &std::path::Path,
        files: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), RendererError> {
        crate::compiler::validate_delivery(
            renderer_graph(node).map_err(RendererError::backend)?,
            root,
            files,
        )
        .map_err(RendererError::backend)
    }

    fn dependency_revision(
        &self,
        node: &Node,
        document: &GraphDocument,
    ) -> Result<u64, RendererError> {
        shader_dependency_revision_at(
            renderer_graph(node).map_err(RendererError::backend)?,
            &document.shader_sources,
            &self.resource_root,
        )
        .map_err(RendererError::backend)
    }

    fn control_targets(
        &self,
        node: &Node,
        _document: &GraphDocument,
    ) -> Result<Option<RenderControlTargets>, RendererError> {
        let (controls, resources) =
            render_graph_targets(renderer_graph(node).map_err(RendererError::backend)?);
        Ok(Some(RenderControlTargets {
            controls,
            resources,
        }))
    }

    fn validate_controls(
        &self,
        node: &Node,
        _document: &GraphDocument,
        controls: &RenderOverrides,
    ) -> Result<(), RendererError> {
        renderer_graph(node)
            .and_then(RenderGraphValidator::new)
            .and_then(|validator| validator.validate(controls))
            .map_err(RendererError::backend)
    }
}

/// Configuration belongs to the wrapper; reusable pipelines belong to its
/// backend. A synchronous candidate may share the latter without selecting the
/// candidate graph before the host publishes it.
struct VulkanFrameRenderer {
    backend: Arc<Mutex<VulkanRenderer>>,
    graph: Graph,
    sources: BTreeMap<String, String>,
    name: String,
    pending: Option<(u64, Arc<AtomicBool>)>,
    busy_skips: u64,
    frame_profiling: bool,
    deferred_skinning: bool,
    scene: ResidentScene,
}

impl VulkanFrameRenderer {
    fn new(
        resource_root: &Path,
        node: &Node,
        document: &GraphDocument,
    ) -> Result<Self, VulkanError> {
        let graph = renderer_graph(node)?;
        RenderGraphValidator::new(graph)?.validate(&RenderOverrides::default())?;
        let mut backend = VulkanRenderer::new_at(resource_root.to_path_buf())?;
        backend.prepare(graph, &document.shader_sources)?;
        let name = format!("Vulkan / {}", backend.device_name());
        let deferred_skinning = backend.capabilities().gpu_frustum_culling;
        Ok(Self {
            backend: Arc::new(Mutex::new(backend)),
            graph: graph.clone(),
            sources: document.shader_sources.clone(),
            name,
            pending: None,
            busy_skips: 0,
            frame_profiling: false,
            deferred_skinning,
            scene: ResidentScene::default(),
        })
    }
    fn submit(
        &mut self,
        snapshot: Option<&SceneSnapshot>,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, RendererError> {
        if self.pending.is_some() {
            self.busy_skips += 1;
            return Ok(RenderSubmission::Busy);
        }
        let mut backend = match self.backend.try_lock() {
            Ok(backend) => backend,
            Err(TryLockError::WouldBlock) => {
                self.busy_skips += 1;
                return Ok(RenderSubmission::Busy);
            }
            Err(_) => return Err(RendererError::Unavailable("Vulkan device lock is poisoned")),
        };
        backend.set_frame_profiling(self.frame_profiling);
        let submitted = backend
            .render_scene_presented(
                match snapshot {
                    Some(scene) => SceneInput::Snapshot(scene),
                    None => SceneInput::Retained(&mut self.scene),
                },
                camera,
                width,
                height,
                &self.graph,
                &self.sources,
                overrides,
            )
            .map_err(RendererError::backend)?;
        if let RenderSubmission::Pending(ticket) = submitted {
            let cancel = backend
                .cancellation(ticket)
                .expect("accepted producer owns a cancellation flag");
            self.pending = Some((ticket, cancel));
        }
        Ok(submitted)
    }
}
impl Drop for VulkanFrameRenderer {
    fn drop(&mut self) {
        // Candidate replacement cannot steal another wrapper's completion, and
        // never takes a device lock or waits for the abandoned producer work.
        if let Some((_, cancelled)) = &self.pending {
            cancelled.store(true, Ordering::Release);
        }
    }
}

impl FrameRenderer for VulkanFrameRenderer {
    fn scene_sync(&self) -> SceneSync {
        self.scene.sync()
    }

    fn supports_deferred_skinning(&self) -> bool {
        self.deferred_skinning
    }

    fn set_deformed_objects(&mut self, objects: &std::collections::BTreeSet<u64>) -> bool {
        self.scene.set_deformed_objects(objects);
        true
    }

    fn update_scene(&mut self, update: SceneUpdate<'_>) -> Result<(), RendererError> {
        self.scene.apply(update).map_err(RendererError::Scene)
    }

    fn render_retained(
        &mut self,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError> {
        let mut backend = self
            .backend
            .try_lock()
            .map_err(|_| RendererError::Preparing)?;
        backend.set_frame_profiling(self.frame_profiling);
        backend
            .render_scene(
                SceneInput::Retained(&mut self.scene),
                camera,
                width,
                height,
                &self.graph,
                &self.sources,
                overrides,
            )
            .map_err(RendererError::backend)
    }

    fn render_retained_presented(
        &mut self,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, RendererError> {
        self.submit(None, camera, width, height, overrides)
    }

    fn render(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<Frame, RendererError> {
        let mut backend = self
            .backend
            .try_lock()
            .map_err(|_| RendererError::Preparing)?;
        backend.set_frame_profiling(self.frame_profiling);
        backend
            .render(
                scene,
                camera,
                width,
                height,
                &self.graph,
                &self.sources,
                overrides,
            )
            .map_err(RendererError::backend)
    }

    fn backend_name(&self) -> &str {
        &self.name
    }

    fn set_presentation_target(
        &mut self,
        target: Option<Arc<dyn module_engine_core::PresentationTarget>>,
    ) -> Result<(), RendererError> {
        if let Some(window) = target
            .as_ref()
            .and_then(|t| t.as_any().downcast_ref::<crate::WindowTarget>())
        {
            let mut backend = self
                .backend
                .lock()
                .map_err(|_| RendererError::Unavailable("Vulkan device lock is poisoned"))?;
            backend
                .set_window_target(window)
                .map_err(RendererError::backend)?;
            self.name = format!("Vulkan / {}", backend.device_name());
            return Ok(());
        }
        if target.is_some() {
            return Err(RendererError::Unsupported(
                "Vulkan renderer requires a same-device window target",
            ));
        }
        let mut backend = self
            .backend
            .lock()
            .map_err(|_| RendererError::Unavailable("Vulkan device lock is poisoned"))?;
        backend
            .clear_window_target()
            .map_err(RendererError::backend)?;
        self.name = format!("Vulkan / {}", backend.device_name());
        Ok(())
    }

    fn render_presented(
        &mut self,
        scene: &SceneSnapshot,
        camera: Camera,
        width: usize,
        height: usize,
        overrides: &RenderOverrides,
    ) -> Result<RenderSubmission, RendererError> {
        self.submit(Some(scene), camera, width, height, overrides)
    }

    fn poll_presented(&mut self, ticket: u64) -> Result<Option<Frame>, RendererError> {
        self.poll_presented_for(ticket, std::time::Duration::ZERO)
    }

    fn poll_presented_for(
        &mut self,
        ticket: u64,
        timeout: std::time::Duration,
    ) -> Result<Option<Frame>, RendererError> {
        let Some((owned, _)) = &self.pending else {
            return Ok(None);
        };
        if *owned != ticket {
            return Err(RendererError::Unavailable(
                "GPU presentation ticket belongs to another renderer request",
            ));
        }
        let mut backend = match self.backend.try_lock() {
            Ok(backend) => backend,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(_) => return Err(RendererError::Unavailable("Vulkan device lock is poisoned")),
        };
        let completed = backend
            .poll_presented_for(ticket, timeout)
            .map_err(RendererError::backend)?;
        if backend.cancellation(ticket).is_none() {
            self.pending = None;
        }
        Ok(completed)
    }

    fn discard_presented(&mut self, ticket: u64) -> Result<(), RendererError> {
        if let Some((owned, cancelled)) = &self.pending {
            if *owned != ticket {
                return Err(RendererError::Unavailable(
                    "GPU presentation ticket belongs to another renderer request",
                ));
            }
            cancelled.store(true, Ordering::Release);
            self.pending = None;
        }
        Ok(())
    }

    fn performance(&self) -> RendererPerformance {
        let mut performance = self
            .backend
            .lock()
            .map(|backend| backend.performance())
            .unwrap_or_default();
        performance.gpu_busy_skips += self.busy_skips;
        performance
    }

    fn set_detailed_stats(&mut self, enabled: bool) {
        if let Ok(mut backend) = self.backend.lock() {
            backend.set_detailed_stats(enabled);
        }
    }
    fn set_frame_profiling(&mut self, enabled: bool) {
        self.frame_profiling = enabled;
    }

    fn prepare_candidate(
        &mut self,
        node: &Node,
        document: &GraphDocument,
    ) -> Result<Option<Box<dyn FrameRenderer>>, RendererError> {
        let graph = renderer_graph(node).map_err(RendererError::backend)?;
        RenderGraphValidator::new(graph)
            .and_then(|validator| validator.validate(&RenderOverrides::default()))
            .map_err(RendererError::backend)?;
        self.backend
            .lock()
            .map_err(|_| RendererError::Unavailable("Vulkan device lock is poisoned"))?
            .prepare(graph, &document.shader_sources)
            .map_err(RendererError::backend)?;
        Ok(Some(Box::new(Self {
            backend: self.backend.clone(),
            graph: graph.clone(),
            sources: document.shader_sources.clone(),
            name: self.name.clone(),
            pending: None,
            busy_skips: 0,
            frame_profiling: self.frame_profiling,
            deferred_skinning: self.deferred_skinning,
            scene: ResidentScene::default(),
        })))
    }

    fn validate_overrides(&self, overrides: &RenderOverrides) -> Result<(), RendererError> {
        RenderGraphValidator::new(&self.graph)
            .and_then(|validator| validator.validate(overrides))
            .map_err(RendererError::backend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RenderPath, custom_compute_manifest, default_graph, demo_custom_compute_source};
    use module_engine_core::{ObjectsWorld, WorldKind, WorldProvider, demo_document, make_node};
    use serde_json::json;

    fn document() -> GraphDocument {
        let mut document = demo_document(WorldKind::Ecs);
        let renderer = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "render.vulkan".into();
        renderer.subgraph = Some(Box::new(default_graph(RenderPath::Forward)));
        document
    }

    fn node(document: &GraphDocument) -> &Node {
        document
            .root
            .nodes
            .iter()
            .find(|node| node.id == "renderer")
            .unwrap()
    }

    fn custom_document(source: String) -> GraphDocument {
        let mut document = document();
        let graph = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        let ao = graph.nodes.iter_mut().find(|node| node.id == "ao").unwrap();
        ao.module = "gpu.custom".into();
        ao.params = json!({
            "source_id":"adapter-test",
            "manifest":custom_compute_manifest(),
            "gain":1.0,
        });
        graph
            .edges
            .retain(|edge| edge.to_node != "ao" || edge.to_port == "color");
        document
            .shader_sources
            .insert("adapter-test".into(), source);
        document
    }

    #[test]
    fn installation_metadata_and_invalid_factory_inputs_need_no_gpu_or_tool_root() {
        let absent = std::env::temp_dir().join("module-engine-absent-vulkan-adapter-root");
        let mut registry = ModuleRegistry::builtin();
        install(&mut registry, &absent).unwrap();
        let document = custom_document("#include \"missing.hlsli\"\ninvalid HLSL".into());
        let adapter = registry.renderer_adapter("render.vulkan").unwrap();
        let delivery = adapter.delivery();
        assert_eq!(delivery.shader_cache, Some(".spirv"));
        assert!(delivery.bake_textures);
        assert_eq!(delivery.team_tools[0].directory, "tools/dxc");
        assert_eq!(
            registry.delivery_source("gpu.custom"),
            Some(DeliverySourceKind::Hlsl)
        );
        adapter
            .validate_controls(node(&document), &document, &RenderOverrides::default())
            .unwrap();
        assert!(
            adapter
                .dependency_revision(node(&document), &document)
                .is_err()
        );
        let targets = adapter
            .control_targets(node(&document), &document)
            .unwrap()
            .unwrap();
        assert!(targets.controls.contains("ao"));
        assert!(targets.resources.contains("ao.color"));

        let mut unknown = RenderOverrides::default();
        unknown.enabled.insert("fresh-unknown-pass".into(), false);
        let error = adapter
            .validate_controls(node(&document), &document, &unknown)
            .unwrap_err();
        assert!(
            matches!(
                std::error::Error::source(&error)
                    .and_then(|cause| cause.downcast_ref::<VulkanError>()),
                Some(VulkanError::Overrides(_))
            ),
            "{error:?}"
        );
        let mut bad_node = node(&document).clone();
        bad_node.params = json!({"unrecognized":1});
        let error = registry
            .create_renderer(&bad_node, &document)
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("outer parameters must be empty"),
            "{error}"
        );
        assert!(
            matches!(
                std::error::Error::source(&error)
                    .and_then(|cause| cause.downcast_ref::<VulkanError>()),
                Some(VulkanError::Graph(_))
            ),
            "{error:?}"
        );
        bad_node.params = json!({});
        bad_node.subgraph = None;
        let error = registry
            .create_renderer(&bad_node, &document)
            .err()
            .unwrap();
        assert!(error.to_string().contains("needs a pass graph"), "{error}");
    }

    #[test]
    fn configuration_key_ignores_only_presentation_and_tracks_all_consumed_sources() {
        let adapter = VulkanAdapter::new(PathBuf::from("unused"));
        let document = document();
        let original = node(&document);
        let key = adapter.configuration_key(original, &document);
        let mut layout = original.clone();
        layout.label = "renamed".into();
        layout.position = [888., 42.];
        let pass = &mut layout.subgraph.as_mut().unwrap().nodes[1];
        pass.label = "changed pass label".into();
        pass.position = [-99., 60.];
        assert_eq!(key, adapter.configuration_key(&layout, &document));
        pass_parameter(&mut layout, "tonemap", "exposure", json!(0.2));
        assert_ne!(key, adapter.configuration_key(&layout, &document));
        let mut unknown_parameter = original.clone();
        unknown_parameter.params = json!({"unknown":1});
        assert_ne!(
            key,
            adapter.configuration_key(&unknown_parameter, &document)
        );
        let mut sources = document.clone();
        sources
            .shader_sources
            .insert("new-source".into(), "different HLSL".into());
        assert_ne!(key, adapter.configuration_key(original, &sources));

        let mut custom = original.clone();
        custom.subgraph.as_mut().unwrap().nodes.push(make_node(
            "custom",
            "gpu.custom",
            "Custom",
            [0., 0.],
            json!({"source_id":"effect"}),
        ));
        let before = adapter.configuration_key(&custom, &document);
        custom
            .subgraph
            .as_mut()
            .unwrap()
            .nodes
            .last_mut()
            .unwrap()
            .position = [1., 2.];
        assert_eq!(before, adapter.configuration_key(&custom, &document));
        custom
            .subgraph
            .as_mut()
            .unwrap()
            .nodes
            .last_mut()
            .unwrap()
            .params["source_id"] = json!("another-effect");
        assert_ne!(before, adapter.configuration_key(&custom, &document));
    }

    fn pass_parameter(node: &mut Node, pass: &str, name: &str, value: serde_json::Value) {
        node.subgraph
            .as_mut()
            .unwrap()
            .nodes
            .iter_mut()
            .find(|node| node.id == pass)
            .unwrap()
            .params[name] = value;
    }

    #[test]
    fn dependency_metadata_observes_missing_repaired_and_changed_include_bytes() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let relative = format!(
            ".work/vulkan-adapter-dependency-{}.hlsli",
            std::process::id()
        );
        std::fs::create_dir_all(root.join(".work")).unwrap();
        let header = root.join(&relative);
        if header.exists() {
            std::fs::remove_file(&header).unwrap();
        }
        let adapter = VulkanAdapter::new(root);
        let document = custom_document(format!(
            "#include \"{relative}\"\n{}",
            demo_custom_compute_source()
        ));
        assert!(
            adapter
                .dependency_revision(node(&document), &document)
                .is_err()
        );
        std::fs::write(&header, "float adapter_gain() { return 0.2; }\n").unwrap();
        let repaired = adapter
            .dependency_revision(node(&document), &document)
            .unwrap();
        assert_eq!(
            repaired,
            adapter
                .dependency_revision(node(&document), &document)
                .unwrap()
        );
        std::fs::write(&header, "float adapter_gain() { return 0.8; }\n").unwrap();
        assert_ne!(
            repaired,
            adapter
                .dependency_revision(node(&document), &document)
                .unwrap()
        );
        std::fs::remove_file(&header).unwrap();
        assert!(
            adapter
                .dependency_revision(node(&document), &document)
                .is_err()
        );
    }

    #[test]
    fn factories_isolate_devices_and_sync_candidates_share_cache_without_selecting_configuration() {
        crate::requires_capabilities!(Vulkan, Dxc);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let document = document();
        let mut registry = ModuleRegistry::builtin();
        install(&mut registry, &root).unwrap();
        let mut accepted = registry
            .create_renderer(node(&document), &document)
            .unwrap();
        let independent = registry
            .create_renderer(node(&document), &document)
            .unwrap();
        let scene = ObjectsWorld::demo().snapshot();
        let render = |renderer: &mut dyn FrameRenderer| {
            renderer
                .render(
                    &scene,
                    Camera::default(),
                    96,
                    64,
                    &RenderOverrides::default(),
                )
                .unwrap()
        };
        let baseline = render(accepted.as_mut());
        assert_eq!(accepted.performance().render_calls, 1);
        assert_eq!(
            independent.performance().render_calls,
            0,
            "registered factories cannot share a backend"
        );
        drop(independent);
        let before = accepted.performance();
        let mut changed = node(&document).clone();
        pass_parameter(&mut changed, "tonemap", "exposure", json!(0.2));
        let mut candidate = accepted
            .prepare_candidate(&changed, &document)
            .unwrap()
            .unwrap();
        assert_eq!(
            accepted.performance().pipeline_creations,
            before.pipeline_creations,
            "parameter-only candidate reuses compiled pipelines"
        );
        let changed_frame = render(candidate.as_mut());
        assert_ne!(baseline.rgba, changed_frame.rgba);
        assert_eq!(
            accepted.performance().render_calls,
            candidate.performance().render_calls,
            "synchronous candidate shares actual cache counters"
        );
        assert_eq!(
            baseline.rgba,
            render(accepted.as_mut()).rgba,
            "unpublished candidate cannot select the accepted graph"
        );
        let rejected = custom_document("invalid HLSL which cannot compile".into());
        assert!(
            accepted
                .prepare_candidate(node(&rejected), &rejected)
                .is_err()
        );
        assert_eq!(
            baseline.rgba,
            render(accepted.as_mut()).rgba,
            "failed candidate retains accepted configuration"
        );
    }
}
