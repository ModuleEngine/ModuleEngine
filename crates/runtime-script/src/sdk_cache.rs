//! Persisted SDK-only output receipts. A namespace lock spans verification,
//! Cargo and receipt publication; immutable worker instances never retain it.
use crate::{
    freshness::{self, PreparedInputs},
    *,
};
use std::collections::BTreeMap;
const RECEIPT: &str = "module-engine-sdk-outputs.json";
const LOCK: &str = "module-engine-sdk.lock";
const LIMIT: u64 = 2 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: u32,
    sdk_key: String,
    target: PathBuf,
    files: BTreeMap<PathBuf, String>,
}
pub(crate) struct Lease {
    directory: PathBuf,
    _lock: fs::File,
    baseline: std::cell::RefCell<Option<BTreeMap<PathBuf, String>>>,
    output_scans: std::cell::Cell<u64>,
    output_scan_micros: std::cell::Cell<u64>,
}
#[derive(Debug)]
pub(crate) enum Publication {
    Published,
    Unavailable,
    Changed,
}
impl Lease {
    pub(crate) fn acquire(
        directory: &Path,
        cancel: &AtomicBool,
        timeout: Duration,
    ) -> Result<Option<Self>, ScriptError> {
        #[cfg(feature = "rust-prototype-observation")]
        let _p0_span = crate::p0_observation::span("sdk_lease_acquire");
        let path = directory.join(LOCK);
        if path
            .symlink_metadata()
            .ok()
            .is_some_and(|m| !m.is_file() || m.file_type().is_symlink())
        {
            return Ok(None);
        }
        let file = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
        {
            Ok(file) => file,
            Err(_) => return Ok(None),
        };
        let started = Instant::now();
        loop {
            check(cancel)?;
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Some(Self {
                        directory: directory.into(),
                        _lock: file,
                        baseline: std::cell::RefCell::new(None),
                        output_scans: std::cell::Cell::new(0),
                        output_scan_micros: std::cell::Cell::new(0),
                    }));
                }
                Err(fs::TryLockError::WouldBlock) if started.elapsed() < timeout => {
                    #[cfg(feature = "rust-prototype-observation")]
                    let _p0_wait = crate::p0_observation::span("explicit_lease_sleep");
                    thread::sleep(Duration::from_millis(20))
                }
                Err(_) => return Ok(None),
            }
        }
    }
    pub(crate) fn verify(
        &self,
        prepared: &PreparedInputs,
        cancel: &AtomicBool,
        allow_empty: bool,
        trace: crate::program_store::ReuseTrace,
    ) -> Result<bool, ScriptError> {
        #[cfg(feature = "rust-prototype-observation")]
        let _p0_span = crate::p0_observation::span("sdk_receipt_verify");
        check(cancel)?;
        let path = self.directory.join(RECEIPT);
        if !path.exists() {
            let empty = allow_empty
                && fs::read_dir(&self.directory).ok().is_some_and(|entries| {
                    entries.into_iter().all(|entry| {
                        entry.ok().is_some_and(|entry| {
                            matches!(
                                entry.file_name().to_str(),
                                Some("module-engine-sdk-cache.txt" | LOCK)
                            )
                        })
                    })
                });
            if !empty {
                trace.log(format_args!(
                    "SDK receipt missing for existing outputs or cached worker"
                ));
            }
            return Ok(empty);
        }
        let Some(receipt) = read_receipt(&path) else {
            trace.log(format_args!("SDK receipt unreadable or malformed"));
            return Ok(false);
        };
        if receipt.schema != 1
            || receipt.sdk_key != prepared.sdk_key
            || receipt.target != self.directory
        {
            trace.log(format_args!("SDK receipt schema, key or target mismatch"));
            return Ok(false);
        }
        let current = self.scan_outputs(prepared, cancel)?;
        let valid = match current {
            Ok(files) if files == receipt.files => true,
            Ok(_) => {
                trace.log(format_args!("SDK output inventory differs from receipt"));
                false
            }
            Err(reason) => {
                trace.log(format_args!("SDK output inventory unavailable: {reason:?}"));
                false
            }
        };
        if valid {
            *self.baseline.borrow_mut() = Some(receipt.files);
        }
        Ok(valid)
    }
    pub(crate) fn publish(
        &self,
        prepared: &PreparedInputs,
        cancel: &AtomicBool,
    ) -> Result<Publication, ScriptError> {
        #[cfg(feature = "rust-prototype-observation")]
        let _p0_span = crate::p0_observation::span("sdk_receipt_publish");
        check(cancel)?;
        let files = match self.scan_outputs(prepared, cancel)? {
            Ok(files) => files,
            Err(_) => {
                return Ok(if self.baseline.borrow().is_some() {
                    Publication::Changed
                } else {
                    Publication::Unavailable
                });
            }
        };
        if files.is_empty() {
            return Ok(Publication::Unavailable);
        }
        if self
            .baseline
            .borrow()
            .as_ref()
            .is_some_and(|before| before != &files)
        {
            return Ok(Publication::Changed);
        }
        let bytes = serde_json::to_vec(&Receipt {
            schema: 1,
            sdk_key: prepared.sdk_key.clone(),
            target: self.directory.clone(),
            files,
        })
        .map_err(|e| ScriptError::Setup(e.to_string()))?;
        if bytes.len() as u64 > LIMIT {
            return Ok(Publication::Unavailable);
        }
        let path = self.directory.join(format!(
            ".sdk-receipt-{}-{}",
            std::process::id(),
            NEXT_WORKER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(_) => return Ok(Publication::Unavailable),
        };
        let mut temporary = Temporary { path, moved: false };
        if file
            .write_all(&bytes)
            .and_then(|_| file.sync_all())
            .is_err()
        {
            return Ok(Publication::Unavailable);
        }
        drop(file);
        check(cancel)?;
        if fs::rename(&temporary.path, self.directory.join(RECEIPT)).is_err() {
            return Ok(Publication::Unavailable);
        }
        temporary.moved = true;
        Ok(Publication::Published)
    }
    pub(crate) fn unchanged(
        &self,
        prepared: &PreparedInputs,
        cancel: &AtomicBool,
    ) -> Result<bool, ScriptError> {
        let baseline = self.baseline.borrow();
        let Some(before) = baseline.as_ref() else {
            return Ok(true);
        };
        match self.scan_outputs(prepared, cancel)? {
            Ok(after) if &after == before => Ok(true),
            Ok(_after) => {
                #[cfg(test)]
                {
                    let changed = before
                        .keys()
                        .chain(_after.keys())
                        .filter(|path| before.get(*path) != _after.get(*path))
                        .collect::<std::collections::BTreeSet<_>>();
                    for path in changed.into_iter().take(16) {
                        eprintln!(
                            "SDK output changed during Cargo: {}",
                            path.strip_prefix(&self.directory).unwrap_or(path).display()
                        );
                    }
                }
                Ok(false)
            }
            Err(_) => Ok(false),
        }
    }
    pub(crate) fn scan_metrics(&self) -> (u64, u64) {
        (self.output_scans.get(), self.output_scan_micros.get())
    }
    fn scan_outputs(
        &self,
        prepared: &PreparedInputs,
        cancel: &AtomicBool,
    ) -> Result<Result<BTreeMap<PathBuf, String>, freshness::MissReason>, ScriptError> {
        #[cfg(feature = "rust-prototype-observation")]
        let _p0_span = crate::p0_observation::span("sdk_output_scan");
        let started = Instant::now();
        self.output_scans
            .set(self.output_scans.get().saturating_add(1));
        let result = freshness::sdk_outputs(prepared, &self.directory, cancel);
        self.output_scan_micros.set(
            self.output_scan_micros
                .get()
                .saturating_add(started.elapsed().as_micros().min(u64::MAX as u128) as u64),
        );
        result
    }
}
struct Temporary {
    path: PathBuf,
    moved: bool,
}
impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.moved {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn read_receipt(path: &Path) -> Option<Receipt> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}
fn check(cancel: &AtomicBool) -> Result<(), ScriptError> {
    if cancel.load(Ordering::Acquire) {
        Err(ScriptError::Worker("compilation cancelled".into()))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_cancellation_releases_sdk_receipt_waiter_without_stealing_owner_lock() {
        let fixture = TestArtifactGuard::new(&std::env::temp_dir(), "sdk-lock-cancel").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let directory = fixture.path().to_path_buf();
        let lease = Lease::acquire(&directory, &cancel, Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let child_cancel = cancel.clone();
        let child_directory = directory.clone();
        let child = thread::spawn(move || {
            Lease::acquire(&child_directory, &child_cancel, Duration::from_secs(2))
                .err()
                .unwrap()
        });
        cancel.store(true, Ordering::Release);
        assert!(child.join().unwrap().to_string().contains("cancelled"));
        let another = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(directory.join(LOCK))
            .unwrap();
        assert!(matches!(
            another.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(lease);
        assert!(another.try_lock().is_ok());
    }
}
