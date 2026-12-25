//! Explicit background publication. The worker owns only bounded serialized
//! snapshots and the slot lease, never a live game world or authored document.
use super::*;
use std::{collections::VecDeque, sync::Condvar, time::Instant};

const RESULT_LIMIT: usize = 64;
const SNAPSHOT_MEMORY_LIMIT: usize = 64 * 1024 * 1024;
static SNAPSHOT_MEMORY: AtomicU64 = AtomicU64::new(0);
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

pub(super) struct PersistenceOwner {
    synchronous: Option<PersistenceService>,
    background: Option<BackgroundPersistence>,
    consumed: bool,
}
impl PersistenceOwner {
    pub(super) fn new(service: PersistenceService) -> Result<Self, String> {
        Ok(Self {
            synchronous: Some(service),
            background: None,
            consumed: false,
        })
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
        let service = self.synchronous.take().unwrap();
        // Construction is infallible: the thread is created lazily by submit,
        // so selection cannot destroy a usable synchronous owner on spawn error.
        self.background = Some(BackgroundPersistence::new(service));
        Ok(())
    }
    fn set_persistence_tracing(&mut self, enabled: bool) {
        self.service_mut().set_persistence_tracing(enabled);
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
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn snapshot(config: &PersistenceConfig, data: &Value) -> Result<Arc<Snapshot>, String> {
    SNAPSHOT_MEMORY
        .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
            used.checked_add(MAX_SAVE_BYTES as u64)
                .filter(|next| *next <= SNAPSHOT_MEMORY_LIMIT as u64)
        })
        .map_err(|_| "Persistence snapshot memory is busy (64 MiB pilot limit)".to_string())?;
    let mut result = Snapshot {
        bytes: Vec::with_capacity(MAX_SAVE_BYTES),
    };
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
    serde_json::to_writer_pretty(&mut result, &envelope).map_err(|error| error.to_string())?;
    Ok(Arc::new(result))
}

#[derive(Clone)]
struct Operation {
    serialize_ms: Option<f64>,
    revision: u64,
    reset: bool,
    reset_revision: u64,
    snapshot: Option<Arc<Snapshot>>,
    submitted: Instant,
}
struct Request {
    ticket: u64,
    operation: Operation,
    trace: Option<SaveTiming>,
}
#[derive(Clone)]
struct Completion {
    ticket: u64,
    revision: u64,
    result: Result<bool, String>,
    finished: Instant,
}
struct Mailbox {
    trace: VecDeque<SaveTiming>,
    queue: VecDeque<Request>,
    running: Option<u64>,
    results: VecDeque<Completion>,
    next_ticket: u64,
    closed: bool,
    failed: bool,
    writes: u64,
    resets: u64,
    recovery: Option<PathBuf>,
}
struct Shared {
    mailbox: Mutex<Mailbox>,
    wake: Condvar,
}
struct BackgroundPersistence {
    tracing: bool,
    trace_count: u64,
    config: PersistenceConfig,
    initial: BTreeMap<String, Value>,
    retired: Arc<AtomicBool>,
    writer: Option<PersistenceService>,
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
    fn new(mut service: PersistenceService) -> Self {
        let initial = service.initial_module_data();
        let retired = service.retired.clone();
        // Accepted operations drain even if the Host is subsequently retired.
        // The old worker retains the OS lease until its last write completes.
        service.retired = Arc::new(AtomicBool::new(false));
        service.background_access = true;
        Self {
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
            shared: Arc::new(Shared {
                mailbox: Mutex::new(Mailbox {
                    trace: VecDeque::new(),
                    queue: VecDeque::new(),
                    running: None,
                    results: VecDeque::new(),
                    next_ticket: 1,
                    closed: false,
                    failed: false,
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
    fn submit(&mut self, retry: bool) -> Result<(), String> {
        let started = self.tracing.then(Instant::now);
        if !self.enabled || self.retired.load(Ordering::Acquire) {
            return Err("Persistence is stopped; current state remains unsaved".into());
        }
        let Some(operation) = self.desired.clone() else {
            return Err("Current persistence snapshot could not be prepared; create a valid current snapshot before retrying".into());
        };
        if operation.revision != self.desired_revision {
            return Err("Current persistence snapshot is unavailable".into());
        }
        {
            let mailbox = self.lock();
            if mailbox.queue.len() + usize::from(mailbox.running.is_some()) >= 2 {
                return Err("Persistence queue is busy; current state is not yet saved".into());
            }
        }
        if let Some(writer) = self.writer.take() {
            if writer
                ._lease
                .background_owner
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                self.writer = Some(writer);
                return Err("Persistence slot already has an active background writer; stop and close the previous owner before transfer".into());
            }
            let shared = self.shared.clone();
            let holder = Arc::new(Mutex::new(Some(writer)));
            let thread_holder = holder.clone();
            match std::thread::Builder::new()
                .name("persistence-writer".into())
                .spawn(move || {
                    let mut writer = thread_holder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                        .unwrap();
                    worker(&mut writer, &shared);
                    writer
                        ._lease
                        .background_owner
                        .store(false, Ordering::Release);
                }) {
                Ok(_) => {}
                Err(error) => {
                    let writer = holder
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                        .unwrap();
                    writer
                        ._lease
                        .background_owner
                        .store(false, Ordering::Release);
                    self.writer = Some(writer);
                    return Err(format!("Cannot start persistence worker: {error}"));
                }
            }
        }
        let ticket = {
            let mut mailbox = self.lock();
            if mailbox.failed && !retry {
                return Err("Persistence queue is stopped after a failed publication; explicitly retry the current state".into());
            }
            if retry && (mailbox.running.is_some() || !mailbox.queue.is_empty()) {
                return Err("Persistence still has accepted requests in flight".into());
            }
            let ticket = mailbox.next_ticket;
            mailbox.next_ticket = ticket
                .checked_add(1)
                .ok_or("Persistence ticket range exhausted")?;
            if retry {
                mailbox.failed = false;
            }
            let mut trace = self.tracing.then(|| SaveTiming {
                mode: "background",
                session: self.session,
                ticket,
                revision: operation.revision,
                serialize_ms: operation.serialize_ms.unwrap_or(0.),
                ..SaveTiming::default()
            });
            if let Some(trace) = &mut trace {
                if let Some(snapshot) = &operation.snapshot {
                    capture_trace_bytes(trace, &snapshot.bytes, self.trace_count < 8);
                }
                trace.submit_ms = elapsed_ms(started);
            }
            mailbox.queue.push_back(Request {
                ticket,
                operation,
                trace,
            });
            ticket
        };
        self.latest_ticket = Some(ticket);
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
    fn collect(&mut self) -> Result<(), String> {
        let completions: Vec<_> = self
            .lock()
            .results
            .iter()
            .filter(|result| result.ticket > self.observed_ticket)
            .cloned()
            .collect();
        let mut new_error = None;
        for result in completions {
            if self.tracing {
                let mut mailbox = self.lock();
                if let Some(trace) = mailbox
                    .trace
                    .iter_mut()
                    .find(|trace| trace.ticket == result.ticket)
                {
                    trace.completion_age_ms = result.finished.elapsed().as_secs_f64() * 1000.;
                }
            }
            self.observed_ticket = result.ticket;
            match result.result {
                Ok(_) => {
                    self.published_revision = result.revision;
                    self.published_ticket = Some(result.ticket);
                    if result.revision == self.desired_revision {
                        self.last_error = None;
                        self.error_kind = None;
                    }
                }
                Err(error) => {
                    new_error = Some(self.latch("write", error));
                }
            }
        }
        if let Some(error) = new_error {
            Err(error)
        } else {
            Ok(())
        }
    }
}
impl HostService for BackgroundPersistence {
    fn set_persistence_tracing(&mut self, enabled: bool) {
        self.tracing = enabled;
        self.trace_count = 0;
        self.lock().trace.clear();
    }
    fn initial_module_data(&self) -> BTreeMap<String, Value> {
        self.initial.clone()
    }
    fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
        let _ = self.collect();
        if !self.enabled || self.retired.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut reset = false;
        let mut data = None;
        for event in events {
            if self.config.reset_event.as_ref() == Some(&event.name) {
                self.reset_requests = self.reset_requests.saturating_add(1);
                if event.payload.get("confirm").and_then(Value::as_bool) != Some(true) {
                    return Err(self.latch(
                        "reset",
                        "Persistence reset requires confirm=true; previous save preserved".into(),
                    ));
                }
                reset = true;
                data = None;
            } else if event.name == self.config.write_event {
                self.requests = self.requests.saturating_add(1);
                data = Some(
                    event
                        .payload
                        .get(&self.config.payload_field)
                        .ok_or_else(|| {
                            format!(
                                "Persistence event '{}' needs field '{}'",
                                event.name, self.config.payload_field
                            )
                        })?,
                );
            }
        }
        if !reset && data.is_none() {
            return Ok(());
        }
        self.desired_revision = self
            .desired_revision
            .checked_add(1)
            .ok_or("Persistence revision range exhausted")?;
        let started = self.tracing.then(Instant::now);
        let bytes = match data {
            Some(data) => match snapshot(&self.config, data) {
                Ok(bytes) => Some(bytes),
                Err(error) => {
                    self.desired = None;
                    self.desired_accepted = false;
                    return Err(self.latch("snapshot", error));
                }
            },
            None => None,
        };
        // An unaccepted reset must precede the latest unaccepted state, including Undo.
        let inherited_reset = self
            .desired
            .as_ref()
            .filter(|operation| operation.reset && !self.desired_accepted);
        let reset_revision = if reset {
            self.desired_revision
        } else {
            inherited_reset.map_or(0, |operation| operation.reset_revision)
        };
        let reset = reset || inherited_reset.is_some();
        self.desired = Some(Operation {
            serialize_ms: self.tracing.then(|| elapsed_ms(started)),
            revision: self.desired_revision,
            reset,
            reset_revision,
            snapshot: bytes,
            submitted: Instant::now(),
        });
        self.desired_accepted = false;
        self.submit(false)
            .map_err(|error| self.latch("busy", error))
    }
    fn poll(&mut self) -> Result<(), String> {
        self.collect()
    }
    fn has_pending_effects(&self) -> bool {
        let mailbox = self.lock();
        mailbox.running.is_some()
            || !mailbox.queue.is_empty()
            || mailbox
                .results
                .back()
                .is_some_and(|result| result.ticket > self.observed_ticket)
    }
    fn has_unsaved_effects(&self) -> bool {
        self.desired_revision != self.published_revision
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
            .map_err(|error| self.latch("retry", error))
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
            return json!({"status":"unknown"});
        }
        if mailbox.running == Some(ticket)
            || mailbox.queue.iter().any(|request| request.ticket == ticket)
        {
            return json!({"status":"pending"});
        }
        mailbox.results.iter().find(|result|result.ticket == ticket).map_or_else(||json!({"status":"expired"}), |result|json!({"status":"completed","session":session,"ticket":ticket,"revision":result.revision,"result":match &result.result {Ok(true)=>"published",Ok(false)=>"already_published",Err(_)=>"failed"},"error":result.result.as_ref().err()}))
    }
    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }
    fn stop(&mut self) {
        self.enabled = false;
    }
    fn diagnostics(&self) -> Value {
        let mailbox = self.lock();
        let pending = mailbox.running.is_some()
            || !mailbox.queue.is_empty()
            || mailbox
                .results
                .back()
                .is_some_and(|result| result.ticket > self.observed_ticket);
        let mut value = json!({"mode":"background", "enabled":self.enabled, "namespace":self.config.namespace,"slot":self.config.slot,
            "data_key":self.config.data_key,"version":self.config.version,"session":self.session,
            "loaded":!self.initial.is_empty(),"requests":self.requests,"writes":mailbox.writes,"reset_requests":self.reset_requests,"resets":mailbox.resets,
            "pending":pending,"unsaved":self.has_unsaved_effects(),"queue_len":mailbox.queue.len(),"running":mailbox.running,
            "latest_ticket":self.latest_ticket,"published_ticket":self.published_ticket,"current_revision":self.desired_revision,"published_revision":self.published_revision,
            "snapshot_bytes":self.desired.as_ref().and_then(|operation| operation.snapshot.as_ref()).map_or(0, |snapshot|snapshot.bytes.len()),
            "unsaved_age_ms":self.desired.as_ref().filter(|_|self.has_unsaved_effects()).map(|operation| operation.submitted.elapsed().as_secs_f64()*1000.),
            "write_blocked":self.last_error.is_some(),"last_error":self.last_error,"error_kind":self.error_kind,
            "recovery_file":mailbox.recovery.as_ref().map(|path|path.to_string_lossy().into_owned())});
        if self.tracing {
            value["save_trace"] = json!(mailbox.trace);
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

fn worker(writer: &mut PersistenceService, shared: &Shared) {
    let mut completed_reset = None;
    loop {
        let (mut request, dependency_failed) = {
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
            (request, mailbox.failed)
        };
        let result = if dependency_failed {
            Err("Persistence failed_dependency: previous accepted request failed".into())
        } else {
            (|| {
                if request.operation.reset
                    && completed_reset != Some(request.operation.reset_revision)
                {
                    writer.reset_save_with(|from, to| fs::rename(from, to))?;
                    completed_reset = Some(request.operation.reset_revision);
                }
                if let Some(snapshot) = &request.operation.snapshot {
                    publish_prepared(writer, &snapshot.bytes, request.trace.as_mut())
                } else {
                    Ok(true)
                }
            })()
        };
        let mut mailbox = shared
            .mailbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        mailbox.failed |= result.is_err();
        mailbox.running = None;
        mailbox.writes = writer.writes;
        mailbox.resets = writer.resets;
        mailbox.recovery = writer.recovery_file.clone();
        if let Some(mut trace) = request.trace {
            trace.outcome = match &result {
                Ok(true) => "published",
                Ok(false) => "already_published",
                Err(_) => "failed",
            };
            push_trace(&mut mailbox.trace, trace);
        }
        mailbox.results.push_back(Completion {
            ticket: request.ticket,
            revision: request.operation.revision,
            result,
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
        trace.publication_lock_ms = elapsed_ms(started);
    }
    if writer.write_blocked {
        return Err(writer
            .last_error
            .clone()
            .unwrap_or("Persistence writes are blocked".into()));
    }
    let started = trace.as_ref().map(|_| Instant::now());
    let observed = observe_save(&writer.path).map_err(|error| error.message)?;
    if writer.source != observed || matches!(writer.source, SaveRevision::Unavailable) {
        decode_envelope(&writer.path, &observed, &writer.config).map_err(|error| error.message)?;
        writer.require_source(&observed)?;
    }
    if let Some(trace) = &mut trace {
        trace.source_ms = elapsed_ms(started);
    }
    if matches!(&observed, SaveRevision::Bytes(current) if current == bytes) {
        return Ok(false);
    }
    if !publish_atomic_observed(
        &writer.path,
        bytes,
        &writer.retired,
        |from, to| fs::rename(from, to),
        trace,
    )? {
        return Err("Persistence publication was cancelled".into());
    }
    writer.source = SaveRevision::Bytes(bytes.to_vec());
    writer.writes = writer.writes.saturating_add(1);
    writer.clear_error();
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static SERIAL: Mutex<()> = Mutex::new(());
        SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    fn bounded_queue_keeps_accepted_order_and_undo_requires_current_confirmation() {
        let _serial = serial();
        let (root, mut service) = fixture("async-queue");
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
        assert!(
            candidate
                .consume(&[save(json!({"overwrite":3}))])
                .unwrap_err()
                .contains("active background writer")
        );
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
        fs::remove_file(&path).unwrap();
        service.retry_pending().unwrap();
        drain(&mut service);
        assert_eq!(service.diagnostics()["writes"], json!(1));
        assert!(!service.has_unsaved_effects());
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
}
