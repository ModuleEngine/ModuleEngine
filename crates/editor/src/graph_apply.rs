//! Hold a Gameplay Systems edit outside the authored document while building
//! its first Scene. Ordinary Scene jobs still serve the accepted document.
use super::*;

pub(super) struct Pending {
    pub(super) job: HostPreparation,
    source: GraphDocument,
    revision: u64,
    scene: String,
}

pub(crate) struct Ready {
    pub(crate) document: GraphDocument,
    job: HostPreparation,
    host: GameHost,
}

impl GameWorkbench {
    pub(crate) fn take_graph_request(&mut self) -> Option<Box<GraphDocument>> {
        self.graph_request.take()
    }

    pub(crate) fn cancel_graph_apply(&mut self) {
        self.graph_request = None;
        if let Some(pending) = self.graph_apply.take() {
            pending
                .job
                .progress
                .succeed("Graph request cancelled. Draft not applied");
            pending.job.retire();
        }
    }

    pub(crate) fn begin_graph_apply(
        &mut self,
        source: &GraphDocument,
        revision: u64,
        mut candidate: GraphDocument,
        root: &Path,
        kind: WorldKind,
    ) -> Result<(), String> {
        if !self.deferred_preparation || self.play_session || self.graph_apply.is_some() {
            return Err("The Scene is not available for graph preparation".into());
        }
        let game = candidate.game.as_mut().ok_or("No gameplay graph")?;
        if self.has_unloaded_graph_text() || self.graph_draft.as_ref() != Some(&game.execution) {
            return Err("The graph draft changed before preparation".into());
        }
        let native_root = self.native_root.clone();
        let context = self.preparation_context(root, native_root.as_deref(), kind)?;
        self.normalize_selection(game);
        game.entry_scene.clone_from(&self.scene);
        let job = self.prepare_host_job(
            candidate,
            context,
            BuildProgress::new("Preparing Gameplay Systems"),
        );
        self.hold_graph_job(source, revision, job);
        Ok(())
    }

    pub(super) fn hold_graph_job(
        &mut self,
        source: &GraphDocument,
        revision: u64,
        job: HostPreparation,
    ) {
        self.graph_apply = Some(Box::new(Pending {
            job,
            source: source.clone(),
            revision,
            scene: self.scene.clone(),
        }));
        self.error = None;
    }

    pub(crate) fn poll_graph_apply(
        &mut self,
        document: &GraphDocument,
        revision: u64,
    ) -> Result<Option<Ready>, String> {
        let Some(pending) = self.graph_apply.as_ref() else {
            return Ok(None);
        };
        if self.play_session
            || pending.scene != self.scene
            || pending.revision != revision
            || self.has_unloaded_graph_text()
        {
            self.cancel_graph_apply();
            return Err("The Scene or editing context changed during preparation".into());
        }
        let result = match pending.job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Graph preparation ended without a result".into())
            }
        };
        let Pending {
            job, mut source, ..
        } = *self.graph_apply.take().unwrap();
        let matches_draft = job
            .document
            .game
            .as_ref()
            .is_some_and(|game| self.graph_draft.as_ref() == Some(&game.execution));
        if &source != document || !matches_draft {
            job.progress
                .succeed("Graph request superseded. Draft not applied");
            retire_in_background(result);
            return Err("The document or graph draft changed during preparation".into());
        }
        let mut host = result.inspect_err(|error| {
            job.progress.fail(error.clone());
        })?;
        if let Err(error) = host.sync_document(&job.document) {
            job.progress.fail(error.clone());
            retire_in_background(host);
            return Err(error);
        }
        // The selected Scene is a preview override. The project keeps its
        // original starting scene as well as all non-graph state.
        if let (Some(game), Some(prepared)) = (&mut source.game, &job.document.game) {
            game.execution.clone_from(&prepared.execution);
        } else {
            job.progress.fail("Missing gameplay graph".to_owned());
            retire_in_background(host);
            return Err("Missing gameplay graph".into());
        }
        Ok(Some(Ready {
            document: source,
            job,
            host,
        }))
    }

    pub(crate) fn finish_graph_apply(
        &mut self,
        document: &mut GraphDocument,
        ready: Ready,
        policy: Result<(), String>,
    ) -> Result<bool, String> {
        let Ready {
            document: accepted,
            job,
            mut host,
        } = ready;
        if let Err(error) = policy {
            job.progress.fail(error.clone());
            retire_in_background(host);
            return Err(error);
        }
        let changed = accepted.game != document.game;
        self.stop();
        if let Some(previous) = self.preview_preparation.take() {
            previous
                .progress
                .succeed("Scene request superseded by graph approval");
            previous.retire();
        }
        host.set_services_enabled(false);
        self.preview_document = Some(host.shared_document());
        if let Some(mut previous) = self.preview_host.replace(host) {
            previous.services.stop();
            previous.cancel_preparation();
            retire_in_background(previous);
        }
        self.preview_context = Some(job.context.clone());
        self.accepted_preview_context = Some(job.context.clone());
        self.rejected_preview = None;
        self.rejected_preview_dependencies = None;
        document.game = accepted.game;
        self.discard_graph_draft();
        job.progress.succeed("Gameplay graph and Scene ready");
        self.preview_activity = Some(job.progress.clone());
        self.error = None;
        Ok(changed)
    }
}
