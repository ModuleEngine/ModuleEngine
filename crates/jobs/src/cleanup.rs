//! Release only fresh, owned fixtures after their last user has stopped.
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

static NEXT: AtomicU64 = AtomicU64::new(1);

type CleanupJob = Box<dyn FnOnce() + Send>;
struct CleanupQueue {
    sender: mpsc::Sender<CleanupJob>,
    pending: Arc<(Mutex<usize>, Condvar)>,
}
fn queue() -> &'static CleanupQueue {
    static QUEUE: OnceLock<CleanupQueue> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<CleanupJob>();
        let pending = Arc::new((Mutex::new(0), Condvar::new()));
        let worker_pending = pending.clone();
        std::thread::spawn(move || {
            while let Ok(job) = receiver.recv() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                let (count, changed) = &*worker_pending;
                let mut count = count
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *count -= 1;
                changed.notify_all();
            }
        });
        CleanupQueue { sender, pending }
    })
}
fn enqueue(job: impl FnOnce() + Send + 'static) {
    let queue = queue();
    let mut count = queue
        .pending
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *count += 1;
    if queue.sender.send(Box::new(job)).is_err() {
        *count -= 1;
    }
}

/// Call after all preparation jobs have stopped, off the UI
/// thread, before process exit. Dependency caches are never queued for deletion.
pub fn finish_artifact_cleanup(timeout: Duration) -> Result<(), String> {
    let queue = queue();
    let (count, changed) = &*queue.pending;
    let count = count
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (count, _) = changed
        .wait_timeout_while(count, timeout, |count| *count != 0)
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *count == 0 {
        Ok(())
    } else {
        Err(format!(
            "{} runtime artifact cleanup jobs are still pending",
            *count
        ))
    }
}

fn fixtures() -> &'static Mutex<BTreeMap<PathBuf, Weak<TestArtifacts>>> {
    static FIXTURES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<TestArtifacts>>>> = OnceLock::new();
    FIXTURES.get_or_init(Mutex::default)
}

fn fixture_for(path: &Path) -> Option<Arc<TestArtifacts>> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let entries = fixtures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    entries
        .iter()
        .filter(|(root, _)| path.starts_with(root))
        .max_by_key(|(root, _)| root.components().count())
        .and_then(|(_, owner)| owner.upgrade())
}

/// Exclusive owner of a fresh test folder. Jobs may hold a lease.
/// On failure only explicitly registered reproducible targets are removed.
pub struct TestArtifactGuard {
    inner: Arc<TestArtifacts>,
}

/// Keep a fixture alive for the duration of background preparation.
#[derive(Clone, Debug)]
pub struct TestArtifactLease {
    _owner: Arc<TestArtifacts>,
}
pub fn retain_test_artifacts(path: &Path) -> Option<TestArtifactLease> {
    fixture_for(path).map(|owner| TestArtifactLease { _owner: owner })
}

#[derive(Debug)]
struct TestArtifacts {
    root: PathBuf,
    parent: PathBuf,
    failed: AtomicBool,
    targets: Mutex<Vec<PathBuf>>,
    _parent_scope: Option<Arc<TestArtifacts>>,
}

// Nested Cargo workspace, build-script and object names share one MSVC path
// budget. A PID and local sequence are enough to propose a short name. Only
// atomic directory creation grants ownership, even after PID reuse.
fn reserve_fixture(parent: &Path, label: &str, sequence: &AtomicU64) -> std::io::Result<PathBuf> {
    let pid = std::process::id();
    for _ in 0..128 {
        let id = sequence.fetch_add(1, Ordering::Relaxed);
        let root = parent.join(format!("{label}-{pid:x}-{id:x}"));
        match fs::create_dir(&root) {
            Ok(()) => return Ok(root),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Could not reserve an unused fixture directory",
    ))
}

impl TestArtifactGuard {
    pub fn new(parent: &Path, label: &str) -> Result<Self, String> {
        if label.is_empty() || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("Test artifact label needs ASCII letters, numbers or hyphens".into());
        }
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let parent = parent.canonicalize().map_err(|error| error.to_string())?;
        let root = reserve_fixture(&parent, label, &NEXT).map_err(|error| error.to_string())?;
        let inner = Arc::new(TestArtifacts {
            _parent_scope: fixture_for(&parent),
            root,
            parent,
            failed: AtomicBool::new(false),
            targets: Mutex::new(vec![]),
        });
        fixtures()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(inner.root.clone(), Arc::downgrade(&inner));
        Ok(Self { inner })
    }

    pub fn path(&self) -> &Path {
        &self.inner.root
    }

    /// Shared dependency targets must never be registered here. Only a new,
    /// reproducible child of this guard's fresh fixture may be trimmed on failure.
    pub fn reproducible_target(&self, relative: &str) -> Result<PathBuf, String> {
        let relative = Path::new(relative);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("Reproducible test target must be a child without traversal".into());
        }
        let path = self.inner.root.join(relative);
        fs::create_dir_all(&path).map_err(|error| error.to_string())?;
        let path = path.canonicalize().map_err(|error| error.to_string())?;
        if !path.starts_with(&self.inner.root) || path == self.inner.root {
            return Err("Reproducible target escapes its owned test fixture".into());
        }
        self.inner
            .targets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(path.clone());
        Ok(path)
    }

    pub fn preserve(&self, reason: &str) {
        self.inner.failed.store(true, Ordering::Release);
        let _ = fs::write(self.path().join("test-failure.txt"), reason);
    }
}

impl Drop for TestArtifactGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.preserve("Test panicked; source and diagnostics retained.\n");
        }
        // This helper runs only in tests; production drops merely enqueue IO.
        let _ = finish_artifact_cleanup(Duration::from_secs(5));
    }
}

impl Drop for TestArtifacts {
    fn drop(&mut self) {
        fixtures()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.root);
        if self.failed.load(Ordering::Acquire) || std::thread::panicking() {
            for path in self
                .targets
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                remove_or_defer(path.clone(), self.root.clone());
            }
        } else {
            remove_or_defer(self.root.clone(), self.parent.clone());
        }
    }
}

fn checked_remove(path: &Path, parent: &Path) -> std::io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let parent = parent.canonicalize()?;
    let resolved = path.canonicalize()?;
    if !resolved.starts_with(&parent) || resolved == parent {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Cleanup refused a path outside its owned parent",
        ));
    }
    // Inspect all descendants before any deletion, without following links.
    refuse_reparse_tree(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn refuse_reparse_tree(root: &Path) -> std::io::Result<()> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let metadata = fs::symlink_metadata(&path)?;
        if is_reparse(&metadata) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "Cleanup retained a tree containing a symlink/junction/reparse point: {}",
                    path.display()
                ),
            ));
        }
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        }
    }
    Ok(())
}

fn remove_or_defer(path: PathBuf, parent: PathBuf) {
    for delay in [0, 10, 30] {
        if delay != 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        match checked_remove(&path, &parent) {
            Ok(()) => return,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                eprintln!("{error}");
                return;
            }
            Err(_) => {}
        }
    }
    // Antivirus/process handle release can lag on Windows. Do not panic or
    // block an editor for seconds. The bounded retry remains ownership-checked.
    enqueue(move || {
        for delay in [100, 250, 1000] {
            std::thread::sleep(Duration::from_millis(delay));
            match checked_remove(&path, &parent) {
                Ok(()) => return,
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    eprintln!("{error}");
                    return;
                }
                Err(_) => {}
            }
        }
        eprintln!(
            "Retained locked runtime artifact for later cleanup: {}",
            path.display()
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_cargo_roots_never_reuse_an_existing_directory() {
        let parent = TestArtifactGuard::new(&std::env::temp_dir(), "nested").unwrap();
        let existing = reserve_fixture(parent.path(), "p4", &AtomicU64::new(1)).unwrap();
        fs::write(existing.join("original"), "intact").unwrap();
        // An independent sequence deliberately proposes the same first path.
        let next = reserve_fixture(parent.path(), "p4", &AtomicU64::new(1)).unwrap();
        assert_ne!(existing, next);
        assert!(next.file_name().unwrap().len() <= 13);
        assert!(fs::read_dir(next).unwrap().next().is_none());
        assert_eq!(
            fs::read_to_string(existing.join("original")).unwrap(),
            "intact"
        );
    }

    #[test]
    fn guard_waits_for_background_owner_and_preserves_failure_diagnostics() {
        let guard = TestArtifactGuard::new(&std::env::temp_dir(), "module-cleanup").unwrap();
        let root = guard.path().to_path_buf();
        let lease = fixture_for(&root).unwrap();
        fs::write(root.join("source.rs"), "source diagnostics").unwrap();
        drop(guard);
        assert!(root.exists());
        drop(lease);
        assert!(!root.exists());

        let outer = TestArtifactGuard::new(&std::env::temp_dir(), "module-cleanup-outer").unwrap();
        let guard = TestArtifactGuard::new(outer.path(), "failed").unwrap();
        let root = guard.path().to_path_buf();
        let target = guard.reproducible_target("target").unwrap();
        fs::write(
            target.join("rebuildable.bin"),
            "large reproducible artifact",
        )
        .unwrap();
        fs::write(root.join("source.rs"), "failing source").unwrap();
        let lease = fixture_for(&root).unwrap();
        guard.preserve("failed semantic assertion");
        drop(guard);
        assert!(target.exists());
        drop(lease);
        assert!(!target.exists());
        assert_eq!(
            fs::read_to_string(root.join("source.rs")).unwrap(),
            "failing source"
        );
        assert!(root.join("test-failure.txt").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn nested_windows_junction_refuses_cleanup_without_changing_external_data() {
        use std::os::windows::process::CommandExt;
        let external = TestArtifactGuard::new(&std::env::temp_dir(), "module-external").unwrap();
        fs::write(external.path().join("keep.txt"), "external data").unwrap();
        let guard = TestArtifactGuard::new(&std::env::temp_dir(), "module-reparse").unwrap();
        let owned = guard.path().join("owned");
        fs::create_dir(&owned).unwrap();
        fs::write(owned.join("source.rs"), "retained source").unwrap();
        let junction = owned.join("junction");
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(external.path())
            .creation_flags(0x08000000)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let error = checked_remove(&owned, guard.path()).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("reparse point"));
        assert_eq!(
            fs::read_to_string(external.path().join("keep.txt")).unwrap(),
            "external data"
        );
        assert!(
            owned.join("source.rs").is_file(),
            "preflight must refuse before any deletion"
        );
        assert!(junction.starts_with(guard.path()));
        fs::remove_dir(&junction).unwrap(); // remove the junction itself, never recursively
        checked_remove(&owned, guard.path()).unwrap();
        assert_eq!(
            fs::read_to_string(external.path().join("keep.txt")).unwrap(),
            "external data"
        );
    }
}
