//! Background renderer candidates, separate from simulation state.
use crate::activity::{ActivitySnapshot, BuildProgress};
use crate::game_host::ShaderDependencyWatch;
use module_engine_core::{GraphDocument, ModuleRegistry, PresentationTarget, Runtime};
use module_engine_jobs::{JobLease, spawn_job};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};
// A queued accepted result can own a worker/renderer. Move the receiver itself
// off the UI, so closing a panel never drops that result or joins it there.
struct DeferredReceiver<T: Send + 'static>(Option<mpsc::Receiver<T>>);
impl<T: Send + 'static> From<mpsc::Receiver<T>> for DeferredReceiver<T> {
    fn from(receiver: mpsc::Receiver<T>) -> Self {
        Self(Some(receiver))
    }
}
impl<T: Send + 'static> std::ops::Deref for DeferredReceiver<T> {
    type Target = mpsc::Receiver<T>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("live background receiver")
    }
}
impl<T: Send + 'static> Drop for DeferredReceiver<T> {
    fn drop(&mut self) {
        if let Some(receiver) = self.0.take() {
            let _ = spawn_job(move |_| drop(receiver));
        }
    }
}

struct PreviewJob {
    document: GraphDocument,
    backend_root: PathBuf,
    dependencies: ShaderDependencyWatch,
    _job: Option<JobLease>,
    receiver: DeferredReceiver<Result<Runtime, String>>,
}

struct PreviewAttempt {
    document: GraphDocument,
    backend_root: PathBuf,
    dependencies: ShaderDependencyWatch,
}

pub struct PreviewBuilder {
    pending: Option<PreviewJob>,
    latest: Option<GraphDocument>,
    pub error: Option<String>,
    progress: Option<BuildProgress>,
    awaiting_acceptance: Option<PreviewAttempt>,
    rejected: Option<PreviewAttempt>,
    presentation_target: Option<Arc<dyn PresentationTarget>>,
}

impl PreviewBuilder {
    pub fn new() -> Self {
        Self {
            pending: None,
            latest: None,
            error: None,
            progress: None,
            awaiting_acceptance: None,
            rejected: None,
            presentation_target: None,
        }
    }
    pub fn set_presentation_target(&mut self, target: Option<Arc<dyn PresentationTarget>>) {
        if match (&self.presentation_target, &target) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        } {
            return;
        }
        self.cancel();
        self.presentation_target = target;
    }
    pub fn cancel(&mut self) {
        self.pending = None;
        self.latest = None;
        self.awaiting_acceptance = None;
        self.rejected = None;
        self.error = None;
        self.progress = None;
    }
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn activity_snapshot(&self) -> Option<ActivitySnapshot> {
        self.progress.as_ref().map(BuildProgress::snapshot)
    }
    pub fn applied(&mut self) {
        if let Some(progress) = &self.progress {
            progress.succeed("Renderer configuration applied");
        }
        self.awaiting_acceptance = None;
        self.rejected = None;
        self.error = None;
    }
    pub fn failed_apply(&mut self, error: &str) {
        if let Some(progress) = &self.progress {
            progress.fail(error);
        }
        if let Some(attempt) = self.awaiting_acceptance.take() {
            self.rejected = Some(attempt);
        }
        self.error = Some(error.into());
    }
    #[allow(dead_code)] // Compatibility wrapper for callers without an explicit backend binding.
    pub fn request(&mut self, document: &GraphDocument, registry: &ModuleRegistry) {
        self.request_at(document, registry, &module_engine_vulkan::resource_root());
    }
    pub fn request_at(
        &mut self,
        document: &GraphDocument,
        registry: &ModuleRegistry,
        backend_root: &Path,
    ) {
        if self.pending.is_some() {
            self.latest = Some(document.clone());
            return;
        }
        let candidate = document.clone();
        // Capture before the worker starts: an include may be fixed before a
        // failed worker result reaches the UI. Capturing after failure misses it.
        let dependencies = ShaderDependencyWatch::new(document, backend_root);
        let registry = registry.clone();
        let presentation_target = self.presentation_target.clone();
        let artifacts = module_engine_jobs::retain_test_artifacts(backend_root);
        let progress = BuildProgress::new("Engine preview");
        progress.stage("Validating the graph and preparing its renderer");
        self.progress = Some(progress.clone());
        let (receiver, job) = spawn_job(move |cancelled| {
            let _artifacts = artifacts;
            if cancelled.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Preview preparation cancelled".into());
            }
            let result: Result<Runtime, String> =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let runtime =
                        Runtime::from_document(&candidate, &registry).map_err(|e| e.to_string())?;
                    runtime.set_presentation_target(presentation_target)?;
                    Ok(runtime)
                }))
                .unwrap_or_else(|_| {
                    Err("Preview preparation failed with an internal error".into())
                });
            match &result {
                Ok(_) => progress.stage("GPU candidate prepared; waiting to apply"),
                Err(error) => progress.fail(error.clone()),
            }
            result
        });
        self.pending = Some(PreviewJob {
            document: document.clone(),
            backend_root: backend_root.to_path_buf(),
            dependencies,
            _job: Some(job),
            receiver: receiver.into(),
        });
        self.awaiting_acceptance = None;
        self.rejected = None;
        self.error = None;
    }

    #[allow(dead_code)] // Compatibility wrapper for callers without an explicit backend binding.
    pub fn poll(&mut self, document: &GraphDocument, registry: &ModuleRegistry) -> Option<Runtime> {
        self.poll_at(document, registry, &module_engine_vulkan::resource_root())
    }
    pub fn poll_at(
        &mut self,
        document: &GraphDocument,
        registry: &ModuleRegistry,
        backend_root: &Path,
    ) -> Option<Runtime> {
        if self.pending.is_none() {
            if self.rejected.as_mut().is_some_and(|attempt| {
                attempt.backend_root != backend_root
                    || !attempt
                        .document
                        .execution_eq_with_registry(document, registry)
                    || attempt.dependencies.changed(document, backend_root)
            }) {
                self.request_at(document, registry, backend_root);
            }
            return None;
        }
        let job = self.pending.as_ref()?;
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err("Renderer build thread ended without a result".into()),
        };
        let candidate = self.pending.take().unwrap();
        if !candidate
            .document
            .execution_eq_with_registry(document, registry)
            || candidate.backend_root != backend_root
        {
            let _ = spawn_job(move |_| drop(result));
            self.latest = None;
            self.request_at(document, registry, backend_root);
            return None;
        }
        self.latest = None;
        self.awaiting_acceptance = Some(PreviewAttempt {
            document: candidate.document,
            backend_root: candidate.backend_root,
            dependencies: candidate.dependencies,
        });
        match result {
            Ok(runtime) => {
                self.rejected = None;
                self.error = None;
                Some(runtime)
            }
            Err(error) => {
                self.failed_apply(&error);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn preview_progress_reports_success_only_after_acceptance_and_keeps_failures() {
        let document = demo_document(WorldKind::Objects);
        let registry = ModuleRegistry::builtin();
        let progress = BuildProgress::new("Предпросмотр Engine");
        progress.stage("GPU-кандидат подготовлен; ожидание применения");
        let (sender, receiver) = mpsc::channel();
        sender
            .send(Runtime::from_document(&document, &registry).map_err(|error| error.to_string()))
            .unwrap();
        let mut builder = PreviewBuilder::new();
        builder.progress = Some(progress);
        builder.pending = Some(PreviewJob {
            document: document.clone(),
            backend_root: module_engine_vulkan::resource_root(),
            dependencies: ShaderDependencyWatch::new(
                &document,
                &module_engine_vulkan::resource_root(),
            ),
            _job: None,
            receiver: receiver.into(),
        });
        assert!(builder.poll(&document, &registry).is_some());
        assert_eq!(
            builder.activity_snapshot().unwrap().state,
            crate::activity::ActivityState::Running
        );
        builder.applied();
        assert_eq!(
            builder.activity_snapshot().unwrap().state,
            crate::activity::ActivityState::Succeeded
        );
        builder.failed_apply("Параметр не поддерживается новым проходом");
        assert_eq!(
            builder.activity_snapshot().unwrap().state,
            crate::activity::ActivityState::Failed
        );
        assert_eq!(
            builder.activity_snapshot().unwrap().error.as_deref(),
            Some("Параметр не поддерживается новым проходом")
        );
    }

    struct ThreadCheckedTarget(u64);
    impl PresentationTarget for ThreadCheckedTarget {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }
    struct ThreadCheckedRenderer {
        ui_thread: thread::ThreadId,
        calls: Arc<std::sync::Mutex<Vec<(thread::ThreadId, u64)>>>,
    }
    impl module_engine_core::FrameRenderer for ThreadCheckedRenderer {
        fn render(
            &mut self,
            scene: &module_engine_core::SceneSnapshot,
            camera: module_engine_core::Camera,
            width: usize,
            height: usize,
            _: &module_engine_core::RenderOverrides,
        ) -> Result<module_engine_core::Frame, module_engine_core::RendererError> {
            Ok(module_engine_core::render_scene(
                scene, width, height, camera,
            ))
        }
        fn backend_name(&self) -> &str {
            "thread-checked presentation fixture"
        }
        fn set_presentation_target(
            &mut self,
            target: Option<Arc<dyn PresentationTarget>>,
        ) -> Result<(), module_engine_core::RendererError> {
            let current = thread::current().id();
            if current == self.ui_thread {
                return Err(module_engine_core::RendererError::Unavailable(
                    "presentation setup ran on the UI thread",
                ));
            }
            let value = target
                .as_ref()
                .unwrap()
                .as_any()
                .downcast_ref::<ThreadCheckedTarget>()
                .unwrap()
                .0;
            self.calls.lock().unwrap().push((current, value));
            if value == 8 {
                Err(module_engine_core::RendererError::Unavailable(
                    "injected background endpoint rejection",
                ))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn preview_endpoint_is_prepared_off_ui_before_publication_and_rejection_keeps_previous_runtime()
    {
        let root = module_engine_jobs::TestArtifactGuard::new(
            &std::env::temp_dir(),
            "preview-endpoint-thread",
        )
        .unwrap();
        let mut registry = ModuleRegistry::builtin();
        let mut descriptor = registry.descriptor("render.software3d").unwrap().clone();
        descriptor.id = "fixture.threaded_presentation".into();
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let factory_calls = calls.clone();
        let ui_thread = thread::current().id();
        registry
            .register_renderer(descriptor, move |_, _| {
                Ok(Box::new(ThreadCheckedRenderer {
                    ui_thread,
                    calls: factory_calls.clone(),
                }))
            })
            .unwrap();
        let mut document = demo_document(WorldKind::Objects);
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .module = "fixture.threaded_presentation".into();
        let composition = module_engine_core::CompositionContext::new(
            registry.clone(),
            module_engine_core::SystemRegistry::builtin(),
        )
        .unwrap();
        let profile = document.engine_lock.as_ref().unwrap().profile.clone();
        composition
            .capture_lock(
                &document,
                profile,
                Some(module_engine_core::SdkIdentity::current()),
            )
            .unwrap()
            .apply_to(&mut document);
        let mut builder = PreviewBuilder::new();
        builder.set_presentation_target(Some(Arc::new(ThreadCheckedTarget(7))));
        builder.request_at(&document, &registry, root.path());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let accepted = loop {
            if let Some(runtime) = builder.poll_at(&document, &registry, root.path()) {
                break runtime;
            }
            assert!(builder.error.is_none(), "{:?}", builder.error);
            assert!(
                std::time::Instant::now() < deadline,
                "background endpoint preparation timed out"
            );
            thread::sleep(Duration::from_millis(5));
        };
        builder.applied();
        let old_pixels = accepted
            .render(32, 24, module_engine_core::Camera::default())
            .unwrap()
            .rgba;
        assert_eq!(
            accepted.backend_name(),
            "thread-checked presentation fixture"
        );
        {
            let calls = calls.lock().unwrap();
            assert_eq!(
                calls.len(),
                1,
                "target was installed before the result reached the UI"
            );
            assert_ne!(calls[0].0, ui_thread);
            assert_eq!(calls[0].1, 7);
        }
        builder.set_presentation_target(Some(Arc::new(ThreadCheckedTarget(8))));
        builder.request_at(&document, &registry, root.path());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while builder.is_pending() {
            assert!(builder.poll_at(&document, &registry, root.path()).is_none());
            assert!(
                std::time::Instant::now() < deadline,
                "background rejection timed out"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            builder.error.as_deref(),
            Some("injected background endpoint rejection")
        );
        assert_eq!(
            builder.activity_snapshot().unwrap().state,
            crate::activity::ActivityState::Failed
        );
        assert_eq!(
            accepted
                .render(32, 24, module_engine_core::Camera::default())
                .unwrap()
                .rgba,
            old_pixels
        );
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[1].0, ui_thread);
        assert_eq!(calls[1].1, 8);
    }

    #[test]
    fn completed_preview_survives_layout_edits_but_rejects_runtime_edits() {
        for layout_only in [true, false] {
            let mut document = demo_document(WorldKind::Objects);
            let mut registry = ModuleRegistry::builtin();
            let speed = document
                .root
                .nodes
                .iter_mut()
                .find(|node| node.id == "speed")
                .unwrap();
            let mut descriptor = registry.descriptor(&speed.module).unwrap().clone();
            descriptor.id = "fixture.preview-script".into();
            speed.module.clone_from(&descriptor.id);
            registry.register_module(descriptor).unwrap();
            document.module_versions.insert(
                speed.module.clone(),
                registry.module_version(&speed.module).unwrap().into(),
            );
            let runtime = Runtime::from_document(&document, &registry).unwrap();
            let (sender, receiver) = mpsc::channel();
            sender.send(Ok(runtime)).unwrap();
            let mut builder = PreviewBuilder::new();
            builder.pending = Some(PreviewJob {
                document: document.clone(),
                backend_root: module_engine_vulkan::resource_root(),
                dependencies: ShaderDependencyWatch::new(
                    &document,
                    &module_engine_vulkan::resource_root(),
                ),
                _job: None,
                receiver: receiver.into(),
            });
            let mut edited = document;
            let speed = edited
                .root
                .nodes
                .iter_mut()
                .find(|node| node.id == "speed")
                .unwrap();
            if layout_only {
                speed.params["code_layout"] = serde_json::json!({"start":[1,2]});
                edited.root.nodes[0].position = [420., 210.];
                edited.root.nodes[0].label.push_str(" renamed");
            } else {
                edited.root.nodes[0].params["runtime_change"] = serde_json::json!(true);
            }
            assert_eq!(builder.poll(&edited, &registry).is_some(), layout_only);
            assert_eq!(builder.is_pending(), !layout_only);
        }
    }

    #[test]
    fn failed_preview_retries_repaired_external_include_without_json_edit() {
        let artifacts = module_engine_jobs::TestArtifactGuard::new(
            &std::env::temp_dir(),
            "preview-include-repair",
        )
        .unwrap();
        let root = artifacts.path().to_path_buf();
        std::fs::create_dir_all(root.join("assets/gpu")).unwrap();
        let root = root.canonicalize().unwrap();
        let header = root.join("assets/gpu/repair.hlsli");
        let mut document = crate::game_host::demo_document();
        let renderer = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.vulkan")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        let ao = renderer
            .nodes
            .iter_mut()
            .find(|node| node.id == "ao")
            .unwrap();
        ao.module = "gpu.custom".into();
        ao.params = serde_json::json!({"source_id":"repair","manifest":module_engine_vulkan::custom_compute_manifest(),"gain":1.0});
        renderer
            .edges
            .retain(|edge| edge.to_node != "ao" || edge.to_port == "color");
        document.shader_sources.insert(
            "repair".into(),
            format!(
                "#include \"repair.hlsli\"\n{}",
                module_engine_vulkan::demo_custom_compute_source()
            ),
        );
        let original = document.clone();
        // Use the builtin registry to make the worker fail immediately without
        // a GPU/DXC dependency. The production request still captures the real
        // literal include revision at job start, before this result is polled.
        let registry = ModuleRegistry::builtin();
        for repair_before_failure_is_polled in [false, true] {
            std::fs::write(&header, "invalid included HLSL\n").unwrap();
            let mut builder = PreviewBuilder::new();
            builder.request_at(&document, &registry, &root);
            if repair_before_failure_is_polled {
                std::fs::write(&header, "float repaired() { return 0.4; }\n").unwrap();
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while builder.is_pending() {
                builder.poll_at(&document, &registry, &root);
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
            assert!(builder.error.is_some());
            if !repair_before_failure_is_polled {
                builder.poll_at(&document, &registry, &root);
                assert!(
                    !builder.is_pending(),
                    "unchanged failure must not retry each frame"
                );
                std::fs::write(&header, "float repaired() { return 0.4; }\n").unwrap();
            }
            thread::sleep(Duration::from_millis(260));
            builder.poll_at(&document, &registry, &root);
            assert!(
                builder.is_pending(),
                "disk repair must retry without a document change"
            );
            assert!(builder.error.is_none());
            assert_eq!(document, original);
            // Await the retry too; the directory must outlive both workers.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while builder.is_pending() {
                builder.poll_at(&document, &registry, &root);
                assert!(std::time::Instant::now() < deadline);
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
