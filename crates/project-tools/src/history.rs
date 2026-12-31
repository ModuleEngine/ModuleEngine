use module_engine_core::GraphDocument;
#[cfg(test)]
use module_engine_core::SCHEMA_VERSION;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    /// Stable within this history, including after capacity eviction or branching.
    pub id: u64,
    pub label: String,
    pub document: GraphDocument,
}
/// Authoring snapshots; one record is one completed gesture/transaction.
pub struct SnapshotHistory {
    entries: Vec<HistoryEntry>,
    cursor: usize,
    capacity: usize,
    next_id: u64,
}
impl SnapshotHistory {
    pub fn new(initial: GraphDocument, capacity: usize) -> Self {
        Self {
            entries: vec![HistoryEntry {
                id: 0,
                label: "Initial".into(),
                document: initial,
            }],
            cursor: 0,
            capacity: capacity.max(1),
            next_id: 1,
        }
    }
    pub fn record(&mut self, label: impl Into<String>, document: &GraphDocument) -> bool {
        if self.current() == document {
            return false;
        }
        self.record_transaction(label, document);
        true
    }
    /// File transactions may change the filesystem without changing JSON.
    /// They still need an explicit Undo boundary with a stable identity.
    pub fn record_transaction(
        &mut self,
        label: impl Into<String>,
        document: &GraphDocument,
    ) -> u64 {
        self.entries.truncate(self.cursor + 1);
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(HistoryEntry {
            id,
            label: label.into(),
            document: document.clone(),
        });
        if self.entries.len() > self.capacity + 1 {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
        id
    }
    pub fn current_id(&self) -> u64 {
        self.entries[self.cursor].id
    }
    pub fn redo_id(&self) -> Option<u64> {
        self.entries.get(self.cursor + 1).map(|entry| entry.id)
    }
    pub fn current(&self) -> &GraphDocument {
        &self.entries[self.cursor].document
    }
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }
    /// Adopt first-time resource metadata without making Undo remove stable IDs.
    /// Only snapshots with the exact old map are rebased; scene/code edits,
    /// record identities, cursor and redo branch remain unchanged.
    pub fn rebase_asset_manifest(&mut self, before: &serde_json::Value, after: &serde_json::Value) {
        for entry in &mut self.entries {
            if entry.document.asset_manifest == *before {
                entry.document.asset_manifest = after.clone();
            }
        }
    }
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }
    pub fn can_redo(&self) -> bool {
        self.cursor + 1 < self.entries.len()
    }
    pub fn undo(&mut self) -> Option<GraphDocument> {
        if !self.can_undo() {
            return None;
        }
        self.cursor -= 1;
        Some(self.current().clone())
    }
    pub fn redo(&mut self) -> Option<GraphDocument> {
        if !self.can_redo() {
            return None;
        }
        self.cursor += 1;
        Some(self.current().clone())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub id: String,
    pub label: String,
    pub created_ms: u64,
    pub document: GraphDocument,
}
/// Entries are ordered from oldest to newest. Each rejected file retains
/// its own diagnostic so a broken version cannot hide a good restore point.
#[derive(Debug, Default)]
pub struct CheckpointScan {
    pub entries: Vec<Checkpoint>,
    pub errors: Vec<String>,
}

pub struct CheckpointStore {
    root: PathBuf,
}
impl CheckpointStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    pub fn save(
        &self,
        label: impl Into<String>,
        document: &GraphDocument,
    ) -> Result<Checkpoint, String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let checkpoint = Checkpoint {
            id: unique_id(),
            label: label.into(),
            created_ms: now_ms(),
            document: document.clone(),
        };
        let path = self.root.join(format!("{}.json", checkpoint.id));
        let bytes = serde_json::to_vec_pretty(&checkpoint).map_err(|e| e.to_string())?;
        publish_new_file(&path, |file| file.write_all(&bytes))?;
        Ok(checkpoint)
    }

    /// Strict callers still get an error if any published file is unreadable.
    pub fn list(&self) -> Result<Vec<Checkpoint>, String> {
        let scan = self.recent(usize::MAX)?;
        if let Some(error) = scan.errors.into_iter().next() {
            return Err(error);
        }
        Ok(scan.entries)
    }

    /// Keep at most `limit` complete documents, independent of directory order.
    pub fn recent(&self, limit: usize) -> Result<CheckpointScan, String> {
        let dir = match fs::read_dir(&self.root) {
            Ok(dir) => dir,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(CheckpointScan::default());
            }
            Err(e) => return Err(format!("{}: {e}", self.root.display())),
        };
        let mut entries = std::collections::BTreeMap::new();
        let mut errors = Vec::new();
        for item in dir {
            let path = match item {
                Ok(entry) => entry.path(),
                Err(e) => {
                    errors.push(format!("{}: {e}", self.root.display()));
                    continue;
                }
            };
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            match read_checkpoint(&path) {
                Ok(item) => {
                    entries.insert((item.created_ms, item.id.clone()), item);
                    if entries.len() > limit {
                        entries.pop_first();
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        errors.sort();
        Ok(CheckpointScan {
            entries: entries.into_values().collect(),
            errors,
        })
    }

    pub fn load(&self, id: &str) -> Result<GraphDocument, String> {
        if !valid_checkpoint_id(id) {
            return Err("Invalid checkpoint identifier".into());
        }
        Ok(read_checkpoint(&self.root.join(format!("{id}.json")))?.document)
    }
}

fn valid_checkpoint_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || x == b'-' || x == b'_')
}

fn read_checkpoint(path: &Path) -> Result<Checkpoint, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!(
            "{}: expected a regular checkpoint file",
            path.display()
        ));
    }
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value = crate::engine_migration::parse_source(&bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let item: Checkpoint =
        serde_json::from_value(value).map_err(|e| format!("{}: {e}", path.display()))?;
    if !valid_checkpoint_id(&item.id) || path.file_stem() != Some(item.id.as_ref()) {
        return Err(format!(
            "{}: checkpoint identifier does not match the file name",
            path.display()
        ));
    }
    Ok(item)
}

pub(crate) fn publish_new_file(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> std::io::Result<()>,
) -> Result<(), String> {
    let stage = path.with_extension(format!("{}.part", unique_id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)
        .map_err(|e| format!("{}: {e}", stage.display()))?;
    let written = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| {
        #[cfg(any(windows, target_os = "linux"))]
        {
            crate::assets::rename_exclusive(&stage, path)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            fs::hard_link(&stage, path)
        }
    });
    if let Err(error) = result {
        return match fs::remove_file(&stage) {
            Ok(()) => Err(format!("{}: {error}", path.display())),
            Err(cleanup) => Err(format!(
                "{}: {error}. Could not remove {}: {cleanup}",
                path.display(),
                stage.display()
            )),
        };
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = fs::remove_file(&stage);
    Ok(())
}
#[derive(Clone, Debug)]
pub struct MigratedDocument {
    pub document: GraphDocument,
    pub source_schema: u32,
    pub changed: bool,
}
/// Parse the exact current document format without capturing locks or changing
/// pins. Composition/profile/asset validation remains the caller's next step.
pub fn read_document_strict(path: &Path) -> Result<GraphDocument, String> {
    Ok(crate::read_project_source(path)?.document)
}

/// Compatibility name for existing callers. Normal reads are now strict;
/// explicit legacy adapters live in prepare_legacy_migration.
pub fn load_document_migrating(path: &Path) -> Result<MigratedDocument, String> {
    let document = read_document_strict(path)?;
    let source_schema = document.schema_version;
    Ok(MigratedDocument {
        document,
        source_schema,
        changed: false,
    })
}
/// Original survives serialization/write failures; replacing an existing file keeps a unique backup.
pub fn save_document_with_backup(
    path: &Path,
    document: &GraphDocument,
) -> Result<Option<PathBuf>, String> {
    module_engine_core::validate_native_only_document(document)?;
    if document
        .game
        .as_ref()
        .is_some_and(|g| !g.scene_assets.is_empty())
    {
        // Observe remains read-only. Explicit first publication owns creation of
        // missing parents, matching the legacy writer's recursive-new behavior.
        crate::encode_project_sources(document)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut ancestor = std::path::absolute(parent).map_err(|e| e.to_string())?;
        let mut missing = Vec::new();
        while !ancestor.exists() {
            if fs::symlink_metadata(&ancestor).is_ok() {
                return Err("Project parent is redirected or unavailable".into());
            }
            missing.push(ancestor.clone());
            ancestor = ancestor
                .parent()
                .ok_or("Project parent has no existing ancestor")?
                .to_owned();
        }
        let mut created = Vec::new();
        let result = (|| {
            for folder in missing.iter().rev() {
                match fs::create_dir(folder) {
                    Ok(()) => created.push(folder.clone()),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::AlreadyExists && folder.is_dir() => {
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            let state = if path.exists() {
                crate::read_project_source(path)?.files
            } else {
                crate::ProjectFileState::observe(path, document)?
            };
            let operation = crate::save_project_with_state(path, document, &state)?;
            Ok(operation
                .record
                .files
                .iter()
                .find(|f| f.path == state.project)
                .and_then(|f| f.before.as_ref())
                .map(|s| {
                    path.parent()
                        .unwrap_or(Path::new("."))
                        .join(&s.snapshot_path)
                }))
        })();
        if result.is_err() {
            // Remove only empty directories created by this operation. A journal
            // or recovery snapshot is retained; never recurse through user data.
            for folder in created.iter().rev() {
                let _ = fs::remove_dir(folder);
            }
        }
        return result;
    }
    let bytes = serde_json::to_vec_pretty(document).map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temporary = path.with_extension(format!("tmp-{}", unique_id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    let backup = if path.exists() {
        let backup = path.with_extension(format!("backup-{}", unique_id()));
        fs::copy(path, &backup).map_err(|e| e.to_string())?;
        Some(backup)
    } else {
        None
    };
    fs::rename(&temporary, path)
        .map_err(|e| format!("{e}; new document retained at {}", temporary.display()))?;
    Ok(backup)
}
pub(crate) fn write_new_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
pub(crate) fn unique_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}-{}",
        now_ms(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
pub(crate) fn remove_test_directory(path: &Path) {
    let temporary = std::env::temp_dir().canonicalize().unwrap();
    let target = path.canonicalize().unwrap();
    assert!(target.starts_with(&temporary) && target != temporary);
    fs::remove_dir_all(target).unwrap();
}
#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document};
    #[test]
    fn legacy_rust_refusal_preserves_authored_bytes_and_native_save_target() {
        let root = std::env::temp_dir().join(format!("native-refusal-{}", unique_id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("project.json");
        let document = demo_document(WorldKind::Objects);
        let mut legacy = serde_json::to_value(&document).unwrap();
        legacy["custom_sources"] = serde_json::json!({"old":"fn broken("});
        let bytes = serde_json::to_vec_pretty(&legacy).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(
            read_document_strict(&path)
                .unwrap_err()
                .contains("legacy Custom Rust")
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        legacy["scene_storage_version"] = serde_json::json!(1);
        legacy["game"] = serde_json::json!({"scene_assets":{"missing":{"id":"missing", "path":"scenes/missing.scene.json"}}});
        let external = serde_json::to_vec_pretty(&legacy).unwrap();
        fs::write(&path, &external).unwrap();
        assert!(
            read_document_strict(&path)
                .unwrap_err()
                .contains("legacy Custom Rust")
        );
        assert_eq!(fs::read(&path).unwrap(), external);
        fs::write(&path, &bytes).unwrap();
        let mut unsupported = document;
        unsupported.root.nodes[2].subgraph.as_mut().unwrap().nodes[0].module =
            "custom.rust.update".into();
        assert!(
            save_document_with_backup(&path, &unsupported)
                .unwrap_err()
                .contains("legacy Custom Rust")
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        remove_test_directory(&root);
    }

    #[test]
    fn undo_redo_restores_nested_graph_and_source_and_truncates_branch() {
        let initial = demo_document(WorldKind::Objects);
        let mut history = SnapshotHistory::new(initial.clone(), 3);
        let mut a = initial.clone();
        a.shader_sources
            .insert("speed".into(), "float broken(".into());
        a.root.nodes[2].subgraph.as_mut().unwrap().nodes[1].label = "Changed pass".into();
        assert!(history.record("edit source + nested pass", &a));
        assert!(!history.record("same", &a));
        assert_eq!(history.undo(), Some(initial.clone()));
        assert_eq!(history.redo(), Some(a));
        history.undo();
        let mut b = initial;
        b.name = "other branch".into();
        history.record("branch", &b);
        assert!(!history.can_redo());
        assert_eq!(history.current(), &b);
    }
    #[test]
    fn strict_read_rejects_legacy_without_rewriting_and_checkpoints_preserve_source() {
        let root = std::env::temp_dir().join(format!("module-project-{}", unique_id()));
        fs::create_dir_all(&root).unwrap();
        let mut original = demo_document(WorldKind::Ecs);
        original.schema_version = 1;
        let path = root.join("project.json");
        let bytes = serde_json::to_vec(&original).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(
            load_document_migrating(&path)
                .unwrap_err()
                .contains("Migration required")
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let current = demo_document(WorldKind::Ecs);
        let backup = save_document_with_backup(&path, &current).unwrap().unwrap();
        assert_eq!(fs::read(backup).unwrap(), bytes);
        let loaded = load_document_migrating(&path).unwrap();
        assert_eq!(loaded.document, current);
        assert!(!loaded.changed);
        assert_eq!(loaded.source_schema, SCHEMA_VERSION);
        let store = CheckpointStore::new(root.join("history"));
        let a = store.save("before", &original).unwrap();
        let mut edited = original.clone();
        edited.name = "after".into();
        store.save("after", &edited).unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
        assert_eq!(store.load(&a.id).unwrap(), original);
        assert!(store.load("../project").is_err());
        remove_test_directory(&root);
    }
    #[test]
    fn checkpoint_is_hidden_until_complete_and_never_overwrites_a_racing_version() {
        let root = std::env::temp_dir().join(format!("module-project-{}", unique_id()));
        let store = CheckpointStore::new(&root);
        let saved = store
            .save("known", &demo_document(WorldKind::Objects))
            .unwrap();
        let path = root.join("new.json");
        let before = fs::read(root.join(format!("{}.json", saved.id))).unwrap();
        let failure = publish_new_file(&path, |file| {
            file.write_all(b"{")?;
            assert!(!path.exists());
            assert_eq!(store.list().unwrap().len(), 1);
            Err(std::io::Error::other("simulated write failure"))
        })
        .unwrap_err();
        assert!(failure.contains("simulated write failure"));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert!(
            publish_new_file(&path, |file| {
                file.write_all(b"candidate")?;
                fs::write(&path, b"racing version")
            })
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"racing version");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert_eq!(
            fs::read(root.join(format!("{}.json", saved.id))).unwrap(),
            before
        );
        remove_test_directory(&root);
    }

    #[test]
    fn checkpoint_rejects_duplicate_keys_inside_opaque_values_without_hiding_its_neighbor() {
        let root = std::env::temp_dir().join(format!("module-project-{}", unique_id()));
        let store = CheckpointStore::new(&root);
        let mut document = demo_document(WorldKind::Ecs);
        document.asset_manifest = serde_json::json!({"opaque":[{"future":null}]});
        let good = store.save("preserve", &document).unwrap();
        let mut altered = good.clone();
        for (id, duplicate) in [
            ("literal", r#""future":1,"future":null"#),
            ("escaped", r#""f\u0075ture":false,"future":null"#),
        ] {
            altered.id = id.into();
            let bytes =
                serde_json::to_string(&altered)
                    .unwrap()
                    .replacen(r#""future":null"#, duplicate, 1);
            let path = root.join(format!("{id}.json"));
            fs::write(&path, &bytes).unwrap();
            let error = store.load(id).unwrap_err();
            assert!(error.contains("Duplicate JSON key 'future'"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
        let scan = store.recent(30).unwrap();
        assert_eq!(scan.errors.len(), 2);
        assert_eq!(scan.entries.len(), 1);
        assert_eq!(scan.entries[0].id, good.id);
        assert_eq!(store.load(&good.id).unwrap(), document);
        assert!(store.list().is_err());
        remove_test_directory(&root);
    }

    #[test]
    fn checkpoint_scan_retains_valid_versions_and_reports_each_unreadable_entry() {
        let root = std::env::temp_dir().join(format!("module-project-{}", unique_id()));
        let store = CheckpointStore::new(&root);
        assert!(store.recent(1).unwrap().entries.is_empty());
        let original = demo_document(WorldKind::Ecs);
        let mut record = store.save("good", &original).unwrap();
        fs::write(root.join("torn.json"), b"{").unwrap();
        fs::write(root.join("unpublished.part"), b"{").unwrap();
        fs::create_dir(root.join("folder.json")).unwrap();
        write_new_json(&root.join("wrong.json"), &record).unwrap();
        assert!(store.load("wrong").is_err());
        record.id = "newer".into();
        record.created_ms += 1;
        record.document.name = "newest".into();
        write_new_json(&root.join("newer.json"), &record).unwrap();
        assert!(store.list().is_err());
        let scan = store.recent(30).unwrap();
        assert_eq!(scan.errors.len(), 3);
        for name in ["torn.json", "wrong.json", "folder.json"] {
            assert!(scan.errors.iter().any(|error| error.contains(name)));
        }
        assert_eq!(scan.entries.len(), 2);
        assert_eq!(store.load(&scan.entries[0].id).unwrap(), original);
        assert_eq!(scan.entries[1].document, record.document);
        let limited = store.recent(1).unwrap();
        assert_eq!(limited.entries.len(), 1);
        assert_eq!(limited.entries[0].id, "newer");
        assert_eq!(fs::read(root.join("torn.json")).unwrap(), b"{");
        assert_eq!(fs::read(root.join("unpublished.part")).unwrap(), b"{");
        remove_test_directory(&root);
    }

    #[test]
    fn identical_document_file_transactions_keep_identity_across_eviction_and_branches() {
        let document = demo_document(WorldKind::Objects);
        let mut history = SnapshotHistory::new(document.clone(), 2);
        let first = history.record_transaction("folder", &document);
        let second = history.record_transaction("second folder", &document);
        let third = history.record_transaction("third folder", &document);
        assert_eq!(history.current_id(), third);
        assert_eq!(history.entries()[0].id, first);
        assert_eq!(history.undo(), Some(document.clone()));
        assert_eq!(history.current_id(), second);
        assert_eq!(history.redo_id(), Some(third));
        let branch = history.record_transaction("other folder", &document);
        assert!(branch > third);
        assert!(!history.can_redo());
        assert!(!history.entries().iter().any(|entry| entry.id == third));
    }
    #[test]
    fn initial_asset_metadata_rebase_preserves_scene_undo_and_redo_without_new_entry() {
        let mut initial = demo_document(WorldKind::Objects);
        let mut project = module_engine_core::GameProject::empty();
        project.scenes.get_mut("empty").unwrap().objects.push(
            module_engine_core::AuthoredObject::new(module_engine_core::WorldObject {
                id: 1,
                parent: None,
                transform: module_engine_core::Transform {
                    translation: [2., 0., 3.],
                    ..module_engine_core::Transform::default()
                },
                color: [255; 4],
            }),
        );
        initial.game = Some(project);
        let scene = initial.game.as_ref().unwrap().entry_scene.clone();
        let original_position = initial.game.as_ref().unwrap().scenes[&scene].objects[0]
            .object
            .transform
            .translation;
        let mut history = SnapshotHistory::new(initial.clone(), 10);
        let mut moved = initial.clone();
        moved
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut(&scene)
            .unwrap()
            .objects[0]
            .object
            .transform
            .translation[0] += 3.0;
        history.record("Move object", &moved);
        let move_id = history.current_id();
        history.undo();
        let cursor = history.cursor();
        let manifest = serde_json::json!({"schema_version":1,"assets":{"stable":{"path":"assets/model.glb","sha256":"pin","dependencies":[]}}});
        history.rebase_asset_manifest(&initial.asset_manifest, &manifest);
        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.cursor(), cursor);
        assert_eq!(history.redo_id(), Some(move_id));
        let redone = history.redo().unwrap();
        assert_eq!(redone.asset_manifest, manifest);
        assert_eq!(
            redone.game.unwrap().scenes[&scene].objects[0]
                .object
                .transform
                .translation[0],
            original_position[0] + 3.0
        );
        let undone = history.undo().unwrap();
        assert_eq!(undone.asset_manifest, manifest);
        assert_eq!(
            undone.game.unwrap().scenes[&scene].objects[0]
                .object
                .transform
                .translation,
            original_position
        );
        assert!(
            !history.can_undo(),
            "initial metadata is not another user gesture"
        );
    }
    #[test]
    fn metadata_rebase_does_not_replace_a_different_indexed_snapshot() {
        let initial = demo_document(WorldKind::Objects);
        let mut history = SnapshotHistory::new(initial.clone(), 10);
        let other =
            serde_json::json!({"schema_version":1,"assets":{"other":{"path":"assets/other.glb"}}});
        let mut indexed = initial.clone();
        indexed.asset_manifest = other.clone();
        history.record("different index", &indexed);
        let manifest =
            serde_json::json!({"schema_version":1,"assets":{"stable":{"path":"assets/model.glb"}}});
        history.rebase_asset_manifest(&initial.asset_manifest, &manifest);
        assert_eq!(history.current().asset_manifest, other);
        assert_eq!(history.undo().unwrap().asset_manifest, manifest);
    }
}
