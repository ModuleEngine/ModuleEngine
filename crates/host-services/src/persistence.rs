#[cfg(test)]
use crate::PERSISTENCE_SERVICE_ID;
use crate::{HostService, HostServiceRegistry, PERSISTENCE_SERVICE_MANIFEST};
use module_engine_core::GameEvent;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

const MAX_SAVE_BYTES: usize = 8 * 1024 * 1024;
const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Default, Serialize)]
struct SaveTiming {
    mode: &'static str,
    session: u64,
    ticket: u64,
    revision: u64,
    snapshot_bytes: usize,
    snapshot_count: usize,
    outcome: &'static str,
    serialize_ms: f64,
    submit_ms: f64,
    publication_lock_ms: f64,
    source_ms: f64,
    create_ms: f64,
    write_ms: f64,
    sync_ms: f64,
    close_ms: f64,
    rename_ms: f64,
    completion_age_ms: f64,
    accepted_to_publication_ms: Option<f64>,
    retry: bool,
    attempt: u64,
    #[serde(skip)]
    accepted_at: Option<Instant>,
    #[serde(rename = "bytes_hex", serialize_with = "serialize_trace_bytes")]
    captured: Option<Arc<[u8]>>,
    bytes_complete: bool,
}
// Keep one bounded copy independent of the writer's snapshot lease. Formatting
// belongs to explicit report queries, outside submission and the mailbox lock.
fn serialize_trace_bytes<S: serde::Serializer>(
    bytes: &Option<Arc<[u8]>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    bytes.as_deref().map(hex).serialize(serializer)
}
fn elapsed_ms(started: Option<Instant>) -> f64 {
    started.map_or(0., |started| started.elapsed().as_secs_f64() * 1000.)
}
fn record_publication(trace: &mut SaveTiming) {
    trace.accepted_to_publication_ms = trace
        .accepted_at
        .map(|started| started.elapsed().as_secs_f64() * 1000.);
}
fn capture_trace_bytes(trace: &mut SaveTiming, bytes: &[u8], capture: bool) {
    trace.snapshot_bytes = bytes.len();
    trace.snapshot_count = trace.snapshot_count.max(1);
    if capture && bytes.len() <= 128 * 1024 {
        trace.captured = Some(Arc::from(bytes));
        trace.bytes_complete = true;
    }
}
/// Publication is frequent. Only a new completion or acknowledgement edits
/// the bounded history. A held frame must keep its original observations.
#[derive(Clone, Default)]
pub(super) struct SaveHistory(Option<Arc<VecDeque<SaveTiming>>>);
impl SaveHistory {
    fn push(&mut self, trace: SaveTiming) {
        let rows = Arc::make_mut(self.0.get_or_insert_with(Arc::default));
        if rows.len() == 256 {
            rows.pop_front();
        }
        rows.push_back(trace);
    }

    fn ticket_mut(&mut self, ticket: u64) -> Option<&mut SaveTiming> {
        Arc::make_mut(self.0.as_mut()?)
            .iter_mut()
            .find(|trace| trace.ticket == ticket)
    }

    pub(super) fn include_in(&self, status: &mut Value) {
        status["save_trace"] = self
            .0
            .as_ref()
            .map_or_else(|| json!([]), |rows| json!(rows));
    }

    fn capture(&self, status: &mut Value, frame: Option<(&str, &mut crate::ServiceHistory)>) {
        if let Some((id, history)) = frame {
            history.saves.insert(id.to_owned(), self.clone());
        } else {
            self.include_in(status);
        }
    }
}
#[path = "persistence_async.rs"]
mod background;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvalidSavePolicy {
    #[default]
    Reject,
    ReadOnly,
}

/// The application chooses the writable root. Source packages choose stable
/// identities and own the complete opaque payload, including resume/undo data.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistenceConfig {
    pub namespace: String,
    pub data_key: String,
    pub write_event: String,
    pub version: u32,
    #[serde(default = "default_slot")]
    pub slot: String,
    #[serde(default = "default_payload_field")]
    pub payload_field: String,
    /// Opt in to a usable, write-blocked service after a load failure. The
    /// default still rejects construction; no policy silently replaces a save.
    #[serde(default)]
    pub invalid_save: InvalidSavePolicy,
    /// This explicit event needs {"confirm":true}; ordinary host reset/restart
    /// never removes or quarantines a save.
    #[serde(default)]
    pub reset_event: Option<String>,
}
fn default_slot() -> String {
    "state".into()
}
fn default_payload_field() -> String {
    "data".into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format_version: u32,
    namespace: String,
    data_key: String,
    version: u32,
    data: Value,
}

/// Installing a factory performs no filesystem access. Omitted/disabled
/// requests never create directories, inspect saves, or write files.
pub fn install_persistence_at(
    registry: &mut HostServiceRegistry,
    state_root: PathBuf,
) -> Result<(), String> {
    install_at(registry, state_root, false)
}

impl HostServiceRegistry {
    /// Opt in to gameplay saves in an existing, dedicated application profile.
    /// The factory checks the profile against the asset root before opening it.
    pub fn headless_saves_at(state_root: PathBuf) -> Result<Self, String> {
        if !state_root.is_absolute() {
            return Err("Headless saves require an absolute profile path".into());
        }
        let mut registry = Self::new();
        install_at(&mut registry, state_root, true)?;
        registry.headless_gameplay = Some(PERSISTENCE_SERVICE_MANIFEST.id);
        Ok(registry)
    }
}

fn install_at(
    registry: &mut HostServiceRegistry,
    state_root: PathBuf,
    isolated: bool,
) -> Result<(), String> {
    registry.register_manifest(
        PERSISTENCE_SERVICE_MANIFEST,
        crate::persistence_capability_metadata(),
        module_engine_core::CapabilityFact::known(
            true,
            "Native JSON persistence implementation; writable root and save data not probed",
        ),
        move |request, context| {
            let config: PersistenceConfig = serde_json::from_value(request.config.clone())
                .map_err(|error| format!("Invalid persistence configuration: {error}"))?;
            let profile;
            let root = if isolated {
                profile = isolated_profile(&state_root, context.asset_root)?;
                &profile
            } else {
                &state_root
            };
            let service =
                PersistenceService::open(root, config, context.retired.clone(), isolated)?;
            Ok(Box::new(background::PersistenceOwner::new(service)) as Box<dyn HostService>)
        },
    )
}

fn isolated_profile(profile: &Path, assets: &Path) -> Result<PathBuf, String> {
    let profile = profile
        .canonicalize()
        .map_err(|e| format!("Resolve headless profile: {e}"))?;
    let assets = assets
        .canonicalize()
        .map_err(|e| format!("Resolve asset root: {e}"))?;
    #[cfg(windows)]
    let key = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    #[cfg(not(windows))]
    let key = |path: &Path| path.to_owned();
    let (p, a) = (key(&profile), key(&assets));
    if !profile.is_dir() || p.starts_with(&a) || a.starts_with(&p) {
        return Err(
            "Headless saves require a profile directory disjoint from the asset root".into(),
        );
    }
    Ok(profile)
}

// Check existing components under the canonical application-owned root before
// acquiring the slot. As with publication, the app must own the directory.
fn check_profile_entry(path: &Path, directory: bool) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Inspect headless profile entry: {e}")),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Headless profile entry cannot be a reparse point".into());
        }
    }
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err("Headless profile entry has an unexpected type or is a link".into());
    }
    Ok(())
}

struct PersistenceService {
    background_workspace: Option<background::BufferReservation>,
    #[cfg(test)]
    fail_publication_once: bool,
    #[cfg(test)]
    panic_publication_once: bool,
    tracing: bool,
    trace: SaveHistory,
    trace_count: u64,
    background_access: bool,
    config: PersistenceConfig,
    path: PathBuf,
    _lease: Arc<SlotLease>,
    source: SaveRevision,
    data: Option<Value>,
    retired: Arc<AtomicBool>,
    enabled: bool,
    requests: u64,
    writes: u64,
    reset_requests: u64,
    resets: u64,
    write_blocked: bool,
    // An opening error alone is not an attempted write. Once an effect is
    // admitted, only confirmation of the current data or reset clears it.
    unconfirmed_effect: bool,
    // Only a size-checked synchronous publication failure has replayable
    // bytes. A new write or reset invalidates them before any validation.
    retry_bytes: Option<Box<[u8]>>,
    last_error: Option<String>,
    error_kind: Option<&'static str>,
    recovery_file: Option<PathBuf>,
}
impl PersistenceService {
    #[cfg(test)]
    fn new(
        root: &Path,
        config: PersistenceConfig,
        retired: Arc<AtomicBool>,
    ) -> Result<Self, String> {
        Self::open(root, config, retired, false)
    }
    fn open(
        root: &Path,
        config: PersistenceConfig,
        retired: Arc<AtomicBool>,
        isolated: bool,
    ) -> Result<Self, String> {
        for (label, value, max) in [
            ("namespace", config.namespace.as_str(), 96),
            ("slot", config.slot.as_str(), 64),
            ("data_key", config.data_key.as_str(), 256),
            ("write_event", config.write_event.as_str(), 256),
            ("payload_field", config.payload_field.as_str(), 256),
        ] {
            if value.trim().is_empty() || value.len() > max || value.contains('\0') {
                return Err(format!(
                    "Persistence {label} must contain 1..={max} non-NUL UTF-8 bytes"
                ));
            }
        }
        if config.version == 0 || root.as_os_str().is_empty() {
            return Err(
                "Persistence needs a nonempty application root and positive payload version".into(),
            );
        }
        if config.reset_event.as_ref().is_some_and(|event| {
            event.trim().is_empty()
                || event.len() > 256
                || event.contains('\0')
                || event == &config.write_event
        }) {
            return Err("Persistence reset_event must be nonempty, at most 256 non-NUL UTF-8 bytes and distinct from write_event".into());
        }
        // Identities are data, never relative paths. Hex also avoids Windows
        // reserved names, case folding, separators and trailing-dot aliases.
        let path = root
            .join(format!("ns-{}", hex(config.namespace.as_bytes())))
            .join(format!("slot-{}.json", hex(config.slot.as_bytes())));
        if isolated {
            check_profile_entry(path.parent().expect("namespace directory"), true)?;
            check_profile_entry(&path, false)?;
            check_profile_entry(&path.with_extension("json.lock"), false)?;
        }
        let lease = acquire_slot(&path, &config)?;
        let path = lease.path.clone();
        let publication = lease.clone();
        let _guard = publication
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let observed = observe_save(&path);
        let (source, loaded) = match observed {
            Ok(source) => {
                let loaded = decode_envelope(&path, &source, &config);
                (source, loaded)
            }
            Err(error) => (SaveRevision::Unavailable, Err(error)),
        };
        let (data, write_blocked, last_error, error_kind) = match loaded {
            Ok(data) => (data, false, None, None),
            Err(error) if config.invalid_save == InvalidSavePolicy::ReadOnly => {
                let kind = error.kind();
                (None, true, Some(error.message), Some(kind))
            }
            Err(error) => return Err(error.message),
        };
        Ok(Self {
            background_workspace: None,
            #[cfg(test)]
            fail_publication_once: false,
            #[cfg(test)]
            panic_publication_once: false,
            tracing: false,
            trace: SaveHistory::default(),
            trace_count: 0,
            background_access: false,
            config,
            path,
            _lease: lease,
            source,
            data,
            retired,
            enabled: true,
            requests: 0,
            writes: 0,
            reset_requests: 0,
            resets: 0,
            write_blocked,
            unconfirmed_effect: false,
            retry_bytes: None,
            last_error,
            error_kind,
            recovery_file: None,
        })
    }
    fn write(&mut self, data: &Value) -> Result<(), String> {
        self.write_with(data, |from, to| fs::rename(from, to))
    }
    fn write_with(
        &mut self,
        data: &Value,
        publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        self.unconfirmed_effect = true;
        self.retry_bytes = None;
        let mut trace = self.tracing.then(|| SaveTiming {
            mode: "sync",
            attempt: 1,
            ticket: self.trace_count + 1,
            revision: self.requests,
            ..SaveTiming::default()
        });
        let started = trace.as_ref().map(|_| Instant::now());
        let publication = self._lease.clone();
        let _guard = publication
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(trace) = &mut trace {
            trace.publication_lock_ms = elapsed_ms(started);
        }
        if !self.background_access && publication.background_owner.load(Ordering::Acquire) {
            return Err(self.latch("owner", "Persistence slot has an active background writer; close it before transferring ownership".into()));
        }
        if self.retired.load(Ordering::Acquire) {
            return Ok(());
        }
        if self.write_blocked {
            return Err(self.last_error.clone().unwrap_or_else(|| {
                "Persistence writes are blocked until a confirmed reset".into()
            }));
        }
        // Multiple instances in this process share the OS lease. Compare the
        // exact observed source under the publication mutex, including absence.
        let started = trace.as_ref().map(|_| Instant::now());
        let observed = match observe_save(&self.path) {
            Ok(observed) => observed,
            Err(error) => {
                let kind = error.kind();
                self.write_blocked = self.config.invalid_save == InvalidSavePolicy::ReadOnly;
                return Err(self.latch(kind, error.message));
            }
        };
        if self.source != observed || matches!(self.source, SaveRevision::Unavailable) {
            // Preserve the existing invalid-format/IO diagnostics. Exact bytes
            // already validated by this owner need no repeated JSON decode.
            if let Err(error) = decode_envelope(&self.path, &observed, &self.config) {
                let kind = error.kind();
                self.write_blocked = self.config.invalid_save == InvalidSavePolicy::ReadOnly;
                return Err(self.latch(kind, error.message));
            }
            self.require_source(&observed)?;
        }
        if self.data.as_ref() == Some(data) {
            self.clear_error();
            if let Some(mut trace) = trace {
                trace.source_ms = elapsed_ms(started);
                trace.outcome = "already_published";
                if let SaveRevision::Bytes(bytes) = &self.source {
                    capture_trace_bytes(&mut trace, bytes, self.trace_count < 8);
                }
                trace.accepted_at = Some(Instant::now());
                record_publication(&mut trace);
                self.trace_count += 1;
                self.trace.push(trace);
            }
            return Ok(());
        }
        if let Some(trace) = &mut trace {
            trace.source_ms = elapsed_ms(started);
        }
        drop(observed);
        let result = (|| {
            let envelope = Envelope {
                format_version: FORMAT_VERSION,
                namespace: self.config.namespace.clone(),
                data_key: self.config.data_key.clone(),
                version: self.config.version,
                data: data.clone(),
            };
            let started = trace.as_ref().map(|_| Instant::now());
            let bytes = serde_json::to_vec_pretty(&envelope).map_err(|error| error.to_string())?;
            if bytes.len() > MAX_SAVE_BYTES {
                return Err(format!("Persistence save exceeds {MAX_SAVE_BYTES} bytes"));
            }
            if let Some(trace) = &mut trace {
                trace.serialize_ms = elapsed_ms(started);
                capture_trace_bytes(trace, &bytes, self.trace_count < 8);
                trace.accepted_at = Some(Instant::now());
            }
            let publication =
                publish_atomic_observed(&self.path, &bytes, &self.retired, publish, trace.as_mut());
            match publication {
                Ok(true) => Ok(Some(bytes)),
                Ok(false) => Ok(None),
                Err(error) => {
                    if !self.background_access {
                        self.retry_bytes = Some(bytes.into_boxed_slice());
                    }
                    Err(error)
                }
            }
        })();
        if let Some(mut trace) = trace {
            trace.outcome = match &result {
                Ok(Some(_)) => "published",
                Ok(None) => "cancelled",
                Err(_) => "failed",
            };
            self.trace_count += 1;
            self.trace.push(trace);
        }
        match result {
            Ok(Some(bytes)) => {
                self.source = SaveRevision::Bytes(bytes);
                self.data = Some(data.clone());
                self.writes = self.writes.saturating_add(1);
                self.clear_error();
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => Err(self.latch("write", error)),
        }
    }
    fn latch(&mut self, kind: &'static str, error: String) -> String {
        self.error_kind = Some(kind);
        self.last_error = Some(error.clone());
        error
    }
    fn clear_error(&mut self) {
        self.unconfirmed_effect = false;
        self.retry_bytes = None;
        self.last_error = None;
        self.error_kind = None;
    }
    fn require_source(&mut self, observed: &SaveRevision) -> Result<(), String> {
        if matches!(self.source, SaveRevision::Unavailable) || &self.source != observed {
            return Err(self.latch("stale_save", format!(
                "Persistence slot '{}' changed since this owner loaded or published it; previous save preserved. Reopen the profile before writing or resetting it",
                self.config.slot
            )));
        }
        Ok(())
    }
    fn reset_save_with(
        &mut self,
        quarantine: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        self.unconfirmed_effect = true;
        self.retry_bytes = None;
        let publication = self._lease.clone();
        let _guard = publication
            .publication
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !self.background_access && publication.background_owner.load(Ordering::Acquire) {
            return Err(self.latch("owner", "Persistence slot has an active background writer; close it before transferring ownership".into()));
        }
        if self.retired.load(Ordering::Acquire) {
            return Ok(());
        }
        let observed = if self.background_access {
            background::observe_background_source(&self.path)
        } else {
            observe_save(&self.path)
        }
        .map_err(|error| self.latch("reset", error.message))?;
        self.require_source(&observed)?;
        match quarantine_existing(&self.path, &self.retired, quarantine) {
            Ok(QuarantineResult::Retired) => Ok(()),
            Ok(QuarantineResult::Complete(recovery)) => {
                if recovery.is_some() {
                    self.recovery_file = recovery;
                }
                self.data = None;
                self.source = SaveRevision::Absent;
                self.write_blocked = false;
                self.resets = self.resets.saturating_add(1);
                self.clear_error();
                Ok(())
            }
            Err(error) => {
                self.write_blocked = true;
                Err(self.latch("reset", error))
            }
        }
    }
}
impl HostService for PersistenceService {
    fn set_persistence_tracing(&mut self, enabled: bool) {
        self.tracing = enabled;
        self.trace = SaveHistory::default();
        self.trace_count = 0;
    }
    fn initial_module_data(&self) -> BTreeMap<String, Value> {
        self.data
            .as_ref()
            .map(|data| BTreeMap::from([(self.config.data_key.clone(), data.clone())]))
            .unwrap_or_default()
    }
    fn restart_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        if self.unconfirmed_effect {
            return Err("Progress is not saved. Resolve the save error before restarting".into());
        }
        Ok(self.initial_module_data())
    }
    fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
        for (index, event) in events.iter().enumerate() {
            if self.config.reset_event.as_ref() == Some(&event.name) {
                self.retry_bytes = None;
                self.reset_requests = self.reset_requests.saturating_add(1);
                if !self.enabled || self.retired.load(Ordering::Acquire) {
                    continue;
                }
                if event.payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    self.write_blocked = true;
                    self.unconfirmed_effect = true;
                    return Err(self.latch("reset", "Persistence reset requires an explicit confirm=true payload; previous save preserved".into()));
                }
                self.reset_save_with(|from, to| fs::rename(from, to))?;
                continue;
            }
            if event.name != self.config.write_event {
                continue;
            }
            self.requests = self.requests.saturating_add(1);
            self.retry_bytes = None;
            if !self.enabled || self.retired.load(Ordering::Acquire) {
                continue;
            }
            if self.write_blocked {
                self.unconfirmed_effect = true;
                return Err(self.last_error.clone().unwrap_or_else(|| {
                    "Persistence writes are blocked until a confirmed reset".into()
                }));
            }
            let Some(data) = event.payload.get(&self.config.payload_field) else {
                self.unconfirmed_effect = true;
                return Err(self.latch(
                    "write",
                    format!(
                        "Persistence event '{}' needs field '{}'",
                        event.name, self.config.payload_field
                    ),
                ));
            };
            if let Err(error) = self.write(data) {
                // The rest of a rejected batch is not consumed. Never offer
                // an older snapshot when a newer request was already made.
                if events[index + 1..].iter().any(|next| {
                    next.name == self.config.write_event
                        || self.config.reset_event.as_ref() == Some(&next.name)
                }) {
                    self.retry_bytes = None;
                }
                return Err(error);
            }
        }
        Ok(())
    }
    fn has_unsaved_effects(&self) -> bool {
        self.unconfirmed_effect
    }
    fn retry_pending(&mut self) -> Result<(), String> {
        if !self.unconfirmed_effect {
            return Ok(());
        }
        if !self.can_retry() {
            return Err("No current save is available for retry. Resolve the error and submit the current state again".into());
        }
        let bytes = self.retry_bytes.take().expect("checked retry snapshot");
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|error| {
            self.latch("write", format!("Cannot decode the pending save: {error}"))
        })?;
        // Recheck ownership and the exact last confirmed source under the
        // same publication lock as an ordinary write.
        let result = self.write(&envelope.data);
        // A temporary lease or IO refusal before publication must not
        // consume the only copy. Respect blocked slots and stale revisions.
        if result.is_err() && !self.write_blocked && matches!(self.error_kind, Some("owner" | "io"))
        {
            self.retry_bytes = Some(bytes);
        }
        result
    }
    fn reset(&mut self) -> Result<(), String> {
        self.requests = 0;
        self.writes = 0;
        self.reset_requests = 0;
        self.resets = 0;
        Ok(())
    }
    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    fn stop(&mut self) {
        self.enabled = false;
        self.retry_bytes = None;
    }
    fn diagnostics(&self) -> Value {
        self.capture_diagnostics(None)
    }

    fn frame_diagnostics(&self, id: &str, history: &mut crate::ServiceHistory) -> Value {
        self.capture_diagnostics(Some((id, history)))
    }
}
impl PersistenceService {
    fn can_retry(&self) -> bool {
        self.retry_bytes.is_some()
            && self.enabled
            && !self.write_blocked
            && !self.background_access
            && !self.retired.load(Ordering::Acquire)
    }
    fn capture_diagnostics(&self, frame: Option<(&str, &mut crate::ServiceHistory)>) -> Value {
        let mut value = json!({"enabled":self.enabled,"namespace":self.config.namespace,"slot":self.config.slot,
            "data_key":self.config.data_key,"version":self.config.version,"loaded":self.data.is_some(),
            "requests":self.requests,"writes":self.writes,"reset_requests":self.reset_requests,"resets":self.resets,
            "write_blocked":self.write_blocked,"unsaved":self.unconfirmed_effect,
            "last_error":self.last_error,"error_kind":self.error_kind,
            "recovery_file":self.recovery_file.as_ref().map(|path|path.to_string_lossy().into_owned())});
        if self.unconfirmed_effect {
            value["mode"] = Value::from("sync");
            value["retry_available"] = Value::Bool(self.can_retry());
        }
        if self.tracing {
            self.trace.capture(&mut value, frame);
        }
        value
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                DIGITS[(byte >> 4) as usize] as char,
                DIGITS[(byte & 15) as usize] as char,
            ]
        })
        .collect()
}
struct SlotLease {
    publication: Mutex<()>,
    background_owner: AtomicBool,
    path: PathBuf,
    _file: fs::File,
}

fn acquire_slot(path: &Path, config: &PersistenceConfig) -> Result<Arc<SlotLease>, String> {
    let parent = path
        .parent()
        .ok_or("Persistence slot has no parent directory")?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Cannot create persistence directory: {error}"))?;
    // Resolve parent aliases before using the per-process registry. The on-disk
    // file lock still arbitrates separate processes and other path spellings.
    let key = parent
        .canonicalize()
        .map_err(|error| format!("Cannot resolve persistence slot directory: {error}"))?
        .join(
            path.file_name()
                .ok_or("Persistence slot has no file name")?,
        );
    static LEASES: OnceLock<Mutex<BTreeMap<PathBuf, Weak<SlotLease>>>> = OnceLock::new();
    let mut leases = LEASES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    leases.retain(|_, lease| lease.strong_count() != 0);
    if let Some(lease) = leases.get(&key).and_then(Weak::upgrade) {
        return Ok(lease);
    }
    // Never remove/replace this sidecar: its inode/handle, not a PID or marker
    // contents, owns the lock. Save publication and quarantine use another file.
    let lock_path = key.with_extension("json.lock");
    match fs::symlink_metadata(&lock_path) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            return Err(format!(
                "Persistence lock '{}' is not a regular file; original preserved",
                lock_path.display()
            ));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!(
                "Cannot inspect persistence lock '{}': {error}",
                lock_path.display()
            ));
        }
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE. A live
        // Windows owner cannot have its lock marker unlinked underneath it.
        options.share_mode(0x1 | 0x2);
    }
    let file = options.open(&lock_path).map_err(|error| {
        format!(
            "Cannot open persistence slot '{}' in namespace '{}' for exclusive ownership: {error}",
            config.slot, config.namespace
        )
    })?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            return Err(format!(
                "Persistence slot '{}' in namespace '{}' is already owned by an active writer; close that session and retry. Previous save preserved",
                config.slot, config.namespace
            ));
        }
        Err(fs::TryLockError::Error(error)) => {
            return Err(format!(
                "Cannot lock persistence slot '{}' in namespace '{}': {error}; previous save preserved",
                config.slot, config.namespace
            ));
        }
    }
    let lease = Arc::new(SlotLease {
        publication: Mutex::new(()),
        background_owner: AtomicBool::new(false),
        path: key.clone(),
        _file: file,
    });
    leases.insert(key, Arc::downgrade(&lease));
    Ok(lease)
}

#[derive(Debug, PartialEq, Eq)]
enum SaveRevision {
    Absent,
    Bytes(Vec<u8>),
    Unavailable,
}
#[derive(Debug)]
struct ReadError {
    message: String,
    io: bool,
}
impl ReadError {
    fn kind(&self) -> &'static str {
        if self.io { "io" } else { "invalid_save" }
    }
}
fn observe_save(path: &Path) -> Result<SaveRevision, ReadError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SaveRevision::Absent);
        }
        Err(error) => {
            return Err(ReadError {
                message: format!("Cannot read persistence save '{}': {error}", path.display()),
                io: true,
            });
        }
    };
    let mut bytes = Vec::new();
    file.take(MAX_SAVE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ReadError {
            message: format!("Cannot read persistence save: {error}"),
            io: true,
        })?;
    if bytes.len() > MAX_SAVE_BYTES {
        return Err(ReadError {
            message: format!("Persistence save exceeds {MAX_SAVE_BYTES} bytes"),
            io: false,
        });
    }
    Ok(SaveRevision::Bytes(bytes))
}
fn decode_envelope(
    path: &Path,
    source: &SaveRevision,
    config: &PersistenceConfig,
) -> Result<Option<Value>, ReadError> {
    let bytes = match source {
        SaveRevision::Absent => return Ok(None),
        SaveRevision::Bytes(bytes) => bytes,
        SaveRevision::Unavailable => {
            return Err(ReadError {
                message: "Persistence source revision is unavailable; reopen the profile".into(),
                io: true,
            });
        }
    };
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|error| ReadError {
        message: format!(
            "Invalid persistence save '{}': {error}; original preserved",
            path.display()
        ),
        io: false,
    })?;
    if envelope.format_version != FORMAT_VERSION
        || envelope.version != config.version
        || envelope.namespace != config.namespace
        || envelope.data_key != config.data_key
    {
        return Err(ReadError {
            message: format!(
                "Persistence save '{}' has an incompatible format, payload version or namespace; original preserved",
                path.display()
            ),
            io: false,
        });
    }
    Ok(Some(envelope.data))
}
#[derive(Debug)]
enum QuarantineResult {
    Retired,
    Complete(Option<PathBuf>),
}
fn quarantine_existing(
    path: &Path,
    retired: &AtomicBool,
    quarantine: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<QuarantineResult, String> {
    if retired.load(Ordering::Acquire) {
        return Ok(QuarantineResult::Retired);
    }
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(QuarantineResult::Complete(None)),
        Err(error) => return Err(format!("Cannot inspect persistence save before reset: {error}; previous save preserved")),
        Ok(metadata) if !metadata.file_type().is_file() => return Err("Cannot reset persistence save: the published entry is not a regular file; original preserved".into()),
        Ok(_) => {}
    }
    let parent = path
        .parent()
        .ok_or("Persistence reset has no parent directory")?;
    static NEXT_RECOVERY: AtomicU64 = AtomicU64::new(1);
    let mut reserved = None;
    for _ in 0..16 {
        let serial = NEXT_RECOVERY.fetch_add(1, Ordering::Relaxed);
        let recovery = parent.join(format!(
            ".save-recovery-{}-{serial}.json",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&recovery)
        {
            Ok(file) => {
                drop(file);
                reserved = Some(recovery);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "Cannot reserve persistence recovery file: {error}; previous save preserved"
                ));
            }
        }
    }
    let recovery =
        reserved.ok_or("Persistence recovery names are occupied; previous save preserved")?;
    if retired.load(Ordering::Acquire) {
        let _ = fs::remove_file(&recovery);
        return Ok(QuarantineResult::Retired);
    }
    // Replace only the empty entry created by this operation. Never move a
    // directory or overwrite a pre-existing recovery file. The original entry
    // remains published if this same-directory atomic rename fails.
    match quarantine(path, &recovery) {
        Ok(()) => Ok(QuarantineResult::Complete(Some(recovery))),
        Err(error) => {
            let _ = fs::remove_file(&recovery);
            Err(format!(
                "Cannot quarantine persistence save: {error}; previous save preserved"
            ))
        }
    }
}
#[cfg(test)]
fn publish_atomic(
    path: &Path,
    bytes: &[u8],
    retired: &AtomicBool,
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<bool, String> {
    publish_atomic_observed(path, bytes, retired, publish, None)
}
fn publish_atomic_observed(
    path: &Path,
    bytes: &[u8],
    retired: &AtomicBool,
    publish: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    mut trace: Option<&mut SaveTiming>,
) -> Result<bool, String> {
    if retired.load(Ordering::Acquire) {
        return Ok(false);
    }
    let started = trace.as_ref().map(|_| Instant::now());
    let parent = path
        .parent()
        .ok_or("Persistence save has no parent directory")?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Cannot create persistence directory: {error}"))?;
    static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(1);
    let mut candidate = None;
    for _ in 0..16 {
        let serial = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".save-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => {
                candidate = Some((temporary, file));
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Cannot create persistence candidate: {error}")),
        }
    }
    let (temporary, mut file) = candidate.ok_or("Persistence candidate names are occupied")?;
    if let Some(trace) = &mut trace {
        trace.create_ms += elapsed_ms(started);
    }
    let result = (|| {
        let started = trace.as_ref().map(|_| Instant::now());
        let written = file.write_all(bytes);
        if let Some(trace) = &mut trace {
            trace.write_ms += elapsed_ms(started);
        }
        written.map_err(|error| format!("Cannot flush persistence candidate: {error}"))?;
        let started = trace.as_ref().map(|_| Instant::now());
        let synced = file.sync_all();
        if let Some(trace) = &mut trace {
            trace.sync_ms += elapsed_ms(started);
        }
        synced.map_err(|error| format!("Cannot flush persistence candidate: {error}"))?;
        let started = trace.as_ref().map(|_| Instant::now());
        drop(file);
        if let Some(trace) = &mut trace {
            trace.close_ms += elapsed_ms(started);
        }
        if retired.load(Ordering::Acquire) {
            return Ok(false);
        }
        let started = trace.as_ref().map(|_| Instant::now());
        let published = publish(&temporary, path);
        if let Some(trace) = &mut trace {
            trace.rename_ms += elapsed_ms(started);
            if published.is_ok() {
                record_publication(trace);
            }
        }
        published.map_err(|error| {
            format!("Cannot publish persistence save: {error}; previous save preserved")
        })?;
        Ok(true)
    })();
    // This path was created by this operation. Never remove an unrelated file.
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_bytes_are_frozen_until_report_and_bounded_at_capture() {
        let mut trace = SaveTiming::default();
        let mut input = vec![0, 0x1a, 0xff];
        capture_trace_bytes(&mut trace, &input, true);
        input.fill(0);
        assert_eq!(trace.captured.as_deref(), Some(&[0, 0x1a, 0xff][..]));
        let frozen = trace.clone();
        drop(trace);
        let report = json!(frozen);
        assert_eq!(report["bytes_hex"], "001aff");
        assert_eq!(report["bytes_complete"], true);
        assert!(report.get("captured").is_none());
        for (size, enabled) in [(128 * 1024, false), (128 * 1024 + 1, true)] {
            let mut row = SaveTiming::default();
            capture_trace_bytes(&mut row, &vec![0xff; size], enabled);
            assert!(row.captured.is_none());
            assert_eq!(row.snapshot_bytes, size);
            assert!(!row.bytes_complete);
            assert!(json!(row)["bytes_hex"].is_null());
        }
    }

    pub(super) fn root(label: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../work/host-service-tests")
            .join(format!(
                "ModuleEngine-persistence-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
    }
    pub(super) fn config(namespace: &str) -> PersistenceConfig {
        PersistenceConfig {
            namespace: namespace.into(),
            data_key: "fixture.resume/1".into(),
            write_event: "fixture.save".into(),
            version: 1,
            slot: default_slot(),
            payload_field: default_payload_field(),
            invalid_save: InvalidSavePolicy::Reject,
            reset_event: None,
        }
    }
    fn service(root: &Path, namespace: &str) -> PersistenceService {
        PersistenceService::new(root, config(namespace), Arc::new(AtomicBool::new(false))).unwrap()
    }
    fn recoverable(namespace: &str) -> PersistenceConfig {
        let mut config = config(namespace);
        config.invalid_save = InvalidSavePolicy::ReadOnly;
        config.reset_event = Some("fixture.storage.reset".into());
        config
    }
    #[test]
    fn legacy_default_reject_remains_retryable_after_external_envelope_repair() {
        let root = root("default-retry");
        let config:PersistenceConfig=serde_json::from_value(json!({"namespace":"profile","data_key":"fixture.resume/1","write_event":"fixture.save","version":1})).unwrap();
        assert_eq!(config.invalid_save, InvalidSavePolicy::Reject);
        assert!(config.reset_event.is_none());
        let mut saved =
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap();
        saved.write(&json!({"old":1})).unwrap();
        let good = fs::read(&saved.path).unwrap();
        fs::write(&saved.path, b"corrupt").unwrap();
        assert!(saved.write(&json!({"new":2})).is_err());
        assert!(!saved.write_blocked);
        assert_eq!(saved.diagnostics()["error_kind"], json!("invalid_save"));
        saved.consume(&[]).unwrap();
        assert!(saved.last_error.is_some());
        fs::write(&saved.path, &good).unwrap();
        saved.write(&json!({"new":2})).unwrap();
        assert!(saved.last_error.is_none());
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            json!({"new":2})
        );
        drop(saved);
        cleanup(&root);
    }
    fn confirmed_reset() -> GameEvent {
        GameEvent::new("fixture.storage.reset", json!({"confirm":true}))
    }
    #[test]
    fn opt_in_bad_envelope_blocks_writes_until_confirmed_reset_then_saves_same_batch() {
        let root = root("recover-corrupt");
        let mut original = service(&root, "profile");
        original.write(&json!({"old":1})).unwrap();
        fs::write(&original.path, b"broken user save\n").unwrap();
        assert!(
            PersistenceService::new(&root, config("profile"), original.retired.clone()).is_err()
        );
        let mut recover =
            PersistenceService::new(&root, recoverable("profile"), original.retired.clone())
                .unwrap();
        assert!(recover.initial_module_data().is_empty());
        assert_eq!(recover.diagnostics()["error_kind"], json!("invalid_save"));
        assert!(
            !recover.has_unsaved_effects(),
            "Opening an invalid save is not a write"
        );
        let error = recover.diagnostics()["last_error"].clone();
        recover.consume(&[]).unwrap();
        recover.reset().unwrap();
        assert_eq!(recover.diagnostics()["last_error"], error);
        assert!(
            recover
                .consume(&[GameEvent::new(
                    "fixture.save",
                    json!({"data":{"replacement":1}})
                )])
                .is_err()
        );
        assert_eq!(fs::read(&original.path).unwrap(), b"broken user save\n");
        assert!(
            recover
                .consume(&[GameEvent::new(
                    "fixture.storage.reset",
                    json!({"confirm":false})
                )])
                .is_err()
        );
        assert!(recover.write_blocked);
        assert_eq!(fs::read(&original.path).unwrap(), b"broken user save\n");
        recover
            .consume(&[
                confirmed_reset(),
                GameEvent::new("fixture.save", json!({"data":{"fresh":2}})),
            ])
            .unwrap();
        assert!(!recover.write_blocked);
        assert!(recover.last_error.is_none());
        assert_eq!(recover.resets, 1);
        assert_eq!(recover.writes, 1);
        let recovery = recover.recovery_file.as_ref().unwrap();
        assert_eq!(fs::read(recovery).unwrap(), b"broken user save\n");
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            json!({"fresh":2})
        );
        drop(recover);
        drop(original);
        cleanup(&root);
    }
    #[test]
    fn foreign_and_future_envelopes_remain_untouched_in_opt_in_read_only_mode() {
        let root = root("foreign");
        let mut original = service(&root, "profile");
        original.write(&json!({"opaque":1})).unwrap();
        let good = fs::read(&original.path).unwrap();
        for (field, value) in [
            ("format_version", json!(2)),
            ("version", json!(2)),
            ("namespace", json!("foreign")),
            ("data_key", json!("other.namespace")),
        ] {
            let mut envelope: Value = serde_json::from_slice(&good).unwrap();
            envelope[field] = value;
            let bytes = serde_json::to_vec(&envelope).unwrap();
            fs::write(&original.path, &bytes).unwrap();
            let recover =
                PersistenceService::new(&root, recoverable("profile"), original.retired.clone())
                    .unwrap();
            assert!(recover.write_blocked && recover.initial_module_data().is_empty());
            assert_eq!(recover.diagnostics()["error_kind"], json!("invalid_save"));
            assert_eq!(fs::read(&original.path).unwrap(), bytes);
        }
        drop(original);
        cleanup(&root);
    }
    #[test]
    fn load_io_is_distinct_from_invalid_payload_and_reset_never_moves_a_directory() {
        let root = root("load-io");
        let original = service(&root, "profile");
        fs::create_dir_all(&original.path).unwrap();
        fs::write(original.path.join("unrelated.txt"), b"preserve").unwrap();
        assert!(
            PersistenceService::new(&root, config("profile"), original.retired.clone()).is_err()
        );
        let mut recover =
            PersistenceService::new(&root, recoverable("profile"), original.retired.clone())
                .unwrap();
        assert_eq!(recover.diagnostics()["error_kind"], json!("io"));
        assert!(recover.write_blocked);
        assert!(recover.initial_module_data().is_empty());
        assert!(recover.consume(&[confirmed_reset()]).is_err());
        assert!(recover.write_blocked && recover.last_error.is_some());
        assert!(original.path.is_dir());
        assert_eq!(
            fs::read(original.path.join("unrelated.txt")).unwrap(),
            b"preserve"
        );
        drop(recover);
        drop(original);
        cleanup(&root);
    }
    #[test]
    fn explicit_reset_preserves_domain_invalid_opaque_payload_without_interpreting_it() {
        let root = root("domain-invalid");
        let mut original = service(&root, "profile");
        original
            .write(&json!({"not_a_typed_profile":[null,{"literal.key":"future"}]}))
            .unwrap();
        let bytes = fs::read(&original.path).unwrap();
        let mut recover =
            PersistenceService::new(&root, recoverable("profile"), original.retired.clone())
                .unwrap();
        assert!(!recover.write_blocked);
        assert!(
            recover.initial_module_data()["fixture.resume/1"]
                .get("not_a_typed_profile")
                .is_some()
        );
        recover
            .consume(&[
                confirmed_reset(),
                GameEvent::new(
                    "fixture.save",
                    json!({"data":{"source_owned_default":true}}),
                ),
            ])
            .unwrap();
        assert_eq!(
            fs::read(recover.recovery_file.as_ref().unwrap()).unwrap(),
            bytes
        );
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            json!({"source_owned_default":true})
        );
        drop(recover);
        drop(original);
        cleanup(&root);
    }
    #[test]
    fn reset_publication_failure_keeps_original_blocked_and_latched_until_successful_reset() {
        let root = root("reset-failure");
        let mut saved = service(&root, "profile");
        saved.write(&json!({"old":1})).unwrap();
        let bytes = fs::read(&saved.path).unwrap();
        let error = saved
            .reset_save_with(|_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected reset ACL failure",
                ))
            })
            .unwrap_err();
        assert!(error.contains("previous save preserved"));
        assert!(saved.write_blocked);
        assert_eq!(saved.diagnostics()["error_kind"], json!("reset"));
        assert!(saved.has_unsaved_effects());
        assert_eq!(fs::read(&saved.path).unwrap(), bytes);
        assert_eq!(publication_entries(saved.path.parent().unwrap()), 1);
        saved.consume(&[]).unwrap();
        saved.reset().unwrap();
        assert_eq!(saved.last_error.as_deref(), Some(error.as_str()));
        assert!(saved.write(&json!({"must_not_replace":1})).is_err());
        assert_eq!(fs::read(&saved.path).unwrap(), bytes);
        saved
            .reset_save_with(|from, to| fs::rename(from, to))
            .unwrap();
        assert!(!saved.write_blocked && saved.last_error.is_none());
        assert!(!saved.has_unsaved_effects());
        assert_eq!(
            fs::read(saved.recovery_file.as_ref().unwrap()).unwrap(),
            bytes
        );
        assert!(!saved.path.exists());
        drop(saved);
        cleanup(&root);
    }
    #[test]
    fn write_errors_latch_through_idle_and_host_reset_then_clear_on_successful_retry() {
        let root = root("write-failure");
        let mut saved = service(&root, "profile");
        saved.write(&json!({"old":1})).unwrap();
        let bytes = fs::read(&saved.path).unwrap();
        let error = saved
            .write_with(&json!({"new":2}), |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "injected write ACL failure",
                ))
            })
            .unwrap_err();
        assert_eq!(saved.diagnostics()["error_kind"], json!("write"));
        assert!(saved.has_unsaved_effects());
        assert!(!saved.write_blocked);
        assert_eq!(fs::read(&saved.path).unwrap(), bytes);
        saved.consume(&[]).unwrap();
        saved.reset().unwrap();
        assert_eq!(saved.last_error.as_deref(), Some(error.as_str()));
        assert!(saved.has_unsaved_effects());
        saved.write(&json!({"new":2})).unwrap();
        assert!(!saved.has_unsaved_effects());
        assert!(saved.last_error.is_none() && saved.error_kind.is_none());
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            json!({"new":2})
        );
        drop(saved);
        cleanup(&root);
    }
    #[test]
    fn explicit_retry_rechecks_ownership_and_never_restores_an_older_request() {
        let root = root("sync-retry");
        let mut saved = service(&root, "profile");
        let reject =
            |_: &Path, _: &Path| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        let first = json!({"original":1});
        let latest = json!({"level":2,"unknown":[null,true,1.2345678901234567]});
        saved.write(&first).unwrap();
        let bytes = fs::read(&saved.path).unwrap();
        saved.write_with(&latest, reject).unwrap_err();
        assert_eq!(saved.diagnostics()["retry_available"], true);
        assert!(!saved.has_pending_effects());
        saved.set_enabled(false);
        assert!(saved.retry_pending().is_err());
        saved.set_enabled(true);
        assert_eq!(fs::read(&saved.path).unwrap(), bytes);
        saved.retry_pending().unwrap();
        assert!(!saved.has_unsaved_effects() && saved.retry_bytes.is_none());
        saved.retry_pending().unwrap();
        assert_eq!(saved.writes, 2);
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            latest
        );
        // An invalid newer request supersedes the old one too.
        saved.write_with(&first, reject).unwrap_err();
        saved
            .consume(&[GameEvent::new("fixture.save", json!({}))])
            .unwrap_err();
        assert_eq!(saved.diagnostics()["retry_available"], false);
        assert!(saved.retry_pending().is_err());
        saved.write_with(&first, reject).unwrap_err();
        let mut other = service(&root, "profile");
        other.write(&json!({"newer":true})).unwrap();
        let replaced = fs::read(&saved.path).unwrap();
        assert!(saved.retry_pending().is_err());
        assert_eq!(saved.diagnostics()["error_kind"], "stale_save");
        assert!(saved.retry_bytes.is_none());
        assert_eq!(fs::read(&saved.path).unwrap(), replaced);
        drop((saved, other));
        cleanup(&root);
    }

    #[cfg(windows)]
    #[test]
    fn retry_keeps_its_payload_through_transient_read_failure_unless_policy_blocks_writes() {
        use std::os::windows::fs::OpenOptionsExt;
        for read_only in [false, true] {
            let root = root("sync-retry-read");
            let cfg = if read_only {
                recoverable("profile")
            } else {
                config("profile")
            };
            let mut saved =
                PersistenceService::new(&root, cfg, Arc::new(AtomicBool::new(false))).unwrap();
            saved.write(&json!(1)).unwrap();
            let original = fs::read(&saved.path).unwrap();
            saved
                .write_with(&json!(2), |_, _| {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                })
                .unwrap_err();
            let held = fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&saved.path)
                .unwrap();
            saved.retry_pending().unwrap_err();
            assert_eq!(saved.error_kind, Some("io"));
            assert_eq!(saved.write_blocked, read_only);
            assert_eq!(saved.can_retry(), !read_only);
            drop(held);
            assert_eq!(fs::read(&saved.path).unwrap(), original);
            if read_only {
                saved.retry_pending().unwrap_err();
                assert_eq!(fs::read(&saved.path).unwrap(), original);
            } else {
                saved.retry_pending().unwrap();
                assert_eq!(
                    service(&root, "profile").initial_module_data()["fixture.resume/1"],
                    2
                );
            }
            drop(saved);
            cleanup(&root);
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_unprocessed_later_request_blocks_retry_of_a_superseded_save() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = root("sync-batch");
        let mut saved = PersistenceService::new(
            &root,
            recoverable("profile"),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        saved.write(&json!(0)).unwrap();
        let original = fs::read(&saved.path).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&saved.path)
            .unwrap();
        let write = |n: u32| GameEvent::new("fixture.save", json!({"data":n}));
        for next in [write(2), confirmed_reset()] {
            saved.consume(&[write(1), next]).unwrap_err();
            assert!(saved.has_unsaved_effects() && !saved.can_retry());
            assert!(saved.retry_pending().is_err());
        }
        saved
            .consume(&[write(3), GameEvent::new("fixture.unrelated", Value::Null)])
            .unwrap_err();
        assert!(saved.can_retry());
        saved.retry_pending().unwrap_err();
        assert!(saved.can_retry());
        drop(held);
        assert_eq!(fs::read(&saved.path).unwrap(), original);
        saved.retry_pending().unwrap();
        assert_eq!(
            service(&root, "profile").initial_module_data()["fixture.resume/1"],
            3
        );
        drop(saved);
        cleanup(&root);
    }

    #[test]
    fn reset_and_shutdown_invalidate_a_rejected_synchronous_save() {
        let root = root("sync-stop");
        let mut saved = PersistenceService::new(
            &root,
            recoverable("profile"),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let reject =
            |_: &Path, _: &Path| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        saved.write(&json!({"initial":true})).unwrap();
        saved.write_with(&json!(1), reject).unwrap_err();
        saved.consume(&[confirmed_reset()]).unwrap();
        assert!(saved.retry_bytes.is_none());
        saved.retry_pending().unwrap();
        assert!(!saved.path.exists());
        saved.write_with(&json!(2), reject).unwrap_err();
        assert!(saved.can_retry());
        saved.stop();
        assert!(saved.retry_bytes.is_none());
        assert!(saved.retry_pending().is_err());
        assert!(!saved.path.exists());
        drop(saved);
        cleanup(&root);
    }

    #[test]
    fn disabled_retired_and_unconfigured_reset_events_preserve_file_and_latched_error() {
        let root = root("reset-gates");
        let mut original = service(&root, "profile");
        original.write(&json!(1)).unwrap();
        let bytes = fs::read(&original.path).unwrap();
        original.consume(&[confirmed_reset()]).unwrap();
        assert_eq!(fs::read(&original.path).unwrap(), bytes);
        fs::write(&original.path, b"corrupt").unwrap();
        let mut recover =
            PersistenceService::new(&root, recoverable("profile"), original.retired.clone())
                .unwrap();
        let error = recover.last_error.clone();
        recover.set_enabled(false);
        recover.consume(&[confirmed_reset()]).unwrap();
        recover.set_enabled(true);
        recover.retired.store(true, Ordering::Release);
        recover.consume(&[confirmed_reset()]).unwrap();
        assert_eq!(recover.last_error, error);
        assert!(recover.write_blocked);
        assert_eq!(fs::read(&original.path).unwrap(), b"corrupt");
        assert_eq!(publication_entries(original.path.parent().unwrap()), 1);
        drop(recover);
        drop(original);
        cleanup(&root);
    }
    fn publication_entries(parent: &Path) -> usize {
        fs::read_dir(parent)
            .unwrap()
            .filter(|entry| {
                !entry
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "lock")
            })
            .count()
    }
    #[test]
    fn oversized_load_has_no_reset_revision_and_preserves_the_original() {
        let root = root("oversized-recovery");
        let original = service(&root, "profile");
        let bytes = vec![b'x'; MAX_SAVE_BYTES + 1];
        fs::write(&original.path, &bytes).unwrap();
        let mut recover = PersistenceService::new(
            &root,
            recoverable("profile"),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(recover.write_blocked);
        assert!(recover.consume(&[confirmed_reset()]).is_err());
        assert!(recover.recovery_file.is_none());
        assert_eq!(fs::read(&original.path).unwrap(), bytes);
        assert_eq!(publication_entries(original.path.parent().unwrap()), 1);
        drop(recover);
        drop(original);
        cleanup(&root);
    }
    fn cleanup(root: &Path) {
        if root.exists() {
            let absolute = root.canonicalize().unwrap();
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../work/host-service-tests")
                .canonicalize()
                .unwrap();
            assert!(absolute.starts_with(&fixtures) && absolute != fixtures);
            fs::remove_dir_all(absolute).unwrap();
        }
    }
    #[cfg(unix)]
    #[test]
    fn headless_saves_reject_redirected_profile_entries_before_opening() {
        use std::os::unix::fs::symlink;
        let profile = root("headless-redirect");
        let other = root("headless-assets");
        fs::create_dir_all(&profile).unwrap();
        fs::create_dir_all(&other).unwrap();
        let namespace = profile.join(format!("ns-{}", hex(b"fixture")));
        let open = || {
            PersistenceService::open(
                &profile,
                config("fixture"),
                Arc::new(AtomicBool::new(false)),
                true,
            )
        };
        symlink(&other, &namespace).unwrap();
        assert!(open().is_err());
        assert!(fs::read_dir(&other).unwrap().next().is_none());
        fs::remove_file(&namespace).unwrap();
        fs::create_dir(&namespace).unwrap();
        let slot = namespace.join(format!("slot-{}.json", hex(default_slot().as_bytes())));
        for target in [slot.clone(), slot.with_extension("json.lock")] {
            symlink(other.join("absent"), &target).unwrap();
            assert!(open().is_err());
            assert!(fs::read_dir(&other).unwrap().next().is_none());
            fs::remove_file(target).unwrap();
        }
        drop(open().unwrap());
        cleanup(&profile);
        cleanup(&other);
    }
    #[test]
    fn round_trip_preserves_opaque_undo_null_and_namespace_isolation() {
        let root = root("roundtrip");
        let mut a = service(&root, "project/profile-A");
        assert!(a.initial_module_data().is_empty());
        assert!(!a.path.exists());
        let data =
            json!({"board":[1,2],"undo":[{"literal.key":null}],"unknown":{"future":[false,3]}});
        a.consume(&[GameEvent::new("fixture.save", json!({"data":data}))])
            .unwrap();
        let bytes = fs::read(&a.path).unwrap();
        a.consume(&[GameEvent::new("fixture.save", json!({"data":data}))])
            .unwrap();
        assert_eq!(a.writes, 1);
        assert_eq!(fs::read(&a.path).unwrap(), bytes);
        assert_eq!(
            service(&root, "project/profile-A").initial_module_data()["fixture.resume/1"],
            data
        );
        let mut b = service(&root, "project/profile-a");
        assert!(b.initial_module_data().is_empty());
        b.consume(&[GameEvent::new("fixture.save", json!({"data":null}))])
            .unwrap();
        assert_eq!(
            service(&root, "project/profile-a").initial_module_data()["fixture.resume/1"],
            Value::Null
        );
        assert_eq!(
            service(&root, "project/profile-A").initial_module_data()["fixture.resume/1"],
            data
        );
        drop(a);
        drop(b);
        cleanup(&root);
    }
    #[test]
    fn corruption_version_and_publish_failure_preserve_previous_bytes() {
        let root = root("errors");
        let mut saved = service(&root, "one");
        saved.write(&json!({"good":1})).unwrap();
        let good = fs::read(&saved.path).unwrap();
        let error = publish_atomic(
            &saved.path,
            b"replacement",
            &AtomicBool::new(false),
            |_, _| Err(std::io::Error::other("injected publish failure")),
        )
        .unwrap_err();
        assert!(error.contains("previous save preserved"));
        assert_eq!(fs::read(&saved.path).unwrap(), good);
        assert_eq!(publication_entries(saved.path.parent().unwrap()), 1);
        let mut incompatible = config("one");
        incompatible.version = 2;
        assert!(PersistenceService::new(&root, incompatible, saved.retired.clone()).is_err());
        assert_eq!(fs::read(&saved.path).unwrap(), good);
        fs::write(&saved.path, b"corrupt").unwrap();
        assert!(saved.write(&json!({"good":2})).is_err());
        assert_eq!(fs::read(&saved.path).unwrap(), b"corrupt");
        assert!(PersistenceService::new(&root, config("one"), saved.retired.clone()).is_err());
        drop(saved);
        cleanup(&root);
    }
    #[test]
    fn muted_retired_reset_and_idle_never_write_or_delete_a_save() {
        let root = root("effects");
        let mut saved = service(&root, "..\\outside/Юникод");
        saved
            .consume(&[GameEvent::new("other", Value::Null)])
            .unwrap();
        saved.set_enabled(false);
        saved
            .consume(&[GameEvent::new("fixture.save", json!({"data":1}))])
            .unwrap();
        assert!(!saved.path.exists());
        saved.set_enabled(true);
        saved.write(&json!(7)).unwrap();
        let bytes = fs::read(&saved.path).unwrap();
        saved.reset().unwrap();
        saved.retired.store(true, Ordering::Release);
        saved
            .consume(&[GameEvent::new("fixture.save", json!({"data":8}))])
            .unwrap();
        saved.stop();
        assert!(!saved.has_unsaved_effects());
        assert_eq!(fs::read(&saved.path).unwrap(), bytes);
        assert!(saved.path.starts_with(root.canonicalize().unwrap()));
        drop(saved);
        cleanup(&root);
    }
    #[test]
    fn disabled_factory_does_not_read_invalid_configuration_or_make_directories() {
        let root = root("disabled");
        let mut registry = HostServiceRegistry::new();
        install_persistence_at(&mut registry, root.clone()).unwrap();
        let context = crate::HostServiceContext {
            asset_root: Path::new("missing"),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("Storage does not resolve assets"),
            retired: Arc::new(AtomicBool::new(false)),
        };
        let request = module_engine_core::HostServiceRequest {
            id: PERSISTENCE_SERVICE_ID.into(),
            config: Value::Null,
            asset_references: Default::default(),
        };
        assert!(
            registry
                .build(&[request], &context, false)
                .unwrap()
                .initial_module_data()
                .unwrap()
                .is_empty()
        );
        assert!(!root.exists());
    }
}
