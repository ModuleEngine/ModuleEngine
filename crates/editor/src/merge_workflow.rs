//! Prepared merge ownership and guarded publication.
use super::*;

pub(super) struct PreparedMerge {
    pub result: MergeResult,
    revision: u64,
    path: String,
    ours: GraphDocument,
}

impl Editor {
    pub(super) fn prepare_merge(&mut self) -> Result<(), String> {
        // A failed new preparation must never leave the preceding candidate usable.
        self.merge_result = None;
        let base = project::open(Path::new(&self.merge_base))?;
        let theirs = project::open(Path::new(&self.merge_theirs))?;
        let result = merge_documents(&base, &self.document, &theirs)?;
        self.status = format!(
            "Conflicts: {}. Source files are unchanged.",
            result.conflicts.len()
        );
        self.merge_result = Some(PreparedMerge {
            result,
            revision: self.document_revision,
            path: self.path.clone(),
            ours: self.document.clone(),
        });
        Ok(())
    }

    pub(super) fn merge_is_current(&self) -> bool {
        self.merge_result.as_ref().is_some_and(|prepared| {
            prepared.revision == self.document_revision && prepared.path == self.path
        })
    }

    pub(super) fn apply_prepared_merge(&mut self) -> Result<(), String> {
        let prepared = self.merge_result.as_ref().ok_or("Prepare a merge first")?;
        // Check before flushing history, stopping Play or touching authored data.
        // Equality also protects callers that have an uncommitted in-frame edit.
        if !self.merge_is_current() || prepared.ours != self.document {
            return Err(
                "Prepared merge is stale. Prepare merge again for the current project.".into(),
            );
        }
        if self.json_dirty || self.game_workbench.has_graph_draft() {
            return Err(
                "Apply or discard the JSON and Gameplay Systems drafts before merging".into(),
            );
        }
        if !prepared.result.is_resolved() {
            return Err("Resolve all merge conflicts before applying".into());
        }
        self.validate_asset_restore(&prepared.result.document)?;
        self.validate_candidate(&prepared.result.document, self.can_author_engine())?;
        let document = prepared.result.document.clone();
        self.merge_result = None;
        self.flush_history();
        self.history.record("Merge projects", &document);
        self.restore_document(document);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::editor_workflow::workflow_tests::Fixture;
    use super::*;

    fn prepare(editor: &mut Editor, fixture: &Fixture, conflicting: bool) {
        let base = editor.document.clone();
        let mut theirs = base.clone();
        theirs.name = "Contributor name".into();
        let base_path = fixture.bound_document("base.json", &base);
        let theirs_path = fixture.bound_document("theirs.json", &theirs);
        if conflicting {
            editor.document.name = "Our name".into();
            editor.changed(false);
        }
        editor.merge_base = base_path.to_string_lossy().into_owned();
        editor.merge_theirs = theirs_path.to_string_lossy().into_owned();
        editor.prepare_merge().unwrap();
    }

    fn rejection_preserves(editor: &mut Editor) {
        let document = editor.document.clone();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let state = (
            editor.dirty,
            editor.history_dirty,
            editor.playing,
            editor.document_revision,
        );
        let source = std::fs::read(&editor.path).unwrap();
        assert!(editor.apply_prepared_merge().unwrap_err().contains("stale"));
        assert_eq!(editor.document, document);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert_eq!(
            (
                editor.dirty,
                editor.history_dirty,
                editor.playing,
                editor.document_revision
            ),
            state
        );
        assert_eq!(std::fs::read(&editor.path).unwrap(), source);
    }

    #[test]
    fn merge_revision_rejects_edits_and_reverted_revisions_before_history_flush() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, false);
        let ours = editor.document.clone();
        editor.document.name = "New author work".into();
        editor.changed(false);
        rejection_preserves(&mut editor);
        editor.document = ours;
        editor.changed(false);
        rejection_preserves(&mut editor);
    }

    #[test]
    fn merge_revision_rejects_an_in_frame_edit_without_revision_notification() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, false);
        editor.document.name = "Unflushed widget change".into();
        rejection_preserves(&mut editor);
    }

    #[test]
    fn merge_revision_rejects_open_of_identical_compatible_copy() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, false);
        let b = fixture.root.join("b.json");
        let saved = crate::workspace_files::save_as(
            Path::new(&editor.path),
            &b,
            &editor.document,
            editor.distribution.as_ref().unwrap(),
        )
        .unwrap();
        let ours = editor.document.clone();
        let engine = editor.distribution.as_ref().unwrap().package_root.clone();
        assert!(editor.load_workflow(saved.path), "{}", editor.status);
        assert_eq!(editor.distribution.as_ref().unwrap().package_root, engine);
        assert_eq!(editor.document, ours);
        rejection_preserves(&mut editor);
    }

    #[test]
    fn merge_revision_failed_open_and_unchanged_save_keep_current_candidate() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, false);
        let ours = editor.document.clone();
        let revision = editor.document_revision;
        assert!(!editor.load_workflow(fixture.root.join("missing.json")));
        assert_eq!(editor.document_revision, revision);
        assert!(editor.save(), "{}", editor.status);
        assert!(editor.merge_is_current());
        editor.apply_prepared_merge().unwrap();
        assert_eq!(editor.document.name, "Contributor name");
        editor.undo();
        assert_eq!(editor.document, ours);
    }

    #[test]
    fn merge_revision_failed_prepare_removes_previous_candidate_without_history_change() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, false);
        let document = editor.document.clone();
        let history = editor.history.current_id();
        editor.merge_theirs = fixture
            .root
            .join("missing.json")
            .to_string_lossy()
            .into_owned();
        assert!(editor.prepare_merge().is_err());
        assert!(editor.merge_result.is_none());
        assert!(editor.apply_prepared_merge().is_err());
        assert_eq!(editor.document, document);
        assert_eq!(editor.history.current_id(), history);
    }

    #[test]
    fn merge_revision_conflict_resolution_applies_once_and_undo_restores_ours() {
        let (fixture, mut editor) = Fixture::empty_game();
        prepare(&mut editor, &fixture, true);
        let ours = editor.document.clone();
        assert!(!editor.merge_result.as_ref().unwrap().result.is_resolved());
        assert!(editor.apply_prepared_merge().is_err());
        let prepared = editor.merge_result.as_mut().unwrap();
        assert_eq!(prepared.result.conflicts.len(), 1);
        prepared.result.resolve(0, ConflictChoice::Theirs).unwrap();
        editor.apply_prepared_merge().unwrap();
        assert_eq!(editor.document.name, "Contributor name");
        assert!(editor.merge_result.is_none());
        editor.undo();
        assert_eq!(editor.document, ours);
        editor.redo();
        assert_eq!(editor.document.name, "Contributor name");
    }
}
