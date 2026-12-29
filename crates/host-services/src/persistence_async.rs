//! Explicit background publication. The worker owns only bounded serialized
//! snapshots and the slot lease, never a live game world or authored document.
use super::*;
use std::{
    collections::VecDeque,
    sync::{Condvar, mpsc},
    time::Instant,
};

const RESULT_LIMIT: usize = 64;
const EFFECT_LIMIT: usize = 64;
const SNAPSHOT_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
static SNAPSHOT_MEMORY: AtomicU64 = AtomicU64::new(0);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub(super) struct BufferReservation {
    bytes: u64,
}
impl BufferReservation {
    fn workspace() -> Result<Self, String> {
        let bytes = (3 * MAX_SAVE_BYTES) as u64;
        SNAPSHOT_MEMORY
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|next| *next <= SNAPSHOT_MEMORY_LIMIT as u64)
            })
            .map_err(|_| {
                "Persistence working buffers are busy (64 MiB pilot limit); background mode was not enabled"
                    .to_string()
            })?;
        Ok(Self { bytes })
    }
}
impl Drop for BufferReservation {
    fn drop(&mut self) {
        SNAPSHOT_MEMORY.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

pub(super) struct PersistenceOwner {
    synchronous: Option<PersistenceService>,
    background: Option<BackgroundPersistence>,
    consumed: bool,
}
impl PersistenceOwner {
    pub(super) fn new(service: PersistenceService) -> Self {
        Self {
            synchronous: Some(service),
            background: None,
            consumed: false,
        }
    }
    fn service(&self) -> &dyn HostService {
        if let Some(service) = &self.background {
            service
        } else {
            self.synchronous.as_ref().unwrap()
        }
    }
    fn service_mut(&mut self) -> &mut dyn HostService {
        if let Some(service) = &mut self.background {
            service
        } else {
            self.synchronous.as_mut().unwrap()
        }
    }
}
impl HostService for PersistenceOwner {
    fn initial_module_data(&self) -> BTreeMap<String, Value> {
        self.service().initial_module_data()
    }
    fn restart_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        self.service().restart_module_data()
    }
    fn enable_background_writes(&mut self) -> Result<(), String> {
        if self.background.is_some() {
            return Ok(());
        }
        if self.consumed {
            return Err(
                "Background persistence must be selected before the first service consumption"
                    .into(),
            );
        }
        // Selecting the mode only reserves capacity. Play can prepare a
        // standby thread, but ownership still transfers on the first write.
        let reservation = BufferReservation::workspace()?;
        let service = self.synchronous.take().unwrap();
        self.background = Some(BackgroundPersistence::with_workspace(service, reservation));
        Ok(())
    }
    fn prepare_for_play(&mut self) {
        self.service_mut().prepare_for_play();
    }
    fn set_persistence_tracing(&mut self, enabled: bool) {
        self.service_mut().set_persistence_tracing(enabled);
    }
    fn background_writes_enabled(&self) -> bool {
        self.background.is_some()
    }
    fn requires_save_confirmation(&self) -> bool {
        true
    }
    fn acknowledge_effect(&mut self, session: u64, ticket: u64) -> bool {
        self.service_mut().acknowledge_effect(session, ticket)
    }
    fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
        self.consumed = true;
        self.service_mut().consume(events)
    }
    fn poll(&mut self) -> Result<(), String> {
        self.service_mut().poll()
    }
    fn has_pending_effects(&self) -> bool {
        self.service().has_pending_effects()
    }
    fn has_unsaved_effects(&self) -> bool {
        self.service().has_unsaved_effects()
    }
    fn retry_pending(&mut self) -> Result<(), String> {
        self.service_mut().retry_pending()
    }
    fn effect_result(&self, session: u64, ticket: u64) -> Value {
        self.service().effect_result(session, ticket)
    }
    fn reset(&mut self) -> Result<(), String> {
        self.service_mut().reset()
    }
    fn set_enabled(&mut self, enabled: bool) {
        self.service_mut().set_enabled(enabled);
    }
    fn stop(&mut self) {
        self.service_mut().stop();
    }
    fn frame_diagnostics(&self, id: &str, history: &mut crate::ServiceHistory) -> Value {
        let mut result = self.service().frame_diagnostics(id, history);
        if self.background.is_none() {
            result["mode"] = json!("sync");
        }
        result
    }
    fn diagnostics(&self) -> Value {
        let mut result = self.service().diagnostics();
        if self.background.is_none() {
            result["mode"] = json!("sync");
        }
        result
    }
}

struct Snapshot {
    bytes: Vec<u8>,
}
impl std::fmt::Debug for Snapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Snapshot")
            .field("bytes", &self.bytes.len())
            .finish()
    }
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        SNAPSHOT_MEMORY.fetch_sub(MAX_SAVE_BYTES as u64, Ordering::AcqRel);
    }
}
impl Write for Snapshot {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_SAVE_BYTES - self.bytes.len() {
            return Err(std::io::Error::other(
                "Persistence save exceeds 8388608 bytes",
            ));
        }
        // Admission reserves the full bound. Grow the actual buffer only
        // for bytes written, including a first write larger than one page.
        let needed = self.bytes.len() + bytes.len();
        if needed > self.bytes.capacity() {
            let capacity = needed.max(8192).next_power_of_two().min(MAX_SAVE_BYTES);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(|_| std::io::Error::other("Persistence snapshot allocation failed"))?;
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
#[cfg(test)]
fn snapshot(config: &PersistenceConfig, data: &Value) -> Result<Arc<Snapshot>, String> {
    snapshot_observed(config, data, None)
}
fn snapshot_observed(
    config: &PersistenceConfig,
    data: &Value,
    measured: Option<&mut f64>,
) -> Result<Arc<Snapshot>, String> {
    SNAPSHOT_MEMORY
        .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
            used.checked_add(MAX_SAVE_BYTES as u64)
                .filter(|next| *next <= SNAPSHOT_MEMORY_LIMIT as u64)
        })
        .map_err(|_| "Persistence snapshot memory is busy (64 MiB pilot limit)".to_string())?;
    let mut result = Snapshot { bytes: Vec::new() };
    // Borrow data: no cloned live JSON tree crosses the worker boundary.
    #[derive(Serialize)]
    struct BorrowedEnvelope<'a> {
        format_version: u32,
        namespace: &'a str,
        data_key: &'a str,
        version: u32,
        data: &'a Value,
    }
    let envelope = BorrowedEnvelope {
        format_version: FORMAT_VERSION,
        namespace: &config.namespace,
        data_key: &config.data_key,
        version: config.version,
        data,
    };
    let started = measured.as_ref().map(|_| Instant::now());
    let serialized = serde_json::to_writer_pretty(&mut result, &envelope);
    if let Some(measured) = measured {
        *measured += elapsed_ms(started);
    }
    serialized.map_err(|error| error.to_string())?;
    Ok(Arc::new(result))
}

#[derive(Clone)]
enum Effect {
    Write(Arc<Snapshot>),
    Reset,
}
#[derive(Clone)]
struct Operation {
    serialize_ms: Option<f64>,
    revision: u64,
    effects: Vec<Effect>,
    submitted: Instant,
}
impl Operation {
    fn snapshot_bytes(&self) -> usize {
        self.effects
            .iter()
            .map(|effect| match effect {
                Effect::Write(snapshot) => snapshot.bytes.len(),
                Effect::Reset => 0,
            })
            .sum()
    }

    fn snapshots(&self) -> usize {
        self.effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Write(_)))
            .count()
    }
    fn last_snapshot(&self) -> Option<&Arc<Snapshot>> {
        self.effects.iter().rev().find_map(|effect| {
            if let Effect::Write(snapshot) = effect {
                Some(snapshot)
            } else {
                None
            }
        })
    }
    fn has_data(&self) -> bool {
        matches!(self.effects.last(), Some(Effect::Write(_)))
    }
}
struct QueuedTrace {
    session: u64,
    submit_ms: f64,
    accepted_at: Instant,
    retry: bool,
    attempt: u64,
    capture: bool,
}
struct Request {
    ticket: u64,
    operation: Operation,
    trace: Option<QueuedTrace>,
}
impl Request {
    // Copy diagnostic bytes from the accepted immutable snapshot on the
    // writer. Queue latency starts at admission, before any of this work.
    fn observation(&self) -> Option<SaveTiming> {
        let trace = self.trace.as_ref()?;
        let mut row = SaveTiming {
            mode: "background",
            session: trace.session,
            ticket: self.ticket,
            revision: self.operation.revision,
            serialize_ms: if trace.retry {
                0.
            } else {
                self.operation.serialize_ms.unwrap_or(0.)
            },
            retry: trace.retry,
            attempt: trace.attempt,
            snapshot_count: self.operation.snapshots(),
            submit_ms: trace.submit_ms,
            accepted_at: Some(trace.accepted_at),
            ..SaveTiming::default()
        };
        if let Some(snapshot) = self.operation.last_snapshot() {
            capture_trace_bytes(&mut row, &snapshot.bytes, trace.capture);
        }
        Some(row)
    }
}
#[derive(Clone)]
struct Completion {
    ticket: u64,
    revision: u64,
    result: Result<bool, String>,
    error_kind: Option<&'static str>,
    has_data: bool,
    finished: Instant,
}

fn publication_outcome(result: &Result<bool, String>, has_data: bool) -> &'static str {
    match result {
        Err(_) => "failed",
        Ok(_) if !has_data => "reset",
        Ok(true) => "published",
        Ok(false) => "already_published",
    }
}

struct Mailbox {
    accepted_snapshots: usize,
    trace: SaveHistory,
    queue: VecDeque<Request>,
    running: Option<u64>,
    running_revision: Option<(u64, bool)>,
    results: VecDeque<Completion>,
    next_ticket: u64,
    closed: bool,
    failed: bool,
    write_blocked: bool,
    writes: u64,
    resets: u64,
    recovery: Option<PathBuf>,
}
struct Shared {
    mailbox: Mutex<Mailbox>,
    wake: Condvar,
}
struct BackgroundOwnerGuard(Arc<SlotLease>);
impl Drop for BackgroundOwnerGuard {
    fn drop(&mut self) {
        self.0.background_owner.store(false, Ordering::Release);
    }
}
struct BackgroundPersistence {
    desired_attempt: u64,
    current_invalid: bool,
    loaded: bool,
    tracing: bool,
    trace_count: u64,
    config: PersistenceConfig,
    initial: BTreeMap<String, Value>,
    retired: Arc<AtomicBool>,
    writer: Option<PersistenceService>,
    standby: Option<mpsc::SyncSender<PersistenceService>>,
    shared: Arc<Shared>,
    session: u64,
    enabled: bool,
    desired: Option<Operation>,
    desired_revision: u64,
    published_revision: u64,
    latest_ticket: Option<u64>,
    desired_accepted: bool,
    published_ticket: Option<u64>,
    observed_ticket: u64,
    last_error: Option<String>,
    error_kind: Option<&'static str>,
    requests: u64,
    reset_requests: u64,
}
impl BackgroundPersistence {
    #[cfg(test)]
    fn new(service: PersistenceService) -> Self {
        Self::with_workspace(service, BufferReservation::workspace().unwrap())
    }
    fn with_workspace(mut service: PersistenceService, reservation: BufferReservation) -> Self {
        service.background_workspace = Some(reservation);
        if let SaveRevision::Bytes(bytes) = &mut service.source {
            bytes.shrink_to_fit();
        }
        let initial = service
            .data
            .take()
            .map(|data| BTreeMap::from([(service.config.data_key.clone(), data)]))
            .unwrap_or_default();
        let retired = service.retired.clone();
        // Accepted operations drain even if the Host is subsequently retired.
        // The old worker retains the OS lease until its last write completes.
        service.retired = Arc::new(AtomicBool::new(false));
        service.background_access = true;
        let write_blocked = service.write_blocked;
        Self {
            desired_attempt: 0,
            current_invalid: false,
            loaded: !initial.is_empty(),
            tracing: service.tracing,
            trace_count: 0,
            config: service.config.clone(),
            initial,
            retired,
            enabled: service.enabled,
            session: NEXT_SESSION.fetch_add(1, Ordering::Relaxed),
            last_error: service.last_error.clone(),
            error_kind: service.error_kind,
            writer: Some(service),
            standby: None,
            shared: Arc::new(Shared {
                mailbox: Mutex::new(Mailbox {
                    accepted_snapshots: 0,
                    trace: SaveHistory::default(),
                    queue: VecDeque::new(),
                    running: None,
                    running_revision: None,
                    results: VecDeque::new(),
                    next_ticket: 1,
                    closed: false,
                    failed: false,
                    write_blocked,
                    writes: 0,
                    resets: 0,
                    recovery: None,
                }),
                wake: Condvar::new(),
            }),
            desired: None,
            desired_revision: 0,
            published_revision: 0,
            latest_ticket: None,
            desired_accepted: false,
            published_ticket: None,
            observed_ticket: 0,
            requests: 0,
            reset_requests: 0,
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Mailbox> {
        self.shared
            .mailbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn prepare_worker(&mut self) -> Result<(), String> {
        if self.writer.is_none() || self.standby.is_some() {
            return Ok(());
        }
        // A single non-blocking handoff. An unused standby owns neither
        // the slot nor a snapshot and exits when its only sender is dropped.
        let (start, receive) = mpsc::sync_channel::<PersistenceService>(1);
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("persistence-writer".into())
            .spawn(move || {
                let Ok(mut writer) = receive.recv() else {
                    return;
                };
                let _owner = BackgroundOwnerGuard(writer._lease.clone());
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker(&mut writer, &shared);
                }))
                .is_err()
                {
                    fail_terminated_worker(&writer, &shared);
                }
            })
            .map_err(|error| format!("Cannot start persistence worker: {error}"))?;
        self.standby = Some(start);
        Ok(())
    }
    // Only a genuine capacity refusal can be retried automatically on close.
    // A fault or an ownership conflict always needs an explicit retry.
    fn submit(&mut self, retry: bool) -> Result<(), (&'static str, String)> {
        let started = self.tracing.then(Instant::now);
        if !self.enabled || self.retired.load(Ordering::Acquire) {
            return Err((
                "stopped",
                "Persistence is stopped; current state remains unsaved".into(),
            ));
        }
        let Some(operation) = self.desired.clone() else {
            return Err(("snapshot","Current persistence snapshot could not be prepared; create a valid current snapshot before retrying".into()));
        };
        if operation.revision != self.desired_revision {
            return Err((
                "snapshot",
                "Current persistence snapshot is unavailable".into(),
            ));
        }
        let blocked = || {
            ("failed_dependency", "Persistence queue is stopped after a failed publication; explicitly retry the current state".to_owned())
        };
        {
            let mailbox = self.lock();
            if mailbox.closed {
                return Err(("worker", "Persistence writer terminated with an unknown publication outcome; reopen the game to revalidate the save".into()));
            }
            if mailbox.failed && !retry {
                return Err(blocked());
            }
            if mailbox.queue.len() + usize::from(mailbox.running.is_some()) >= 2 {
                return Err((
                    "busy",
                    "Persistence queue is busy; current state is not yet saved".into(),
                ));
            }
            if mailbox.accepted_snapshots + operation.snapshots() > 2 {
                return Err((
                    "busy",
                    "Persistence snapshot queue is busy; current state is not yet saved".into(),
                ));
            }
        }
        if self.writer.is_some() {
            self.prepare_worker().map_err(|error| ("worker", error))?;
            let writer = self.writer.take().expect("writer before handoff");
            if writer
                ._lease
                .background_owner
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                self.writer = Some(writer);
                return Err(("owner", "Persistence slot already has an active background writer; stop and close the previous owner before transfer".into()));
            }
            let start = self.standby.take().expect("prepared persistence worker");
            if let Err(
                mpsc::TrySendError::Disconnected(writer) | mpsc::TrySendError::Full(writer),
            ) = start.try_send(writer)
            {
                writer
                    ._lease
                    .background_owner
                    .store(false, Ordering::Release);
                self.writer = Some(writer);
                return Err(("worker", "Persistence worker handoff failed".into()));
            }
        }
        let ticket = {
            let mut mailbox = self.lock();
            if mailbox.closed {
                return Err(("worker", "Persistence writer terminated with an unknown publication outcome; reopen the game to revalidate the save".into()));
            }
            // A running operation can have failed between capacity check and enqueue.
            if mailbox.failed && !retry {
                return Err(blocked());
            }
            if retry && (mailbox.running.is_some() || !mailbox.queue.is_empty()) {
                return Err((
                    "pending",
                    "Persistence still has accepted requests in flight".into(),
                ));
            }
            let ticket = mailbox.next_ticket;
            mailbox.next_ticket = ticket
                .checked_add(1)
                .ok_or_else(|| ("ticket", "Persistence ticket range exhausted".to_owned()))?;
            if retry {
                mailbox.failed = false;
            }
            let trace = self.tracing.then(|| QueuedTrace {
                session: self.session,
                submit_ms: elapsed_ms(started),
                accepted_at: Instant::now(),
                retry,
                attempt: self.desired_attempt + 1,
                capture: self.trace_count < 8,
            });
            mailbox.accepted_snapshots += operation.snapshots();
            mailbox.queue.push_back(Request {
                ticket,
                operation,
                trace,
            });
            ticket
        };
        self.latest_ticket = Some(ticket);
        self.desired_attempt += 1;
        self.trace_count += u64::from(self.tracing);
        self.desired_accepted = true;
        self.shared.wake.notify_one();
        Ok(())
    }
    fn latch(&mut self, kind: &'static str, error: String) -> String {
        self.error_kind = Some(kind);
        self.last_error = Some(error.clone());
        error
    }
    fn reject_current(&mut self, kind: &'static str, error: String) -> String {
        self.current_invalid = true;
        self.desired = None;
        self.desired_accepted = false;
        self.desired_revision = self.desired_revision.saturating_add(1);
        self.latch(kind, error)
    }
    fn collect(&mut self) -> Result<(), String> {
        if !self.has_pending_effects() {
            return Ok(());
        }
        // Receipts arrive in ticket order. Copy just the unseen suffix while
        // holding the lock, then apply it oldest first on the owner.
        let newest_first: Vec<_> = self
            .lock()
            .results
            .iter()
            .rev()
            .take_while(|result| result.ticket > self.observed_ticket)
            .cloned()
            .collect();
        let mut new_error = None;
        for result in newest_first.into_iter().rev() {
            if self.tracing {
                let mut mailbox = self.lock();
                if let Some(trace) = mailbox.trace.ticket_mut(result.ticket) {
                    trace.completion_age_ms = result.finished.elapsed().as_secs_f64() * 1000.;
                }
            }
            self.observed_ticket = result.ticket;
            match result.result {
                Ok(_) => {
                    self.loaded = result.has_data;
                    self.published_revision = result.revision;
                    self.published_ticket = Some(result.ticket);
                    if !self.current_invalid && result.revision == self.desired_revision {
                        self.last_error = None;
                        self.error_kind = None;
                    }
                }
                Err(error) => {
                    new_error = Some(self.latch(result.error_kind.unwrap_or("write"), error));
                }
            }
        }
        if let Some(error) = new_error {
            Err(error)
        } else {
            Ok(())
        }
    }
    fn release_collected_receipt(&mut self, ticket: u64) -> bool {
        // The writer may finish between collect() and this lock. Only the
        // owner advances observed_ticket, in publication order. Removing a
        // newer receipt here would lose its confirmation or its error.
        if ticket > self.observed_ticket {
            return false;
        }
        let mut mailbox = self.lock();
        if let Some(position) = mailbox
            .results
            .iter()
            .position(|result| result.ticket == ticket)
        {
            mailbox.results.remove(position);
            true
        } else {
            false
        }
    }
}
impl HostService for BackgroundPersistence {
    fn prepare_for_play(&mut self) {
        if self.enabled && !self.retired.load(Ordering::Acquire) {
            // Preparation is optional. Submit will try again and surface
            // any real failure with the still-unsaved revision intact.
            let _ = self.prepare_worker();
        }
    }
    fn background_writes_enabled(&self) -> bool {
        true
    }
    fn set_persistence_tracing(&mut self, enabled: bool) {
        self.tracing = enabled;
        self.trace_count = 0;
        self.lock().trace = SaveHistory::default();
    }
    fn initial_module_data(&self) -> BTreeMap<String, Value> {
        self.initial.clone()
    }
    fn restart_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        if self.has_pending_effects() {
            return Err("Saving progress. Wait for confirmation before restarting".into());
        }
        if self.has_unsaved_effects() {
            return Err("Progress is not saved. Resolve the save error before restarting".into());
        }
        if self.published_revision == 0 {
            return Ok(self.initial_module_data());
        }
        // The bounded retry snapshot is already retained. Decode it only on
        // explicit restart, without disk I/O or a second live JSON tree per tick.
        let last = self
            .desired
            .as_ref()
            .filter(|op| op.revision == self.published_revision)
            .and_then(|op| op.effects.last())
            .ok_or("Confirmed progress snapshot is unavailable")?;
        match last {
            Effect::Reset => Ok(BTreeMap::new()),
            Effect::Write(snapshot) => {
                let saved: Envelope = serde_json::from_slice(&snapshot.bytes)
                    .map_err(|error| format!("Read confirmed progress: {error}"))?;
                Ok(BTreeMap::from([(self.config.data_key.clone(), saved.data)]))
            }
        }
    }
    fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
        let _ = self.collect();
        if !self.enabled || self.retired.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut serialize_ms = 0.;
        let mut effects = Vec::new();
        let mut snapshots = 0;
        for event in events {
            if self.config.reset_event.as_ref() == Some(&event.name) {
                self.reset_requests = self.reset_requests.saturating_add(1);
                if event.payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    return Err(self.reject_current(
                        "reset",
                        "Persistence reset requires confirm=true; previous save preserved".into(),
                    ));
                }
                effects.push(Effect::Reset);
            } else if event.name == self.config.write_event {
                self.requests = self.requests.saturating_add(1);
                let Some(value) = event.payload.get(&self.config.payload_field) else {
                    return Err(self.reject_current(
                        "snapshot",
                        format!(
                            "Persistence event '{}' needs field '{}'",
                            event.name, self.config.payload_field
                        ),
                    ));
                };
                snapshots += 1;
                if snapshots > 2 {
                    return Err(self.reject_current("snapshot","Persistence batch exceeds two snapshots; no part of this batch was accepted".into()));
                }
                let snapshot = match snapshot_observed(
                    &self.config,
                    value,
                    self.tracing.then_some(&mut serialize_ms),
                ) {
                    Ok(snapshot) => snapshot,
                    Err(error) => return Err(self.reject_current("snapshot", error)),
                };
                effects.push(Effect::Write(snapshot));
            }
            if effects.len() > EFFECT_LIMIT {
                return Err(self.reject_current(
                    "snapshot",
                    "Persistence batch exceeds 64 effects; no part of this batch was accepted"
                        .into(),
                ));
            }
        }
        if effects.is_empty() {
            return Ok(());
        }
        self.desired_revision = self
            .desired_revision
            .checked_add(1)
            .ok_or("Persistence revision range exhausted")?;
        // Preserve unaccepted reset sequences; an unaccepted ordinary snapshot
        // may be superseded by the current state, but accepted work is immutable.
        if let Some(previous) = self.desired.as_ref().filter(|operation| {
            !self.desired_accepted
                && operation
                    .effects
                    .iter()
                    .any(|effect| matches!(effect, Effect::Reset))
        }) {
            let mut combined = previous.effects.clone();
            combined.extend(effects);
            effects = combined;
        }
        if effects.len() > EFFECT_LIMIT
            || effects
                .iter()
                .filter(|effect| matches!(effect, Effect::Write(_)))
                .count()
                > 2
        {
            return Err(self.reject_current("snapshot","Persistence pending batch exceeds its effect/snapshot limit; prepare a valid current snapshot".into()));
        }
        self.desired = Some(Operation {
            serialize_ms: self.tracing.then_some(serialize_ms),
            revision: self.desired_revision,
            effects,
            submitted: Instant::now(),
        });
        self.desired_attempt = 0;
        self.current_invalid = false;
        self.desired_accepted = false;
        self.submit(false)
            .map_err(|(kind, error)| self.latch(kind, error))
    }
    fn poll(&mut self) -> Result<(), String> {
        self.collect()
    }
    fn has_pending_effects(&self) -> bool {
        // Only this owner admits requests and collects their ordered results.
        // Rejection never advances latest_ticket. A completed request remains
        // pending until collect observes its receipt, including failures.
        self.latest_ticket.unwrap_or(0) > self.observed_ticket
    }
    fn has_unsaved_effects(&self) -> bool {
        self.current_invalid || self.desired_revision != self.published_revision
    }
    fn retry_pending(&mut self) -> Result<(), String> {
        let _ = self.collect();
        if !self.has_unsaved_effects() {
            return Ok(());
        }
        if self.has_pending_effects() {
            return Err("Persistence still has accepted requests in flight".into());
        }
        self.submit(true)
            .map_err(|(_, error)| self.latch("retry", error))
    }
    fn reset(&mut self) -> Result<(), String> {
        self.requests = 0;
        self.reset_requests = 0;
        Ok(())
    }
    fn effect_result(&self, session: u64, ticket: u64) -> Value {
        if session != self.session {
            return json!({"status":"unknown"});
        }
        let mailbox = self.lock();
        if ticket == 0 || ticket >= mailbox.next_ticket {
            drop(mailbox);
            return json!({"status":"unknown"});
        }
        if mailbox.running == Some(ticket)
            || mailbox.queue.iter().any(|request| request.ticket == ticket)
        {
            drop(mailbox);
            return json!({"status":"pending"});
        }
        let completion = mailbox
            .results
            .iter()
            .find(|result| result.ticket == ticket)
            .cloned();
        drop(mailbox);
        let Some(completion) = completion else {
            return json!({"status":"expired"});
        };
        let outcome = publication_outcome(&completion.result, completion.has_data);
        json!({
            "status": "completed",
            "session": session,
            "ticket": ticket,
            "revision": completion.revision,
            "result": outcome,
            "error": completion.result.err()
        })
    }
    fn acknowledge_effect(&mut self, session: u64, ticket: u64) -> bool {
        if session != self.session {
            return false;
        }
        // Collection updates current confirmation before a caller releases its receipt.
        let _ = self.collect();
        self.release_collected_receipt(ticket)
    }
    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.standby = None;
        }
    }
    fn stop(&mut self) {
        self.set_enabled(false);
    }
    fn diagnostics(&self) -> Value {
        self.capture_diagnostics(None)
    }

    fn frame_diagnostics(&self, id: &str, history: &mut crate::ServiceHistory) -> Value {
        self.capture_diagnostics(Some((id, history)))
    }
}
impl BackgroundPersistence {
    fn capture_diagnostics(&self, frame: Option<(&str, &mut crate::ServiceHistory)>) -> Value {
        let mailbox = self.lock();
        let pending = self.has_pending_effects();
        // Copy a consistent set under the writer lock. JSON construction,
        // path conversion and trace expansion must not delay publication.
        let writes = mailbox.writes;
        let resets = mailbox.resets;
        // A stopped queue may need Retry. Only the slot owner can report
        // read-only recovery mode to the game's presentation.
        let write_blocked = mailbox.write_blocked;
        let queued = mailbox.queue.len();
        let running = mailbox.running;
        let recovery = mailbox.recovery.clone();
        let trace = self.tracing.then(|| mailbox.trace.clone());
        let retry_on_close = self.error_kind == Some("busy")
            && !pending
            && !mailbox.failed
            && !self.desired_accepted
            && self.has_unsaved_effects()
            && self.enabled
            && !self.retired.load(Ordering::Acquire);
        drop(mailbox);
        let unsaved = self.has_unsaved_effects();
        let unsaved_age_ms = self
            .desired
            .as_ref()
            .filter(|_| unsaved)
            .map(|operation| operation.submitted.elapsed().as_secs_f64() * 1000.);
        let mut value = json!({
            "mode": "background",
            "enabled": self.enabled,
            "namespace": self.config.namespace,
            "slot": self.config.slot,
            "data_key": self.config.data_key,
            "version": self.config.version,
            "session": self.session,
            "loaded": self.loaded,
            "requests": self.requests,
            "writes": writes,
            "reset_requests": self.reset_requests,
            "resets": resets,
            "pending": pending,
            "unsaved": unsaved,
            "queue_len": queued,
            "running": running,
            "latest_ticket": self.latest_ticket,
            "published_ticket": self.published_ticket,
            "current_revision": self.desired_revision,
            "published_revision": self.published_revision,
            "snapshot_bytes": self.desired.as_ref().map_or(0, Operation::snapshot_bytes),
            "unsaved_age_ms": unsaved_age_ms,
            "write_blocked": write_blocked,
            "last_error": self.last_error,
            "error_kind": self.error_kind,
            "recovery_file": recovery.as_ref().map(|path| path.to_string_lossy().into_owned())
        });
        if retry_on_close {
            value["retry_on_close"] = Value::Bool(true);
        }
        if let Some(trace) = trace {
            trace.capture(&mut value, frame);
        }
        value
    }
}
impl Drop for BackgroundPersistence {
    fn drop(&mut self) {
        // Detached draining is intentional: Drop must not freeze UI on disk IO.
        // The worker keeps its lease, snapshots and publication state alive.
        self.lock().closed = true;
        self.shared.wake.notify_one();
    }
}

fn fail_terminated_worker(writer: &PersistenceService, shared: &Shared) {
    let mut mailbox = shared
        .mailbox
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    mailbox.closed = true;
    mailbox.failed = true;
    if let Some(ticket) = mailbox.running.take() {
        let (revision, has_data) = mailbox
            .running_revision
            .take()
            .expect("running request metadata");
        mailbox.results.push_back(Completion {
            ticket, revision, has_data,
            result: Err("Persistence worker terminated; publication outcome is unknown; reopen the game to revalidate the save".into()),
            error_kind: Some("worker"), finished: Instant::now(),
        });
    }
    while let Some(request) = mailbox.queue.pop_front() {
        if let Some(mut trace) = request.observation() {
            trace.outcome = "failed";
            trace.accepted_to_publication_ms = None;
            mailbox.trace.push(trace);
        }
        mailbox.results.push_back(Completion {
            ticket: request.ticket,
            revision: request.operation.revision,
            has_data: request.operation.has_data(),
            result: Err("Persistence failed_dependency: writer terminated; reopen the game".into()),
            error_kind: Some("failed_dependency"),
            finished: Instant::now(),
        });
    }
    mailbox.accepted_snapshots = 0;
    mailbox.write_blocked = writer.write_blocked;
    mailbox.writes = writer.writes;
    mailbox.resets = writer.resets;
    mailbox.recovery = writer.recovery_file.clone();
    while mailbox.results.len() > RESULT_LIMIT {
        mailbox.results.pop_front();
    }
}
fn worker(writer: &mut PersistenceService, shared: &Shared) {
    let mut progress: Option<(u64, usize)> = None;
    loop {
        let (request, dependency_failed) = {
            let mut mailbox = shared
                .mailbox
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while mailbox.queue.is_empty() && !mailbox.closed {
                mailbox = shared
                    .wake
                    .wait(mailbox)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            let Some(request) = mailbox.queue.pop_front() else {
                return;
            };
            mailbox.running = Some(request.ticket);
            mailbox.running_revision =
                Some((request.operation.revision, request.operation.has_data()));
            (request, mailbox.failed)
        };
        let mut trace = request.observation();
        let result = if dependency_failed {
            Err("Persistence failed_dependency: previous accepted request failed".into())
        } else {
            (|| {
                let start = progress
                    .filter(|(revision, _)| *revision == request.operation.revision)
                    .map_or(0, |(_, count)| count);
                let mut published = false;
                for (index, effect) in request.operation.effects.iter().enumerate().skip(start) {
                    match effect {
                        Effect::Reset => writer.reset_save_with(|from, to| fs::rename(from, to))?,
                        Effect::Write(snapshot) => {
                            published |= publish_prepared(writer, &snapshot.bytes, trace.as_mut())?;
                        }
                    }
                    progress = Some((request.operation.revision, index + 1));
                }
                Ok(published)
            })()
        };
        let mut mailbox = shared
            .mailbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        mailbox.failed |= result.is_err();
        mailbox.running = None;
        mailbox.running_revision = None;
        mailbox.accepted_snapshots -= request.operation.snapshots();
        mailbox.write_blocked = writer.write_blocked;
        mailbox.writes = writer.writes;
        mailbox.resets = writer.resets;
        mailbox.recovery = writer.recovery_file.clone();
        let has_data = request.operation.has_data();
        if let Some(mut trace) = trace {
            trace.outcome = publication_outcome(&result, has_data);
            if result.is_err() || !has_data {
                trace.accepted_to_publication_ms = None;
            }
            mailbox.trace.push(trace);
        }
        mailbox.results.push_back(Completion {
            ticket: request.ticket,
            revision: request.operation.revision,
            result,
            error_kind: if dependency_failed {
                Some("failed_dependency")
            } else {
                writer.error_kind
            },
            has_data,
            finished: Instant::now(),
        });
        while mailbox.results.len() > RESULT_LIMIT {
            mailbox.results.pop_front();
        }
    }
}
fn publish_prepared(
    writer: &mut PersistenceService,
    bytes: &[u8],
    mut trace: Option<&mut SaveTiming>,
) -> Result<bool, String> {
    let started = trace.as_ref().map(|_| Instant::now());
    let lease = writer._lease.clone();
    let _guard = lease
        .publication
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(trace) = &mut trace {
        trace.publication_lock_ms += elapsed_ms(started);
    }
    #[cfg(test)]
    if std::mem::take(&mut writer.panic_publication_once) {
        panic!("injected unwind inside publication lock before file mutation");
    }
    if writer.write_blocked {
        return Err(writer
            .last_error
            .clone()
            .unwrap_or("Persistence writes are blocked".into()));
    }
    let started = trace.as_ref().map(|_| Instant::now());
    let observed = observe_background_source(&writer.path).map_err(|error| {
        writer.write_blocked = writer.config.invalid_save == InvalidSavePolicy::ReadOnly;
        writer.latch(error.kind(), error.message)
    })?;
    if writer.source != observed || matches!(writer.source, SaveRevision::Unavailable) {
        decode_envelope(&writer.path, &observed, &writer.config).map_err(|error| {
            writer.write_blocked = writer.config.invalid_save == InvalidSavePolicy::ReadOnly;
            writer.latch(error.kind(), error.message)
        })?;
        writer.require_source(&observed)?;
    }
    if let Some(trace) = &mut trace {
        trace.source_ms += elapsed_ms(started);
    }
    if matches!(&observed, SaveRevision::Bytes(current) if current == bytes) {
        writer.clear_error();
        if let Some(trace) = &mut trace {
            record_publication(trace);
        }
        return Ok(false);
    }
    // Release the bounded read buffer before allocating the new owned revision.
    drop(observed);
    #[cfg(test)]
    if std::mem::take(&mut writer.fail_publication_once) {
        return Err(writer.latch("write", "injected publication failure".into()));
    }
    if !publish_atomic_observed(
        &writer.path,
        bytes,
        &writer.retired,
        |from, to| fs::rename(from, to),
        trace,
    )
    .map_err(|error| writer.latch("write", error))?
    {
        return Err("Persistence publication was cancelled".into());
    }
    writer.source = SaveRevision::Bytes(bytes.to_vec());
    writer.writes = writer.writes.saturating_add(1);
    writer.clear_error();
    Ok(true)
}
pub(super) fn observe_background_source(path: &Path) -> Result<SaveRevision, ReadError> {
    let mut file = match fs::File::open(path) {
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
    let mut bytes = Vec::with_capacity(8192);
    let mut chunk = [0u8; 8192];
    loop {
        let read = file.read(&mut chunk).map_err(|error| ReadError {
            message: format!("Cannot read persistence save: {error}"),
            io: true,
        })?;
        if read == 0 {
            return Ok(SaveRevision::Bytes(bytes));
        }
        if read > MAX_SAVE_BYTES - bytes.len() {
            return Err(ReadError {
                message: format!("Persistence save exceeds {MAX_SAVE_BYTES} bytes"),
                io: false,
            });
        }
        let needed = bytes.len() + read;
        if needed > bytes.capacity() {
            let capacity = needed.next_power_of_two().min(MAX_SAVE_BYTES);
            bytes.reserve_exact(capacity - bytes.len());
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static SERIAL: Mutex<()> = Mutex::new(());
        let guard = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while SNAPSHOT_MEMORY.load(Ordering::Acquire) != 0 {
            assert!(
                Instant::now() < deadline,
                "previous detached test writer did not release byte budget"
            );
            std::thread::yield_now();
        }
        guard
    }
    fn fixture(label: &str) -> (PathBuf, BackgroundPersistence) {
        let root = super::super::tests::root(label);
        let mut config = super::super::tests::config("async-fixture");
        config.reset_event = Some("fixture.reset".into());
        let service =
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap();
        (root, BackgroundPersistence::new(service))
    }
    fn save(data: Value) -> GameEvent {
        GameEvent::new("fixture.save", json!({"data":data}))
    }
    fn drain(service: &mut BackgroundPersistence) {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while service.has_pending_effects() {
            assert!(
                Instant::now() < deadline,
                "background writer did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
            let _ = service.poll();
        }
        let _ = service.poll();
    }
    fn published(root: &Path) -> Value {
        let path = root
            .join(format!("ns-{}", hex(b"async-fixture")))
            .join(format!("slot-{}.json", hex(b"state")));
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap()["data"].clone()
    }
    #[test]
    fn idle_owner_polls_without_acquiring_the_writer_mailbox() {
        let _serial = serial();
        let (root, mut service) = fixture("async-idle-poll");
        service.consume(&[save(json!({"value":1}))]).unwrap();
        drain(&mut service);
        let shared = service.shared.clone();
        let (sent, done) = mpsc::sync_channel(1);
        let idle = std::thread::scope(|scope| {
            let held = shared.mailbox.lock().unwrap();
            scope.spawn(|| {
                assert!(!service.has_pending_effects());
                service.poll().unwrap();
                service.consume(&[]).unwrap();
                sent.send(()).unwrap();
            });
            let result = done.recv_timeout(std::time::Duration::from_secs(5));
            drop(held);
            result
        });
        idle.expect("an idle game step waited for the writer mailbox");
        assert_eq!(service.observed_ticket, 1);
        assert_eq!(
            service.effect_result(service.session, 1)["status"],
            "completed"
        );
        drop(service);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn play_prepares_only_the_selected_writer_without_claiming_ownership() {
        let _serial = serial();
        let root = super::super::tests::root("async-standby");
        let config = super::super::tests::config("async-fixture");
        let service =
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap();
        let lease = service._lease.clone();
        let path = service.path.clone();
        let mut owner = PersistenceOwner::new(service);
        owner.prepare_for_play();
        assert!(owner.background.is_none());
        owner.enable_background_writes().unwrap();
        owner.prepare_for_play();
        owner.prepare_for_play();
        assert!(owner.background.as_ref().unwrap().standby.is_some());
        assert!(!lease.background_owner.load(Ordering::Acquire));
        assert!(!owner.has_pending_effects() && !path.exists());
        owner.stop();
        owner.prepare_for_play();
        assert!(owner.background.as_ref().unwrap().standby.is_none());
        owner.set_enabled(true);
        owner.prepare_for_play();
        owner.consume(&[save(json!({"progress":1}))]).unwrap();
        assert!(lease.background_owner.load(Ordering::Acquire));
        owner.prepare_for_play();
        let background = owner.background.as_mut().unwrap();
        assert!(background.standby.is_none() && background.writer.is_none());
        drain(background);
        assert_eq!(published(&root), json!({"progress":1}));
        drop(owner);
        drop(lease);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn disconnected_standby_preserves_slot_and_revision_for_explicit_retry() {
        let _serial = serial();
        let (root, mut service) = fixture("async-standby-disconnected");
        let writer = service.writer.as_ref().unwrap();
        let path = writer.path.clone();
        let lease = writer._lease.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(receiver);
        service.standby = Some(sender);
        let error = service.consume(&[save(json!({"progress":2}))]).unwrap_err();
        assert!(error.contains("handoff"));
        assert_eq!(service.error_kind, Some("worker"));
        assert!(service.writer.is_some());
        assert!(!lease.background_owner.load(Ordering::Acquire));
        assert!(service.has_unsaved_effects() && !service.has_pending_effects());
        assert!(!path.exists());
        service.retry_pending().unwrap();
        drain(&mut service);
        assert!(!service.has_unsaved_effects());
        assert_eq!(published(&root), json!({"progress":2}));
        drop(service);
        drop(lease);
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn writer_unwind_fails_accepted_dependants_and_releases_owner_without_retry() {
        let _serial = serial();
        let (root, mut service) = fixture("async-writer-unwind");
        let writer = service.writer.as_mut().unwrap();
        writer.write(&json!({"previous":1,"opaque":null})).unwrap();
        let path = writer.path.clone();
        let previous = fs::read(&path).unwrap();
        let lease = writer._lease.clone();
        writer.panic_publication_once = true;
        let shared = service.shared.clone();
        let guard = lease.publication.lock().unwrap();
        service.consume(&[save(json!({"next":2}))]).unwrap();
        service.consume(&[save(json!({"dependent":3}))]).unwrap();
        assert!(lease.background_owner.load(Ordering::Acquire));
        assert!(service.has_pending_effects());
        drop(guard);
        // Wait for actual thread teardown, not a guessed publication delay.
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Arc::strong_count(&shared) > 2 {
            assert!(
                Instant::now() < deadline,
                "panicking writer did not terminate"
            );
            std::thread::yield_now();
        }
        let _ = service.poll();
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert!(
            !service.has_pending_effects(),
            "dead writer cannot remain pending"
        );
        assert!(service.has_unsaved_effects());
        assert!(!lease.background_owner.load(Ordering::Acquire));
        assert_eq!(
            service.effect_result(service.session, 1)["result"],
            json!("failed")
        );
        assert!(
            service.effect_result(service.session, 2)["error"]
                .as_str()
                .unwrap()
                .contains("failed_dependency")
        );
        assert!(service.diagnostics().get("retry_on_close").is_none());
        let writes = service.diagnostics()["writes"].clone();
        service.consume(&[]).unwrap();
        service.reset().unwrap();
        let _ = service.poll();
        assert_eq!(service.diagnostics()["writes"], writes);
        assert_eq!(fs::read(&path).unwrap(), previous);
        assert!(service.consume(&[save(json!({"automatic":4}))]).is_err());
        assert!(service.retry_pending().unwrap_err().contains("reopen"));
        assert!(!service.has_pending_effects());
        assert_eq!(fs::read(&path).unwrap(), previous);
        // A fresh live owner may acquire the same lease after teardown.
        let mut replacement = BackgroundPersistence::new(
            PersistenceService::new(
                &root,
                service.config.clone(),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap(),
        );
        replacement
            .consume(&[save(json!({"explicit_new_owner":5}))])
            .unwrap();
        drain(&mut replacement);
        assert!(!replacement.has_unsaved_effects());
        assert_eq!(published(&root), json!({"explicit_new_owner":5}));
    }
    #[test]
    fn background_source_read_grows_for_exact_bytes_but_never_accepts_oversize() {
        let root = super::super::tests::root("async-read-buffer");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("source.json");
        assert!(matches!(
            observe_background_source(&path).unwrap(),
            SaveRevision::Absent
        ));
        for length in [0, 17, 8192, 8193, MAX_SAVE_BYTES] {
            let expected: Vec<u8> = (0..length).map(|i| (i % 251) as u8).collect();
            fs::write(&path, &expected).unwrap();
            let SaveRevision::Bytes(actual) = observe_background_source(&path).unwrap() else {
                panic!("existing source must retain every byte");
            };
            assert_eq!(actual, expected);
            assert!(actual.capacity() <= MAX_SAVE_BYTES);
            if length <= 8192 {
                assert_eq!(
                    actual.capacity(),
                    8192,
                    "small source must not reserve 8 MiB"
                );
            }
        }
        fs::write(&path, vec![7; MAX_SAVE_BYTES + 1]).unwrap();
        let error = observe_background_source(&path).err().unwrap();
        assert!(!error.io);
        assert!(error.message.contains("exceeds"));
        // A same-size edit must not be mistaken for the preceding source.
        fs::write(&path, b"first").unwrap();
        let before = observe_background_source(&path).unwrap();
        fs::write(&path, b"other").unwrap();
        assert!(before != observe_background_source(&path).unwrap());
    }
    #[test]
    fn bounded_queue_keeps_accepted_order_and_undo_requires_current_confirmation() {
        let _serial = serial();
        let (root, mut service) = fixture("async-queue");
        service.set_persistence_tracing(true);
        let lease = service.writer.as_ref().unwrap()._lease.clone();
        let guard = lease.publication.lock().unwrap();
        service
            .consume(&[save(json!({"value":1,"unknown":null}))])
            .unwrap();
        service
            .consume(&[save(json!({"value":2,"unknown":null}))])
            .unwrap();
        assert!(
            service
                .consume(&[save(json!({"value":1,"unknown":null}))])
                .unwrap_err()
                .contains("busy")
        );
        assert!(service.has_unsaved_effects());
        assert_eq!(
            service.effect_result(service.session, 1)["status"],
            json!("pending")
        );
        drop(guard);
        drain(&mut service);
        assert_eq!(published(&root), json!({"value":2,"unknown":null}));
        assert!(service.has_unsaved_effects());
        assert!(
            service.last_error.is_some(),
            "old publication must not clear current busy error"
        );
        assert_eq!(service.diagnostics()["error_kind"], "busy");
        assert_eq!(service.diagnostics()["retry_on_close"], true);
        service.retry_pending().unwrap();
        drain(&mut service);
        assert_eq!(published(&root), json!({"value":1,"unknown":null}));
        assert!(!service.has_unsaved_effects());
        assert!(service.last_error.is_none());
        assert_eq!(
            service.effect_result(service.session, 3)["result"],
            json!("published")
        );
        assert_eq!(
            service.effect_result(service.session + 1, 3)["status"],
            json!("unknown")
        );
        let trace = service.diagnostics()["save_trace"][2].clone();
        assert_eq!(trace["retry"], json!(true));
        assert_eq!(
            trace["attempt"],
            json!(1),
            "busy submission was never accepted"
        );
    }
    #[test]
    fn source_substitution_fails_without_replacing_and_retry_needs_original_revision() {
        let _serial = serial();
        let (root, mut service) = fixture("async-stale");
        let path = service.writer.as_ref().unwrap().path.clone();
        service.consume(&[save(json!({"first":true}))]).unwrap();
        drain(&mut service);
        let original = fs::read(&path).unwrap();
        let changed = String::from_utf8(original.clone())
            .unwrap()
            .replace("true", "false");
        fs::write(&path, &changed).unwrap();
        service.consume(&[save(json!({"second":true}))]).unwrap();
        drain(&mut service);
        assert!(service.has_unsaved_effects());
        assert!(
            service
                .last_error
                .as_ref()
                .unwrap()
                .contains("changed since")
        );
        assert_eq!(fs::read(&path).unwrap(), changed.as_bytes());
        service.reset().unwrap();
        assert!(service.last_error.is_some());
        fs::write(&path, &original).unwrap();
        service.retry_pending().unwrap();
        drain(&mut service);
        assert_eq!(published(&root), json!({"second":true}));
    }
    #[test]
    fn disable_stops_new_effects_but_keeps_lease_and_drains_accepted_snapshot() {
        let _serial = serial();
        let (root, mut service) = fixture("async-disable");
        let lease = service.writer.as_ref().unwrap()._lease.clone();
        let guard = lease.publication.lock().unwrap();
        service.consume(&[save(json!({"accepted":1}))]).unwrap();
        service.set_enabled(false);
        service.consume(&[save(json!({"discarded":2}))]).unwrap();
        assert!(service.has_pending_effects());
        drop(guard);
        drain(&mut service);
        assert_eq!(published(&root), json!({"accepted":1}));
        service.poll().unwrap();
        assert_eq!(service.diagnostics()["writes"], json!(1));
    }
    #[test]
    fn background_reports_read_only_until_confirmed_recovery() {
        let _serial = serial();
        let root = super::super::tests::root("async-read-only");
        let mut config = super::super::tests::config("async-fixture");
        config.reset_event = Some("fixture.reset".into());
        config.invalid_save = InvalidSavePolicy::ReadOnly;
        let open = || {
            PersistenceService::new(&root, config.clone(), Arc::new(AtomicBool::new(false)))
                .unwrap()
        };
        let path = open().path.clone();
        fs::write(&path, b"broken").unwrap();
        let mut service = BackgroundPersistence::new(open());
        assert_eq!(service.diagnostics()["write_blocked"], true);
        service
            .consume(&[
                GameEvent::new("fixture.reset", json!({"confirm":true})),
                save(json!({"fresh":1})),
            ])
            .unwrap();
        drain(&mut service);
        let status = service.diagnostics();
        assert_eq!(status["write_blocked"], false);
        assert!(status["last_error"].is_null());
        assert_eq!(
            fs::read(status["recovery_file"].as_str().unwrap()).unwrap(),
            b"broken"
        );
        assert_eq!(published(&root), json!({"fresh":1}));
    }
    #[test]
    fn reset_and_save_are_ordered_with_recovery_and_same_version_one_bytes() {
        let _serial = serial();
        let (root, mut service) = fixture("async-reset");
        service.consume(&[save(json!({"old":1}))]).unwrap();
        drain(&mut service);
        service
            .consume(&[
                GameEvent::new("fixture.reset", json!({"confirm":true})),
                save(json!({"new":null,"nested":{"x":[1,2]}})),
            ])
            .unwrap();
        drain(&mut service);
        assert_eq!(published(&root), json!({"new":null,"nested":{"x":[1,2]}}));
        let recovery = service.diagnostics()["recovery_file"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(recovery).unwrap()).unwrap()["data"],
            json!({"old":1})
        );
        assert!(!service.has_unsaved_effects());
        assert_eq!(service.diagnostics()["resets"], json!(1));
    }
    #[test]
    fn oversized_snapshot_never_publishes_or_confirms_old_state_as_current() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-size");
        service.consume(&[save(json!({"old":1}))]).unwrap();
        drain(&mut service);
        let error = service
            .consume(&[save(json!("x".repeat(MAX_SAVE_BYTES)))])
            .unwrap_err();
        assert!(error.contains("exceeds"));
        assert!(service.has_unsaved_effects());
        assert!(service.retry_pending().is_err());
        service.consume(&[save(json!({"valid":2}))]).unwrap();
        drain(&mut service);
        assert!(!service.has_unsaved_effects());
    }
    #[test]
    fn receipts_expire_without_turning_missing_or_other_session_into_success() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-receipts");
        for n in 0..=RESULT_LIMIT {
            service.consume(&[save(json!(n))]).unwrap();
            drain(&mut service);
        }
        assert_eq!(
            service.effect_result(service.session, 1)["status"],
            json!("expired")
        );
        assert_eq!(
            service.effect_result(service.session, RESULT_LIMIT as u64 + 1)["status"],
            json!("completed")
        );
        assert_eq!(
            service.effect_result(service.session, 0)["status"],
            json!("unknown")
        );
        assert_eq!(
            service.effect_result(service.session, 1000)["status"],
            json!("unknown")
        );
        assert!(service.lock().results.len() <= RESULT_LIMIT);
    }
    #[test]
    fn synchronous_retry_survives_a_temporary_owner_but_never_replaces_its_newer_file() {
        let _serial = serial();
        let (root, mut owner) = fixture("sync-retry-owner");
        let mut saved = PersistenceService::new(
            &root,
            owner.config.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        saved
            .write_with(&json!({"unconfirmed":1}), |_, _| {
                Err(std::io::ErrorKind::PermissionDenied.into())
            })
            .unwrap_err();
        owner.consume(&[save(json!({"active":2}))]).unwrap();
        drain(&mut owner);
        saved.retry_pending().unwrap_err();
        assert_eq!(saved.error_kind, Some("owner"));
        assert!(saved.can_retry());
        let shared = owner.shared.clone();
        drop(owner);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Arc::strong_count(&shared) > 1 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        saved.retry_pending().unwrap_err();
        assert_eq!(saved.error_kind, Some("stale_save"));
        assert!(!saved.can_retry());
        assert_eq!(published(&root), json!({"active":2}));
    }

    #[test]
    fn same_process_sync_and_async_candidates_cannot_publish_over_active_writer() {
        let _serial = serial();
        let (root, mut service) = fixture("async-owner");
        let config = service.config.clone();
        let mut synchronous =
            PersistenceService::new(&root, config.clone(), Arc::new(AtomicBool::new(false)))
                .unwrap();
        let mut candidate = BackgroundPersistence::new(
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap(),
        );
        service.consume(&[save(json!({"active":1}))]).unwrap();
        drain(&mut service);
        assert!(
            synchronous
                .write(&json!({"overwrite":2}))
                .unwrap_err()
                .contains("active background writer")
        );
        assert!(synchronous.has_unsaved_effects());
        assert_eq!(synchronous.diagnostics()["error_kind"], "owner");
        assert!(
            candidate
                .consume(&[save(json!({"overwrite":3}))])
                .unwrap_err()
                .contains("active background writer")
        );
        assert_ne!(
            candidate.diagnostics()["error_kind"],
            "busy",
            "an ownership conflict must not permit automatic retry on close"
        );
        assert!(candidate.diagnostics().get("retry_on_close").is_none());
        assert_eq!(published(&root), json!({"active":1}));
        let shared = service.shared.clone();
        drop(service);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while Arc::strong_count(&shared) > 1 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        candidate.retry_pending().unwrap();
        drain(&mut candidate);
        assert!(
            candidate
                .last_error
                .as_ref()
                .unwrap()
                .contains("changed since")
        );
        assert_eq!(published(&root), json!({"active":1}));
    }
    #[test]
    fn failed_request_stops_accepted_dependants_and_idle_never_retries() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-dependency");
        let lease = service.writer.as_ref().unwrap()._lease.clone();
        let path = service.writer.as_ref().unwrap().path.clone();
        let guard = lease.publication.lock().unwrap();
        service.consume(&[save(json!({"first":1}))]).unwrap();
        service.consume(&[save(json!({"second":2}))]).unwrap();
        fs::write(&path, b"corrupt").unwrap();
        drop(guard);
        drain(&mut service);
        assert_eq!(
            service.effect_result(service.session, 1)["result"],
            json!("failed")
        );
        assert!(
            service.effect_result(service.session, 2)["error"]
                .as_str()
                .unwrap()
                .contains("failed_dependency")
        );
        let writes = service.diagnostics()["writes"].clone();
        service.consume(&[]).unwrap();
        service.reset().unwrap();
        service.poll().unwrap();
        assert_eq!(service.diagnostics()["writes"], writes);
        assert_eq!(fs::read(&path).unwrap(), b"corrupt");
        assert!(
            service
                .consume(&[save(json!({"third":3}))])
                .unwrap_err()
                .contains("explicitly retry")
        );
        assert_ne!(
            service.diagnostics()["error_kind"],
            "busy",
            "a new save after publication failure must still require explicit retry"
        );
        assert!(service.diagnostics().get("retry_on_close").is_none());
        fs::remove_file(&path).unwrap();
        service.retry_pending().unwrap();
        drain(&mut service);
        assert_eq!(service.diagnostics()["writes"], json!(1));
        assert!(!service.has_unsaved_effects());
    }
    #[test]
    fn held_frame_keeps_original_receipts_without_expanding_them_in_live_status() {
        let _serial = serial();
        let (root, mut background) = fixture("frame-history");
        let mut sync = PersistenceService::new(
            &root.join("sync"),
            background.config.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        background.set_persistence_tracing(true);
        sync.set_persistence_tracing(true);
        let input = [save(json!({"value":1,"unknown":null}))];
        background.consume(&input).unwrap();
        drain(&mut background);
        sync.consume(&input).unwrap();
        let mut services = crate::HostServices::default();
        services
            .services
            .insert("a".into(), Box::new(PersistenceOwner::new(sync)));
        services.services.insert(
            "b".into(),
            Box::new(PersistenceOwner {
                synchronous: None,
                background: Some(background),
                consumed: true,
            }),
        );
        let original = services.diagnostics();
        let (mut live, first) = services.frame_diagnostics();
        let (_, second) = services.frame_diagnostics();
        for id in ["a", "b"] {
            assert_eq!(original[id]["save_trace"][0]["outcome"], "published");
            assert!(live[id].get("save_trace").is_none());
            assert!(Arc::ptr_eq(
                first.saves[id].0.as_ref().unwrap(),
                second.saves[id].0.as_ref().unwrap(),
            ));
        }
        services.consume(&[save(json!({"value":2}))]).unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while services.has_pending_effects() {
            assert!(Instant::now() < deadline, "second publication timed out");
            services.poll().unwrap();
            std::thread::yield_now();
        }
        let latest = services.diagnostics();
        for id in ["a", "b"] {
            assert_eq!(latest[id]["save_trace"].as_array().unwrap().len(), 2);
        }
        services.set_persistence_tracing(false);
        let (untraced, empty) = services.frame_diagnostics();
        assert!(empty.saves.is_empty());
        assert_eq!(untraced, services.diagnostics());
        first.include_in(&mut live);
        assert_eq!(live, original);
    }

    #[test]
    fn trace_is_opt_in_bounded_and_has_exact_same_serialized_bytes_as_sync() {
        let _serial = serial();
        let (root, mut service) = fixture("async-trace");
        assert!(service.diagnostics().get("save_trace").is_none());
        let sync_root = root.join("sync");
        let mut sync = PersistenceService::new(
            &sync_root,
            service.config.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        service.set_persistence_tracing(true);
        sync.set_persistence_tracing(true);
        let data = json!({"unknown":{"explicit":null},"history":[1,2,3],"exact":10.0});
        service.consume(&[save(data.clone())]).unwrap();
        drain(&mut service);
        sync.consume(&[save(data)]).unwrap();
        let a = service.diagnostics()["save_trace"][0].clone();
        let b = sync.diagnostics()["save_trace"][0].clone();
        assert_eq!(a["bytes_complete"], json!(true));
        assert_eq!(a["bytes_hex"], b["bytes_hex"]);
        assert_eq!(a["outcome"], json!("published"));
        assert_eq!(a["mode"], json!("background"));
        assert_eq!(b["mode"], json!("sync"));
        assert!(a["sync_ms"].as_f64().unwrap() >= 0.);
        service.set_persistence_tracing(false);
        assert!(service.diagnostics().get("save_trace").is_none());
    }
    #[test]
    fn acknowledgement_cannot_erase_a_result_arriving_after_collection() {
        let _serial = serial();
        for fail in [false, true] {
            let (root, mut service) = fixture(if fail {
                "async-ack-error"
            } else {
                "async-ack-ok"
            });
            let writer = service.writer.as_mut().unwrap();
            writer.fail_publication_once = fail;
            let lease = writer._lease.clone();
            let guard = lease.publication.lock().unwrap();
            service.consume(&[save(json!({"progress":42}))]).unwrap();

            // Split the two phases of acknowledge_effect at the precise race
            // boundary. Let the actual writer finish without polling the owner.
            service.collect().unwrap();
            assert_eq!(service.observed_ticket, 0);
            drop(guard);
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while service.effect_result(service.session, 1)["status"] == "pending" {
                assert!(
                    Instant::now() < deadline,
                    "writer did not publish a receipt"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(
                service.effect_result(service.session, 1)["status"],
                "completed"
            );
            assert!(!service.release_collected_receipt(1));
            assert!(service.has_pending_effects());
            assert!(service.has_unsaved_effects());

            assert!(service.acknowledge_effect(service.session, 1));
            assert_eq!(
                service.effect_result(service.session, 1)["status"],
                "expired"
            );
            assert!(!service.has_pending_effects());
            assert_eq!(service.observed_ticket, 1);
            assert_eq!(service.has_unsaved_effects(), fail);
            assert_eq!(service.last_error.is_some(), fail);
            assert_eq!(service.diagnostics()["write_blocked"], false);
            if fail {
                assert_eq!(service.published_ticket, None);
                service.retry_pending().unwrap();
                drain(&mut service);
                assert_eq!(service.published_ticket, Some(2));
            } else {
                assert_eq!(service.published_ticket, Some(1));
            }
            assert!(!service.has_unsaved_effects());
            assert_eq!(published(&root), json!({"progress":42}));
        }
    }
    #[test]
    fn explicit_receipt_acknowledgement_expires_only_completed_local_ticket() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-ack");
        let lease = service.writer.as_ref().unwrap()._lease.clone();
        let guard = lease.publication.lock().unwrap();
        service.consume(&[save(json!(1))]).unwrap();
        assert!(!service.acknowledge_effect(service.session, 1));
        drop(guard);
        drain(&mut service);
        let receipt = service.effect_result(service.session, 1);
        assert_eq!(receipt["result"], json!("published"));
        assert!(!service.acknowledge_effect(service.session + 1, 1));
        assert!(service.acknowledge_effect(service.session, 1));
        assert_eq!(
            service.effect_result(service.session, 1)["status"],
            json!("expired")
        );
        assert_eq!(
            receipt["result"],
            json!("published"),
            "caller-owned immutable receipt survives ACK"
        );
        assert!(!service.has_unsaved_effects());
    }
    #[test]
    fn blocked_publication_in_one_slot_does_not_block_another_slot() {
        let _serial = serial();
        let (root, mut blocked) = fixture("async-slots");
        let mut config = blocked.config.clone();
        config.slot = "independent".into();
        let mut independent = BackgroundPersistence::new(
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap(),
        );
        let lease = blocked.writer.as_ref().unwrap()._lease.clone();
        let guard = lease.publication.lock().unwrap();
        blocked.consume(&[save(json!({"blocked":1}))]).unwrap();
        independent
            .consume(&[save(json!({"independent":2}))])
            .unwrap();
        drain(&mut independent);
        assert!(!independent.has_unsaved_effects());
        assert!(blocked.has_pending_effects());
        drop(guard);
        drain(&mut blocked);
        assert!(!blocked.has_unsaved_effects());
    }
    #[test]
    fn snapshot_allocates_for_the_payload_but_reserves_the_full_admission_budget() {
        let _serial = serial();
        let config = super::super::tests::config("snapshot-growth");
        let overhead = snapshot(&config, &json!("")).unwrap().bytes.len();
        for size in [1024, 8192, 8193, MAX_SAVE_BYTES] {
            let data = json!("x".repeat(size - overhead));
            let saved = snapshot(&config, &data).unwrap();
            assert_eq!(saved.bytes.len(), size);
            assert_eq!(saved.bytes.capacity(), size.max(8192).next_power_of_two());
            assert_eq!(
                SNAPSHOT_MEMORY.load(Ordering::Acquire),
                MAX_SAVE_BYTES as u64
            );
        }
        let oversized = json!("x".repeat(MAX_SAVE_BYTES + 1 - overhead));
        assert!(
            snapshot(&config, &oversized)
                .unwrap_err()
                .contains("exceeds")
        );
        assert_eq!(SNAPSHOT_MEMORY.load(Ordering::Acquire), 0);
    }

    #[test]
    fn aggregate_snapshot_admission_rejects_and_recovers_without_unbounded_buffers() {
        let _serial = serial();
        let config = super::super::tests::config("memory-fixture");
        let mut snapshots = Vec::new();
        for _ in 0..8 {
            snapshots.push(snapshot(&config, &json!({"opaque":null})).unwrap());
        }
        assert!(snapshot(&config, &json!(1)).unwrap_err().contains("64 MiB"));
        snapshots.pop();
        snapshots.push(snapshot(&config, &json!([1, 2, 3])).unwrap());
        assert_eq!(snapshots.len(), 8);
        drop(snapshots);
        assert_eq!(SNAPSHOT_MEMORY.load(Ordering::Acquire), 0);
    }
    #[test]
    fn large_snapshot_preserves_unknown_values_and_matches_synchronous_file() {
        let _serial = serial();
        let (root, mut asynchronous) = fixture("async-large");
        let sync_root = root.join("sync");
        let mut synchronous = PersistenceService::new(
            &sync_root,
            asynchronous.config.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let data = json!({"history":[{"opaque":"x".repeat(1024*1024),"null":null}],"maximum":10.0,"foreign":{"id":"Stable/ID"}});
        asynchronous.consume(&[save(data.clone())]).unwrap();
        drain(&mut asynchronous);
        synchronous.consume(&[save(data.clone())]).unwrap();
        assert_eq!(published(&root), data);
        let async_path = root
            .join(format!("ns-{}", hex(b"async-fixture")))
            .join(format!("slot-{}.json", hex(b"state")));
        assert_eq!(
            fs::read(async_path).unwrap(),
            fs::read(&synchronous.path).unwrap()
        );
    }
    #[test]
    fn reset_success_then_publication_failure_retries_snapshot_without_repeating_reset() {
        let _serial = serial();
        let (root, initial) = fixture("async-partial-reset");
        let path = initial.writer.as_ref().unwrap().path.clone();
        // Seed using a separate owner before the background writer is active.
        let mut seed = PersistenceService::new(
            &root,
            initial.config.clone(),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        seed.write(&json!({"old":1})).unwrap();
        let original = fs::read(&path).unwrap();
        let mut config = initial.config.clone();
        config.invalid_save = InvalidSavePolicy::ReadOnly;
        drop(initial);
        drop(seed);
        let mut writer =
            PersistenceService::new(&root, config, Arc::new(AtomicBool::new(false))).unwrap();
        writer.config.reset_event = Some("fixture.reset".into());
        writer.fail_publication_once = true;
        let mut service = BackgroundPersistence::new(writer);
        service
            .consume(&[
                GameEvent::new("fixture.reset", json!({"confirm":true})),
                save(json!({"new":2})),
            ])
            .unwrap();
        drain(&mut service);
        assert!(service.has_unsaved_effects());
        let recovery = service.diagnostics()["recovery_file"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(fs::read(&recovery).unwrap(), original);
        assert!(!path.exists());
        service.retry_pending().unwrap();
        drain(&mut service);
        assert_eq!(published(&root), json!({"new":2}));
        assert_eq!(service.diagnostics()["resets"], json!(1));
        assert_eq!(fs::read(&recovery).unwrap(), original);
    }
    #[test]
    fn malformed_current_events_cannot_confirm_previously_published_state() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-malformed");
        service.consume(&[save(json!({"old":1}))]).unwrap();
        drain(&mut service);
        let published = service.published_revision;
        assert!(
            service
                .consume(&[GameEvent::new("fixture.save", json!({"wrong":2}))])
                .is_err()
        );
        assert!(service.has_unsaved_effects());
        assert!(service.last_error.is_some());
        assert!(service.retry_pending().is_err());
        assert_eq!(service.published_revision, published);
        service.poll().unwrap();
        assert!(service.has_unsaved_effects());
        assert!(
            service
                .consume(&[GameEvent::new("fixture.reset", json!({"confirm":false}))])
                .is_err()
        );
        assert!(service.has_unsaved_effects());
        assert!(service.retry_pending().is_err());
        service.consume(&[save(json!({"new":3}))]).unwrap();
        drain(&mut service);
        assert!(!service.has_unsaved_effects());
        assert!(service.last_error.is_none());
    }
    #[test]
    fn terminal_reset_reports_an_empty_slot_even_after_a_write_in_the_same_batch() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-reset-outcome");
        let path = service.writer.as_ref().unwrap().path.clone();
        service.set_persistence_tracing(true);
        let reset = || GameEvent::new("fixture.reset", json!({"confirm":true}));
        service.consume(&[save(json!(1))]).unwrap();
        assert!(
            service
                .restart_module_data()
                .unwrap_err()
                .contains("Wait for confirmation")
        );
        drain(&mut service);
        assert!(path.is_file());
        for (ticket, events) in [(2, vec![reset()]), (3, vec![save(json!(2)), reset()])] {
            service.consume(&events).unwrap();
            drain(&mut service);
            assert!(!path.exists());
            assert!(!service.has_unsaved_effects());
            assert!(service.restart_module_data().unwrap().is_empty());
            let receipt = service.effect_result(service.session, ticket);
            assert_eq!(receipt["result"], "reset");
            let diagnostics = service.diagnostics();
            assert_eq!(diagnostics["loaded"], false);
            let row = diagnostics["save_trace"]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            assert_eq!(row["ticket"], ticket);
            assert_eq!(row["outcome"], receipt["result"]);
            assert!(row["accepted_to_publication_ms"].is_null());
        }
        service.consume(&[reset(), save(json!(3))]).unwrap();
        drain(&mut service);
        assert_eq!(
            service.restart_module_data().unwrap()[&service.config.data_key],
            json!(3)
        );
        assert_eq!(
            service.effect_result(service.session, 4)["result"],
            "published"
        );
        assert!(path.is_file());
    }
    #[test]
    fn mixed_batches_preserve_every_write_reset_and_recovery_in_sync_order() {
        let _serial = serial();
        for (label, events) in [
            (
                "write-reset",
                vec![
                    save(json!({"a":1})),
                    GameEvent::new("fixture.reset", json!({"confirm":true})),
                    save(json!({"b":2})),
                ],
            ),
            (
                "two-resets",
                vec![
                    GameEvent::new("fixture.reset", json!({"confirm":true})),
                    save(json!({"a":1})),
                    GameEvent::new("fixture.reset", json!({"confirm":true})),
                    save(json!({"b":2})),
                ],
            ),
        ] {
            let root = super::super::tests::root(label);
            let mut config = super::super::tests::config("async-fixture");
            config.reset_event = Some("fixture.reset".into());
            let mut sync = PersistenceService::new(
                &root.join("sync"),
                config.clone(),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            let mut async_source = PersistenceService::new(
                &root.join("async"),
                config,
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            sync.write(&json!({"c":0})).unwrap();
            async_source.write(&json!({"c":0})).unwrap();
            let mut service = BackgroundPersistence::new(async_source);
            sync.consume(&events).unwrap();
            service.consume(&events).unwrap();
            drain(&mut service);
            assert_eq!(published(&root.join("async")), sync.data.clone().unwrap());
            let recovery = service.diagnostics()["recovery_file"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(
                fs::read(recovery).unwrap(),
                fs::read(sync.recovery_file.as_ref().unwrap()).unwrap()
            );
            assert_eq!(service.diagnostics()["writes"], json!(sync.writes));
            assert_eq!(service.diagnostics()["resets"], json!(sync.resets));
            drop(service);
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while SNAPSHOT_MEMORY.load(Ordering::Acquire) != 0 {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
    }
    #[test]
    fn oversized_event_batch_has_no_partial_acceptance_or_metadata_growth() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-batch-limit");
        let path = service.writer.as_ref().unwrap().path.clone();
        assert!(
            service
                .consume(&[save(json!(1)), save(json!(2)), save(json!(3))])
                .unwrap_err()
                .contains("two snapshots")
        );
        assert_eq!(service.lock().next_ticket, 1);
        assert!(!path.exists());
        assert!(service.has_unsaved_effects());
        let events = (0..=EFFECT_LIMIT)
            .map(|_| GameEvent::new("fixture.reset", json!({"confirm":true})))
            .collect::<Vec<_>>();
        assert!(service.consume(&events).unwrap_err().contains("64 effects"));
        assert_eq!(service.lock().next_ticket, 1);
        assert!(!path.exists());
        assert!(service.retry_pending().is_err());
        service.consume(&[save(json!({"current":4}))]).unwrap();
        drain(&mut service);
        assert!(!service.has_unsaved_effects());
    }
    #[test]
    fn publication_latency_is_separate_from_observation_and_explicit_retry_attempt() {
        let _serial = serial();
        let (_root, mut service) = fixture("async-publication-latency");
        service.set_persistence_tracing(true);
        let lease = service.writer.as_ref().unwrap()._lease.clone();
        let guard = lease.publication.lock().unwrap();
        service.consume(&[save(json!({"first":1}))]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        drop(guard);
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while {
            let mailbox = service.lock();
            mailbox.running.is_some() || !mailbox.queue.is_empty()
        } {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        service.poll().unwrap();
        let first = service.diagnostics()["save_trace"][0].clone();
        assert!(first["accepted_to_publication_ms"].as_f64().unwrap() >= 5.);
        assert!(first["completion_age_ms"].as_f64().unwrap() >= 5.);
        assert_eq!(first["retry"], json!(false));
        assert_eq!(first["attempt"], json!(1));
        // A failure is not a successful publication latency, and retry reuses
        // prepared bytes without claiming serialization ran a second time.
        let source = service.writer.as_ref();
        assert!(source.is_none());
        let saved_path = lease.path.clone();
        let original = fs::read(&saved_path).unwrap();
        fs::write(&saved_path, b"broken").unwrap();
        service.consume(&[save(json!({"second":2}))]).unwrap();
        drain(&mut service);
        let failed = service.diagnostics()["save_trace"][1].clone();
        assert!(failed["accepted_to_publication_ms"].is_null());
        assert_eq!(failed["attempt"], json!(1));
        fs::write(&saved_path, original).unwrap();
        service.retry_pending().unwrap();
        drain(&mut service);
        let retry = service.diagnostics()["save_trace"][2].clone();
        assert!(retry["accepted_to_publication_ms"].as_f64().is_some());
        assert_eq!(retry["retry"], json!(true));
        assert_eq!(retry["attempt"], json!(2));
        assert_eq!(retry["serialize_ms"], json!(0.));
    }
    #[test]
    fn synchronous_publication_latency_marks_inline_publication_and_identical_return() {
        let _serial = serial();
        let root = super::super::tests::root("sync-publication-latency");
        let mut service = PersistenceService::new(
            &root,
            super::super::tests::config("sync-latency"),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        service.set_persistence_tracing(true);
        service.write(&json!({"first":1})).unwrap();
        service.write(&json!({"first":1})).unwrap();
        let diagnostics = service.diagnostics();
        let trace = &diagnostics["save_trace"];
        assert_eq!(trace[0]["outcome"], json!("published"));
        assert_eq!(trace[1]["outcome"], json!("already_published"));
        for index in 0..2 {
            assert!(
                trace[index]["accepted_to_publication_ms"]
                    .as_f64()
                    .is_some()
            );
            assert_eq!(trace[index]["attempt"], json!(1));
            assert_eq!(trace[index]["retry"], json!(false));
            assert_eq!(trace[index]["completion_age_ms"], json!(0.));
        }
        let error = service
            .write_with(&json!({"failed":2}), |_, _| {
                Err(std::io::Error::other("injected"))
            })
            .unwrap_err();
        assert!(error.contains("injected"));
        assert!(service.diagnostics()["save_trace"][2]["accepted_to_publication_ms"].is_null());
    }
}
