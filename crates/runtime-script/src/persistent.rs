//! Host-owned transactional state and bounded, reusable JSON-lines workers.
fn latency_now() -> u128 {
    #[cfg(target_os = "linux")]
    {
        #[repr(C)]
        struct Time {
            sec: i64,
            ns: i64,
        }
        unsafe extern "C" {
            fn clock_gettime(clock: i32, value: *mut Time) -> i32;
        }
        let mut value = Time { sec: 0, ns: 0 };
        // Diagnostic-only Linux CLOCK_MONOTONIC, valid stack allocation.
        if unsafe { clock_gettime(1, &mut value) } == 0 {
            return value.sec as u128 * 1_000_000_000 + value.ns as u128;
        }
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}
fn latency_case_selected() -> bool {
    static SELECTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SELECTED.get_or_init(|| {
        let Ok(filter) = std::env::var("MODULE_ENGINE_LATENCY_CASE_FILTER") else {
            return true;
        };
        let cases: Vec<_> = filter.split(',').filter(|case| !case.is_empty()).collect();
        !cases.is_empty() && std::env::args().any(|arg| cases.contains(&arg.as_str()))
    })
}
fn latency_enabled() -> Option<std::path::PathBuf> {
    if probe_no_io() || !latency_case_selected() {
        return None;
    }
    let root = std::path::PathBuf::from(std::env::var_os("MODULE_ENGINE_LATENCY_TRACE")?);
    root.join("enabled").is_file().then_some(root)
}
fn latency_record(root: &std::path::Path, value: serde_json::Value) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(format!("{}.jsonl", std::process::id())))
    {
        if let Ok(mut bytes) = serde_json::to_vec(&value) {
            bytes.push(b'\n');
            let _ = file.write_all(&bytes);
        }
    }
}
fn latency_trace(phase: &str, request: u64, peer: u32, schema: &str) {
    let Some(root) = latency_enabled() else {
        return;
    };
    let mono = latency_now();
    let sched = std::fs::read_to_string("/proc/thread-self/schedstat").ok();
    latency_record(
        &root,
        serde_json::json!({"pid":std::process::id(),"request":request,"peer":peer,"phase":phase,"schema":schema,
        "mono_ns":mono.to_string(),"wall_ns":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos().to_string(),
        "schedstat":sched,
        "peer_schedstat":std::fs::read_to_string(format!("/proc/{peer}/task/{peer}/schedstat")).ok()}),
    );
}

// Diagnostic-only draft. No product policy or deadline changes.
#[derive(Clone, Copy, Debug)]
struct ProbeIdentity {
    pid: u32,
    parent: u32,
    start_ticks: u64,
}
enum ProbeCommand {
    Register(
        u32,
        u128,
        Arc<std::sync::atomic::AtomicBool>,
        mpsc::SyncSender<Option<ProbeIdentity>>,
    ),
    Snapshot(
        ProbeIdentity,
        u128,
        Arc<std::sync::atomic::AtomicBool>,
        mpsc::SyncSender<Value>,
    ),
}
fn probe_mode() -> Option<String> {
    if !latency_case_selected() {
        return None;
    }
    let mode = std::env::var("MODULE_ENGINE_LATENCY_MODE").ok()?;
    matches!(mode.as_str(), "postmortem" | "filetrace").then_some(mode)
}
fn probe_byte(file: &mut std::fs::File) -> std::io::Result<Option<u8>> {
    let mut byte = [0];
    match std::io::Read::read(file, &mut byte)? {
        0 => Ok(None),
        _ => Ok(Some(byte[0])),
    }
}
fn probe_stat(pid: u32) -> Option<(ProbeIdentity, char, u64, u64)> {
    let mut file = std::fs::File::open(format!("/proc/{pid}/stat")).ok()?;
    // Stop after field22. Never read/store the later address fields.
    let mut prefix = 0;
    loop {
        prefix += 1;
        if prefix > 96 {
            return None;
        }
        if probe_byte(&mut file).ok()?? == b')' {
            break;
        }
    }
    let mut fields = Vec::new();
    let mut token = Vec::new();
    for _ in 0..1024 {
        let byte = probe_byte(&mut file).ok()??;
        if byte.is_ascii_whitespace() {
            if !token.is_empty() {
                fields.push(String::from_utf8(std::mem::take(&mut token)).ok()?);
                if fields.len() == 20 {
                    break;
                }
            }
        } else {
            token.push(byte);
            if token.len() > 32 {
                return None;
            }
        }
    }
    if fields.len() != 20 {
        return None;
    }
    let state = fields[0].chars().next()?;
    if !"RSDTtXZPIW".contains(state) {
        return None;
    }
    Some((
        ProbeIdentity {
            pid,
            parent: fields[1].parse().ok()?,
            start_ticks: fields[19].parse().ok()?,
        },
        state,
        fields[11].parse().ok()?,
        fields[12].parse().ok()?,
    ))
}
fn probe_token(pid: u32, name: &str, limit: usize) -> Option<String> {
    let mut file = std::fs::File::open(format!("/proc/{pid}/{name}")).ok()?;
    let mut bytes = Vec::new();
    for _ in 0..limit {
        let Some(byte) = probe_byte(&mut file).ok()? else {
            break;
        };
        if byte.is_ascii_whitespace() {
            break;
        }
        bytes.push(byte);
    }
    if bytes.len() >= limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}
fn probe_live(deadline: u128, cancelled: &std::sync::atomic::AtomicBool) -> bool {
    !cancelled.load(Ordering::Relaxed) && latency_now() < deadline
}
fn probe_snapshot(
    expected: ProbeIdentity,
    deadline: u128,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Value {
    let started = latency_now();
    let clock = Instant::now();
    let mut result =
        serde_json::json!({"status":"partial", "started_ns":started.to_string(), "fields":{}});
    if !probe_live(deadline, cancelled) {
        result["status"] = "expired_before_read".into();
        return result;
    }
    let Some((before, state, user, system)) = probe_stat(expected.pid) else {
        result["status"] = "identity_unavailable".into();
        return result;
    };
    if before.parent != std::process::id()
        || before.parent != expected.parent
        || before.start_ticks != expected.start_ticks
    {
        result["status"] = "identity_mismatch".into();
        return result;
    }
    result["fields"] = serde_json::json!({"state":state.to_string(), "start_ticks":before.start_ticks,"user_ticks":user,"system_ticks":system});
    // These reads happen in the collector, never on the deadline-owning thread.
    // A read may block: parent waits only its independent5ms then performs original kill.
    if probe_live(deadline, cancelled) {
        let token = probe_token(expected.pid, "syscall", 16);
        let number = token.as_deref().and_then(|x| x.parse::<i64>().ok());
        result["fields"]["syscall_number"] = serde_json::json!(number);
        result["fields"]["syscall_state"] = if token.as_deref() == Some("running") {
            "running"
        } else if number.is_some() {
            "number"
        } else {
            "unavailable"
        }
        .into();
    }
    if probe_live(deadline, cancelled) {
        let symbol = probe_token(expected.pid, "wchan", 64).filter(|x| {
            x == "0"
                || (x.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && !x.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        result["fields"]["wchan"] = serde_json::json!(symbol);
    }
    if probe_live(deadline, cancelled) {
        let slack =
            probe_token(expected.pid, "timerslack_ns", 32).and_then(|x| x.parse::<u64>().ok());
        result["fields"]["timerslack_ns"] = serde_json::json!(slack);
    }
    // Re-check identity rather than attributing a reused PID to this worker.
    if probe_live(deadline, cancelled) {
        if let Some((after, _, _, _)) = probe_stat(expected.pid) {
            result["status"] =
                if after.start_ticks == expected.start_ticks && after.parent == expected.parent {
                    "complete"
                } else {
                    "identity_mismatch"
                }
                .into();
        } else {
            result["status"] = "identity_unavailable".into();
        }
    }
    result["ended_ns"] = latency_now().to_string().into();
    result["collector_elapsed_ms"] = (clock.elapsed().as_secs_f64() * 1000.0).into();
    result
}
fn probe_service() -> Option<mpsc::SyncSender<ProbeCommand>> {
    if probe_mode().is_none() || !cfg!(target_os = "linux") {
        return None;
    }
    static SERVICE: std::sync::OnceLock<mpsc::SyncSender<ProbeCommand>> =
        std::sync::OnceLock::new();
    Some(
        SERVICE
            .get_or_init(|| {
                let (sender, receiver) = mpsc::sync_channel(1);
                thread::spawn(move || {
                    while let Ok(command) = receiver.recv() {
                        match command {
                            ProbeCommand::Register(pid, deadline, cancelled, response) => {
                                let identity = if probe_live(deadline, &cancelled) {
                                    probe_stat(pid)
                                        .map(|x| x.0)
                                        .filter(|x| x.parent == std::process::id())
                                } else {
                                    None
                                };
                                let _ = response.try_send(identity);
                            }
                            ProbeCommand::Snapshot(identity, deadline, cancelled, response) => {
                                let before = latency_now();
                                let mut snapshot = probe_snapshot(identity, deadline, &cancelled);
                                let after = latency_now();
                                snapshot["collector_returned_ns"] = after.to_string().into();
                                snapshot["collector_total_ms"] =
                                    ((after - before) as f64 / 1_000_000.0).into();
                                snapshot["absolute_deadline_exceeded"] = (after >= deadline).into();
                                let _ = response.try_send(snapshot);
                            }
                        }
                    }
                });
                sender
            })
            .clone(),
    )
}
fn probe_register(
    service: Option<&mpsc::SyncSender<ProbeCommand>>,
    pid: u32,
) -> (Option<ProbeIdentity>, Value) {
    let started = Instant::now();
    let Some(service) = service else {
        return (None, serde_json::json!({"status":"disabled"}));
    };
    let (send, receive) = mpsc::sync_channel(1);
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deadline = latency_now() + 5_000_000;
    let identity = if service
        .try_send(ProbeCommand::Register(
            pid,
            deadline,
            cancelled.clone(),
            send,
        ))
        .is_ok()
    {
        Duration::from_millis(5)
            .checked_sub(started.elapsed())
            .and_then(|remaining| receive.recv_timeout(remaining).ok())
            .flatten()
    } else {
        None
    };
    cancelled.store(true, Ordering::Relaxed);
    let identity = identity.filter(|_| started.elapsed() <= Duration::from_millis(5));
    let receipt = serde_json::json!({"status":if identity.is_some(){"ready"}else{"unavailable"},"elapsed_ms":started.elapsed().as_secs_f64()*1000.0,"scope":"setup before exchange deadline"});
    (identity, receipt)
}
fn probe_after_timeout(
    service: Option<&mpsc::SyncSender<ProbeCommand>>,
    identity: Option<ProbeIdentity>,
) -> Value {
    let started_ns = latency_now();
    let started = Instant::now();
    let mut record =
        serde_json::json!({"requested_wait_ms":5,"wait_started_ns":started_ns.to_string()});
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deadline = started_ns + 5_000_000;
    let result = match (service, identity) {
        (Some(service), Some(identity)) => {
            let (send, receive) = mpsc::sync_channel(1);
            if service
                .try_send(ProbeCommand::Snapshot(
                    identity,
                    deadline,
                    cancelled.clone(),
                    send,
                ))
                .is_err()
            {
                None
            } else {
                Duration::from_millis(5)
                    .checked_sub(started.elapsed())
                    .and_then(|remaining| receive.recv_timeout(remaining).ok())
            }
        }
        _ => None,
    };
    let elapsed = started.elapsed();
    cancelled.store(true, Ordering::Relaxed);
    let result = result.filter(|_| elapsed <= Duration::from_millis(5));
    record["wait_ended_ns"] = latency_now().to_string().into();
    record["actual_wait_ms"] = (elapsed.as_secs_f64() * 1000.0).into();
    record["wait_overran_requested_limit"] = (elapsed > Duration::from_millis(5)).into();
    record["snapshot"] = serde_json::json!(result);
    record
}

fn probe_no_io() -> bool {
    static NO_IO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NO_IO.get_or_init(|| {
        std::env::var("MODULE_ENGINE_LATENCY_MODE").ok().as_deref() == Some("postmortem")
    })
}
#[derive(Default)]
struct DeferredCase {
    active: bool,
    started_ns: u128,
    outcomes: Vec<Value>,
    packages: std::collections::BTreeMap<PathBuf, DeferredPackage>,
    failed: Vec<DeferredPackage>,
    issues: Vec<String>,
}
struct DeferredPackage {
    directory: PathBuf,
    executable: PathBuf,
    manifest: PrecompiledManifest,
    context: Vec<u8>,
    metadata: Vec<u8>,
    faults: Vec<(String, Vec<u8>, Vec<u8>)>,
    _artifacts: Option<Arc<super::cleanup::CandidateArtifacts>>,
    _scopes: Vec<Arc<super::cleanup::TestArtifacts>>,
}
fn deferred_case() -> &'static Mutex<DeferredCase> {
    static CASE: std::sync::OnceLock<Mutex<DeferredCase>> = std::sync::OnceLock::new();
    CASE.get_or_init(|| Mutex::new(DeferredCase::default()))
}
/// Diagnostic scope only. Immutable artifact leases never retain a ScriptInstance or child.
#[doc(hidden)]
pub struct DiagnosticCaseGuard {
    enabled: bool,
    label: &'static str,
    quiescence: Option<fn() -> Result<(), String>>,
}
impl DiagnosticCaseGuard {
    /// Runs only after test locals drop, outside the original case and exchange clocks.
    #[doc(hidden)]
    pub fn with_quiescence(mut self, barrier: fn() -> Result<(), String>) -> Self {
        self.quiescence = Some(barrier);
        self
    }
}
#[doc(hidden)]
pub fn diagnostic_case_scope(label: &'static str) -> DiagnosticCaseGuard {
    let enabled = probe_mode().is_some();
    if enabled {
        let mut q = deferred_case()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if q.active {
            q.issues.push("nested diagnostic guard".into());
            return DiagnosticCaseGuard {
                enabled: false,
                label,
                quiescence: None,
            };
        }
        q.active = true;
        q.started_ns = latency_now();
    }
    DiagnosticCaseGuard {
        enabled,
        label,
        quiescence: None,
    }
}
fn verify_same_bytes(left: &Path, right: &Path) -> Result<u64, ScriptError> {
    let mut a = fs::File::open(left).map_err(|e| ScriptError::Setup(e.to_string()))?;
    let mut b = fs::File::open(right).map_err(|e| ScriptError::Setup(e.to_string()))?;
    let len = a
        .metadata()
        .map_err(|e| ScriptError::Setup(e.to_string()))?
        .len();
    if b.metadata()
        .map_err(|e| ScriptError::Setup(e.to_string()))?
        .len()
        != len
    {
        return Err(ScriptError::Setup("deferred copy size differs".into()));
    }
    let mut aa = [0u8; 65536];
    let mut bb = [0u8; 65536];
    let mut read = 0;
    while read < len {
        let size = ((len - read) as usize).min(aa.len());
        std::io::Read::read_exact(&mut a, &mut aa[..size])
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        std::io::Read::read_exact(&mut b, &mut bb[..size])
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        if aa[..size] != bb[..size] {
            return Err(ScriptError::Setup("deferred copy bytes differ".into()));
        }
        read += size as u64;
    }
    Ok(len)
}
impl DeferredPackage {
    fn save(&self) -> Result<u64, ScriptError> {
        validate_supported_sdk(&self.manifest.sdk)?;
        fs::create_dir_all(&self.directory).map_err(|e| ScriptError::Setup(e.to_string()))?;
        let target = self.directory.join(&self.manifest.executable);
        fs::copy(&self.executable, &target).map_err(|e| ScriptError::Setup(e.to_string()))?;
        let count = verify_same_bytes(&self.executable, &target)?;
        fs::write(
            self.directory.join("script.json"),
            serde_json::to_vec_pretty(&self.manifest)
                .map_err(|e| ScriptError::Setup(e.to_string()))?,
        )
        .map_err(|e| ScriptError::Setup(e.to_string()))?;
        for (name, data) in [
            ("context.json", &self.context),
            ("metadata.json", &self.metadata),
        ] {
            fs::write(self.directory.join(name), data)
                .map_err(|e| ScriptError::Setup(e.to_string()))?;
        }
        for (stem, context, metadata) in &self.faults {
            fs::write(self.directory.join(format!("{stem}.context.json")), context)
                .map_err(|e| ScriptError::Setup(e.to_string()))?;
            fs::write(
                self.directory.join(format!("{stem}.metadata.json")),
                metadata,
            )
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        }
        Ok(count)
    }
}
impl Drop for DiagnosticCaseGuard {
    fn drop(&mut self) {
        if !self.enabled {
            return;
        }
        let ended = latency_now();
        // Keep capture memory-only while the existing owners finish. Never hold the queue lock.
        let barrier_started = latency_now();
        let barrier_result = self.quiescence.map(|barrier| {
            std::panic::catch_unwind(barrier)
                .unwrap_or_else(|_| Err("diagnostic quiescence barrier panicked".into()))
        });
        let barrier_ended = latency_now();
        let (started, records, packages, issues) = {
            let mut q = deferred_case()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.active = false;
            (
                q.started_ns,
                std::mem::take(&mut q.outcomes),
                std::mem::take(&mut q.packages),
                std::mem::take(&mut q.issues),
            )
        };
        if let Some(Err(error)) = &barrier_result {
            // Outcome evidence must survive process exit even when owner shutdown failed.
            // Only small, already frozen records: no package copies or additional process reads.
            if let Some(root) = std::env::var_os("MODULE_ENGINE_LATENCY_TRACE") {
                let root = PathBuf::from(root).join("postmortem");
                let receipt = serde_json::json!({
                    "host":std::process::id(),"case_label":self.label,
                    "case_started_ns":started.to_string(),"case_ended_ns":ended.to_string(),
                    "case_outcome":if std::thread::panicking(){"unwinding"}else{"returned"},
                    "quiescence":{"requested":true,"started_ns":barrier_started.to_string(),
                        "ended_ns":barrier_ended.to_string(),"result":barrier_result},
                    "frozen_outcomes":&records,"outcomes":records.len(),"issues":&issues,
                    "packages":packages.len(),"exports":[],"bulk_export_skipped":true,
                    "failed_originals_retained":packages.len(),"evidence_status":"quiescence_failed"
                });
                let saved = fs::create_dir_all(&root).ok().and_then(|_| {
                    serde_json::to_vec_pretty(&receipt).ok().and_then(|bytes| {
                        fs::write(
                            root.join(format!("flush-{}.json", std::process::id())),
                            bytes,
                        )
                        .ok()
                    })
                });
                if saved.is_none() {
                    eprintln!("LATENCY_DEFERRED_ERROR: failure receipt unavailable");
                }
            } else {
                eprintln!("LATENCY_DEFERRED_ERROR: failure receipt output missing");
            }
            // No bulk copies after an unproven shutdown. Preserve every original and memory record.
            let mut q = deferred_case()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.failed.extend(packages.into_values());
            q.outcomes.extend(records);
            q.issues.extend(issues);
            q.issues
                .push(format!("quiescence failed; originals retained: {error}"));
            eprintln!("LATENCY_DEFERRED_ERROR: quiescence failed; originals retained");
            return;
        }
        let Some(root) = std::env::var_os("MODULE_ENGINE_LATENCY_TRACE") else {
            let mut q = deferred_case()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.failed.extend(packages.into_values());
            q.outcomes.extend(records);
            q.issues
                .push("trace output missing; originals remain leased".into());
            return;
        };
        let root = PathBuf::from(root).join("postmortem");
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .ok();
        let host_executable_relative = std::env::current_exe().ok().and_then(|p| {
            repository
                .as_ref()
                .and_then(|r| p.strip_prefix(r).ok().map(Path::to_path_buf))
        });
        let mut receipt = serde_json::json!({"host":std::process::id(),"case_label":self.label,"host_executable_relative":host_executable_relative,"case_started_ns":started.to_string(),"case_ended_ns":ended.to_string(),"case_outcome":if std::thread::panicking(){"unwinding"}else{"returned"},"outcomes":records.len(),"packages":packages.len(),"holds_active_instances":false,"artifact_leases_delay_cleanup":true,"issues":issues,"exports":[],"failed_originals_retained":0});
        receipt["quiescence"] = serde_json::json!({"requested":self.quiescence.is_some(),"started_ns":barrier_started.to_string(),"ended_ns":barrier_ended.to_string(),"result":barrier_result});
        if let Err(error) = fs::create_dir_all(&root) {
            let mut q = deferred_case()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.failed.extend(packages.into_values());
            q.outcomes.extend(records);
            eprintln!("LATENCY_DEFERRED_ERROR: output unavailable; originals retained: {error}");
            return;
        }
        for record in records {
            latency_record(&root, record);
        }
        for (_, package) in packages {
            let start = latency_now();
            match package.save() {
                Ok(bytes)=>receipt["exports"].as_array_mut().unwrap().push(serde_json::json!({"directory":package.directory,"copy_started_ns":start.to_string(),"copy_finished_ns":latency_now().to_string(),"bytes":bytes,"verified_byte_equal":true})),
                Err(error)=>{
                    receipt["issues"].as_array_mut().unwrap().push(serde_json::json!(format!("deferred copy failed; original retained: {error}")));
                    let mut q=deferred_case().lock().unwrap_or_else(std::sync::PoisonError::into_inner);q.failed.push(package);receipt["failed_originals_retained"]=serde_json::json!(q.failed.len());
                }
            }
        }
        receipt["flush_finished_ns"] = latency_now().to_string().into();
        if let Ok(bytes) = serde_json::to_vec_pretty(&receipt) {
            let _ = fs::write(
                root.join(format!("flush-{}.json", std::process::id())),
                bytes,
            );
        }
    }
}
fn probe_write_after_outcome(record: Value) {
    let mut q = deferred_case()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !q.active && q.issues.len() < 128 {
        q.issues
            .push("outcome outside diagnostic case scope".into());
    }
    if q.outcomes.len() < 16384 {
        q.outcomes.push(record);
    } else if q.issues.len() < 128 {
        q.issues.push("outcome memory bound exceeded".into());
    }
}
fn defer_package(
    script: &CompiledScript,
    directory: PathBuf,
    context: &ScriptContext,
    metadata: Value,
    fault: Option<u64>,
) {
    let mut q = deferred_case()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !q.active && q.issues.len() < 128 {
        q.issues
            .push("package outside diagnostic case scope".into());
    }
    if q.packages.contains_key(&directory) && fault.is_none() {
        return;
    }
    let context = match serde_json::to_vec_pretty(context) {
        Ok(x) => x,
        Err(_) => {
            q.issues.push("context serialization failed".into());
            return;
        }
    };
    let metadata = match serde_json::to_vec_pretty(&metadata) {
        Ok(x) => x,
        Err(_) => {
            q.issues.push("metadata serialization failed".into());
            return;
        }
    };
    let package = q
        .packages
        .entry(directory.clone())
        .or_insert_with(|| DeferredPackage {
            directory,
            executable: script.executable.clone(),
            manifest: PrecompiledManifest {
                protocol_version: WORKER_PROTOCOL_VERSION,
                executable: format!("worker{}", std::env::consts::EXE_SUFFIX),
                source: script.source.clone(),
                kind: script.kind,
                state: script.state_declaration.clone(),
                dependency_versions: script.dependency_versions.clone(),
                sdk: script.sdk_identity.clone(),
            },
            context: context.clone(),
            metadata: metadata.clone(),
            faults: vec![],
            _artifacts: script._artifacts.clone(),
            _scopes: script._retained_scopes.clone(),
        });
    if let Some(request) = fault {
        package
            .faults
            .push((format!("fault-{request}"), context, metadata));
    }
}

use super::{
    CompiledScript, MAX_PACKET, NEXT_WORKER, ScriptError, ScriptKind, ScriptTick,
    WORKER_PROTOCOL_VERSION, validate_sdk_match, validate_supported_sdk, worker_argument,
};
use module_engine_core::{
    PhysicsQuery, PhysicsQueryResponse, ScriptContext, ScriptWorldInputs, SdkIdentity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

const MAX_PHYSICS_QUERIES: usize = 64;
pub(super) type QueryPhysics<'a> = &'a dyn Fn(&PhysicsQuery) -> PhysicsQueryResponse;
const MAX_MANIFEST: u64 = (MAX_PACKET * 8) as u64;

/// Source-declared state schema and defaults. A schema name/version and the
/// structure of its initial JSON value together define hot-apply compatibility.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateDeclaration {
    pub schema: String,
    pub initial: Value,
}

impl Default for StateDeclaration {
    fn default() -> Self {
        Self {
            schema: String::new(),
            initial: Value::Null,
        }
    }
}

impl StateDeclaration {
    pub fn from_source(source: &str) -> Result<Self, ScriptError> {
        let Some(declaration) = source_declaration(source, "module-engine-state")? else {
            return Ok(Self::default());
        };
        let parsed: Self = serde_json::from_str(declaration)
            .map_err(|error| ScriptError::Compile(format!("invalid state declaration: {error}")))?;
        if parsed.schema.trim().is_empty()
            || parsed.schema.len() > 256
            || !parsed.initial.is_object()
        {
            return Err(ScriptError::Compile(
                "state declaration needs a 1..256 byte schema and an initial JSON object".into(),
            ));
        }
        parsed.validate(&parsed.initial)?;
        Ok(parsed)
    }

    pub fn compatible_with(&self, previous: &Self) -> bool {
        self.schema == previous.schema && shape(&self.initial) == shape(&previous.initial)
    }

    /// Objects have exact declared keys and values preserve JSON types. Arrays
    /// may grow; a nonempty default declares their item structure, while an empty
    /// default is an explicitly opaque array owned by the schema version.
    pub fn validate(&self, state: &Value) -> Result<(), ScriptError> {
        if serde_json::to_vec(state)
            .map_err(|e| ScriptError::Packet(e.to_string()))?
            .len()
            > MAX_PACKET
        {
            return Err(ScriptError::Packet("state exceeds 1 MiB".into()));
        }
        if !value_matches(&self.initial, state) {
            return Err(ScriptError::Packet(format!(
                "state does not match declared schema {}",
                self.schema
            )));
        }
        Ok(())
    }
}

fn source_declaration<'a>(source: &'a str, name: &str) -> Result<Option<&'a str>, ScriptError> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut declarations = source
        .lines()
        .map(str::trim)
        .take_while(|line| {
            line.is_empty()
                || line.starts_with("//")
                || (line.starts_with("#!") && !line.starts_with("#!["))
        })
        .filter_map(|line| {
            line.strip_prefix("// ")?
                .strip_prefix(name)?
                .strip_prefix(':')
        });
    let declaration = declarations.next();
    if declarations.next().is_some() {
        return Err(ScriptError::Compile(format!(
            "only one {name} declaration is allowed"
        )));
    }
    Ok(declaration)
}

pub(super) fn script_world_inputs(source: &str) -> Result<Option<ScriptWorldInputs>, ScriptError> {
    let Some(declaration) = source_declaration(source, "module-engine-inputs")? else {
        return Ok(None);
    };
    if !declaration.trim_start().starts_with('{') {
        return Err(ScriptError::Compile(
            "module-engine-inputs declaration needs a JSON object".into(),
        ));
    }
    let inputs: ScriptWorldInputs = serde_json::from_str(declaration)
        .map_err(|error| ScriptError::Compile(format!("invalid inputs declaration: {error}")))?;
    if inputs.components.iter().any(|id| id.trim().is_empty()) {
        return Err(ScriptError::Compile(
            "module-engine-inputs component IDs must be nonempty".into(),
        ));
    }
    Ok(Some(inputs))
}

fn shape(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| (key.clone(), shape(value)))
                .collect(),
        ),
        Value::Array(array) => serde_json::json!([array
            .first()
            .map(shape)
            .unwrap_or(Value::String("opaque".into()))]),
        Value::Null => Value::String("null".into()),
        Value::Bool(_) => Value::String("bool".into()),
        Value::Number(_) => Value::String("number".into()),
        Value::String(_) => Value::String("string".into()),
    }
}

fn value_matches(default: &Value, value: &Value) -> bool {
    match (default, value) {
        (Value::Object(defaults), Value::Object(values)) => {
            defaults.len() == values.len()
                && defaults.iter().all(|(key, default)| {
                    values
                        .get(key)
                        .is_some_and(|value| value_matches(default, value))
                })
        }
        (Value::Array(defaults), Value::Array(values)) => defaults
            .first()
            .is_none_or(|default| values.iter().all(|value| value_matches(default, value))),
        (Value::Null, Value::Null)
        | (Value::Bool(_), Value::Bool(_))
        | (Value::Number(_), Value::Number(_))
        | (Value::String(_), Value::String(_)) => true,
        _ => false,
    }
}

#[derive(Debug)]
pub(super) struct ScriptInstance {
    program_id: u64,
    revision: u64,
    state: Value,
    worker: Option<Worker>,
}

pub(super) fn new_instance(declaration: &StateDeclaration) -> Arc<Mutex<ScriptInstance>> {
    Arc::new(Mutex::new(ScriptInstance {
        program_id: NEXT_WORKER.fetch_add(1, Ordering::Relaxed),
        revision: 0,
        state: declaration.initial.clone(),
        worker: None,
    }))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrecompiledManifest {
    protocol_version: u32,
    executable: String,
    source: String,
    kind: ScriptKind,
    state: StateDeclaration,
    dependency_versions: Vec<(String, String)>,
    sdk: SdkIdentity,
}

impl CompiledScript {
    /// Another graph node may use the same compiled code, but owns independent
    /// state and a worker. Ordinary Clone deliberately shares one active owner.
    pub fn fork_instance(&self) -> Self {
        let mut fork = self.clone();
        fork.instance = new_instance(&self.state_declaration);
        fork
    }

    /// ECS inputs requested by the accepted source. No declaration uses the full view.
    pub fn world_inputs(&self) -> Option<&ScriptWorldInputs> {
        self.world_inputs.as_ref()
    }

    pub fn state_declaration(&self) -> &StateDeclaration {
        &self.state_declaration
    }

    /// Read the last accepted state; evaluating a candidate never modifies it.
    pub fn state(&self) -> Result<Value, ScriptError> {
        Ok(self.lock_instance()?.state.clone())
    }

    /// Retain state when installing a compatible candidate. The caller keeps
    /// the old CompiledScript installed if this returns an incompatibility.
    pub fn inherit_state_from(&self, previous: &Self) -> Result<(), ScriptError> {
        validate_supported_sdk(&self.sdk_identity)?;
        validate_sdk_match(previous.sdk_identity(), self.sdk_identity())?;
        if Arc::ptr_eq(&self.instance, &previous.instance) {
            return Ok(());
        }
        if !self
            .state_declaration
            .compatible_with(&previous.state_declaration)
        {
            return Err(ScriptError::Packet("incompatible state schema: keep the previous program until explicit reset or migration".into()));
        }
        let state = previous.state()?;
        self.migrate_state(state)
    }

    /// Explicit reset also terminates worker globals; this is suitable for a
    /// new Play session. It must not be triggered implicitly by a failed apply.
    pub fn reset_state(&self) -> Result<(), ScriptError> {
        self.migrate_state(self.state_declaration.initial.clone())
    }

    /// Explicit migration performed by host/tooling. This accepts only a value
    /// matching this candidate's declared schema; it does not execute old code.
    pub fn migrate_state(&self, state: Value) -> Result<(), ScriptError> {
        self.state_declaration.validate(&state)?;
        let mut instance = self.lock_instance()?;
        instance.state = state;
        instance.revision = instance.revision.wrapping_add(1);
        instance.worker = None;
        Ok(())
    }

    /// Commit only after the entire command/event transaction was accepted.
    /// A response from an older revision or another program cannot be committed.
    pub fn validate_tick(&self, tick: &ScriptTick) -> Result<(), ScriptError> {
        self.state_declaration.validate(&tick.state)?;
        let instance = self.lock_instance()?;
        if tick.program_id != instance.program_id
            || tick.revision != instance.revision
            || tick.state_schema != self.state_declaration.schema
        {
            return Err(ScriptError::Packet("stale script state transaction".into()));
        }
        Ok(())
    }

    /// Commit a previously validated response. Hosts using several workers can
    /// validate_tick on each before starting their command/state transaction.
    pub fn commit_tick(&self, tick: &ScriptTick) -> Result<(), ScriptError> {
        self.state_declaration.validate(&tick.state)?;
        let mut instance = self.lock_instance()?;
        if tick.program_id != instance.program_id
            || tick.revision != instance.revision
            || tick.state_schema != self.state_declaration.schema
        {
            return Err(ScriptError::Packet("stale script state transaction".into()));
        }
        instance.state = tick.state.clone();
        instance.revision = instance.revision.wrapping_add(1);
        Ok(())
    }

    /// Process ID is useful for diagnostics and verifying reuse. None means the
    /// worker has not started or has been stopped after an error/reset.
    pub fn worker_process_id(&self) -> Result<Option<u32>, ScriptError> {
        Ok(self
            .lock_instance()?
            .worker
            .as_ref()
            .map(|worker| worker.child.id()))
    }

    /// Stop the ordinary worker process without losing committed owned state.
    pub fn stop_worker(&self) -> Result<(), ScriptError> {
        self.lock_instance()?.worker = None;
        Ok(())
    }

    /// Reject a candidate after world/render/event validation failed. Owned
    /// state remains unchanged and the worker is restarted before another tick,
    /// preventing uncommitted worker globals from leaking into the next call.
    pub fn reject_tick(&self, tick: &ScriptTick) -> Result<(), ScriptError> {
        let mut instance = self.lock_instance()?;
        if tick.program_id != instance.program_id || tick.revision != instance.revision {
            return Err(ScriptError::Packet(
                "stale rejected script transaction".into(),
            ));
        }
        instance.worker = None;
        instance.revision = instance.revision.wrapping_add(1);
        Ok(())
    }

    pub(super) fn evaluate(
        &self,
        context: &ScriptContext,
        timeout: Duration,
        physics: Option<QueryPhysics<'_>>,
    ) -> Result<ScriptTick, ScriptError> {
        validate_supported_sdk(&self.sdk_identity)?;
        if !context.time.is_finite()
            || !context.dt.is_finite()
            || context.dt < 0.0
            || !context.base.is_finite()
        {
            return Err(ScriptError::Packet(
                "time/dt/base must be finite and dt nonnegative".into(),
            ));
        }
        let mut instance = self.lock_instance()?;
        let mut context = context.clone();
        context.state = instance.state.clone();
        context.state_schema = self.state_declaration.schema.clone();
        context.commands.clear();
        context.emitted_events.clear();
        context.setting_requests.clear();
        context.script_ui.clear();
        let diagnostic_physics_queries = physics.is_some();
        if instance.worker.is_none() {
            instance.worker = Some(Worker::start(&self.executable, &self.working_dir)?);
        }
        let result = instance
            .worker
            .as_mut()
            .unwrap()
            .exchange(&context, &self.sdk_identity, timeout, physics)
            .and_then(|value| {
                validate_packet_sdk(&value, &self.sdk_identity)?;
                if let Some(error) = value.get("error").and_then(Value::as_str) {
                    return Err(ScriptError::Packet(error.to_owned()));
                }
                let commands = serde_json::from_value(
                    value
                        .get("commands")
                        .cloned()
                        .ok_or_else(|| ScriptError::Packet("missing commands".into()))?,
                )
                .map_err(|e| ScriptError::Packet(e.to_string()))?;
                let events: Vec<Value> = serde_json::from_value(
                    value
                        .get("events")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!([])),
                )
                .map_err(|e| ScriptError::Packet(e.to_string()))?;
                let state = value
                    .get("state")
                    .cloned()
                    .ok_or_else(|| ScriptError::Packet("missing state".into()))?;
                self.state_declaration.validate(&state)?;
                let speed = value.get("speed").and_then(Value::as_f64);
                let tick = ScriptTick {
                    commands,
                    setting_requests: serde_json::from_value(
                        value
                            .get("setting_requests")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!([])),
                    )
                    .map_err(|e| ScriptError::Packet(e.to_string()))?,
                    script_ui: serde_json::from_value(
                        value
                            .get("script_ui")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!([])),
                    )
                    .map_err(|e| ScriptError::Packet(e.to_string()))?,
                    speed,
                    state,
                    events,
                    state_schema: self.state_declaration.schema.clone(),
                    program_id: instance.program_id,
                    revision: instance.revision,
                };
                if tick.commands.len() > 4096
                    || tick.events.len() > 4096
                    || tick.setting_requests.len() > 128
                {
                    return Err(ScriptError::Packet(
                        "output exceeds 4096 commands/events".into(),
                    ));
                }
                module_engine_core::validate_script_ui(&tick.script_ui)
                    .map_err(ScriptError::Packet)?;
                if self.kind == ScriptKind::Speed && tick.speed.is_none() {
                    return Err(ScriptError::Packet(
                        "speed function returned a nonfinite value".into(),
                    ));
                }
                Ok(tick)
            });
        let diagnostic_pid = instance.worker.as_ref().map(|worker| worker.child.id());
        let diagnostic_request = instance.worker.as_ref().map(|worker| worker.sequence);
        let mut probe_outcome = instance
            .worker
            .as_mut()
            .and_then(|worker| worker.probe_outcome.take());
        if let Err(error) = &result {
            self.retain_diagnostics(&error.to_string());
            if let Some(record) = &mut probe_outcome {
                record["original_kill_started_ns"] = latency_now().to_string().into();
            }
            instance.worker = None; // Original failure cleanup, independent of collector success.
            if let Some(record) = &mut probe_outcome {
                record["original_kill_finished_ns"] = latency_now().to_string().into();
            }
        }
        if let Some(mut record) = probe_outcome {
            record["tick_validation_succeeded"] = result.is_ok().into();
            probe_write_after_outcome(record); // No diagnostic file IO before original timeout cleanup.
        }
        // Diagnostic-only: archive after exchange and original failure stop.
        // No copying or context IO precedes a worker's first startup.
        if latency_case_selected()
            && !self.worker_lock.as_os_str().is_empty()
            && let Some(root) = std::env::var_os("MODULE_ENGINE_LATENCY_TRACE")
        {
            let directory = PathBuf::from(root).join("packages").join(format!(
                "{}-{}-{}",
                std::process::id(),
                instance.program_id,
                diagnostic_pid.unwrap_or(0)
            ));
            if probe_mode().is_some() {
                let metadata = serde_json::json!({"host":std::process::id(),"child":diagnostic_pid,"request_id":diagnostic_request,"program":instance.program_id,"working_dir":&self.working_dir,"schema":&self.state_declaration.schema,"physics_queries":diagnostic_physics_queries,"first_error":result.as_ref().err().map(ToString::to_string)});
                defer_package(
                    self,
                    directory,
                    &context,
                    metadata,
                    if result.is_err() {
                        diagnostic_request
                    } else {
                        None
                    },
                );
            } else {
                let first = !directory.join("script.json").is_file();
                if first || result.is_err() {
                    let saved = (|| -> Result<(), ScriptError> {
                        let context_bytes = serde_json::to_vec_pretty(&context)
                            .map_err(|error| ScriptError::Setup(error.to_string()))?;
                        let metadata = serde_json::json!({"host":std::process::id(),"child":diagnostic_pid,"request_id":diagnostic_request,"program":instance.program_id,"working_dir":&self.working_dir,"schema":&self.state_declaration.schema,"physics_queries":diagnostic_physics_queries,"first_error":result.as_ref().err().map(ToString::to_string)});
                        let metadata_bytes = serde_json::to_vec_pretty(&metadata).unwrap();
                        if first {
                            self.export_precompiled(&directory)?;
                            fs::write(directory.join("context.json"), &context_bytes)
                                .map_err(|error| ScriptError::Setup(error.to_string()))?;
                            fs::write(directory.join("metadata.json"), &metadata_bytes)
                                .map_err(|error| ScriptError::Setup(error.to_string()))?;
                        }
                        if result.is_err() {
                            let stem = format!("fault-{}", diagnostic_request.unwrap_or(0));
                            fs::write(
                                directory.join(format!("{stem}.context.json")),
                                &context_bytes,
                            )
                            .map_err(|error| ScriptError::Setup(error.to_string()))?;
                            fs::write(
                                directory.join(format!("{stem}.metadata.json")),
                                &metadata_bytes,
                            )
                            .map_err(|error| ScriptError::Setup(error.to_string()))?;
                        }
                        Ok(())
                    })();
                    if let Err(error) = saved {
                        eprintln!("LATENCY_ARCHIVE_ERROR: {error}");
                    }
                }
            }
        }
        result
    }

    fn lock_instance(&self) -> Result<std::sync::MutexGuard<'_, ScriptInstance>, ScriptError> {
        self.instance
            .lock()
            .map_err(|_| ScriptError::Worker("script instance lock was poisoned".into()))
    }

    /// Export one standalone worker and a relocatable manifest. No SDK, Cargo,
    /// Rust compiler or source compilation is involved when loading this file.
    pub fn export_precompiled(&self, directory: &Path) -> Result<PathBuf, ScriptError> {
        validate_supported_sdk(&self.sdk_identity)?;
        fs::create_dir_all(directory).map_err(|e| ScriptError::Setup(e.to_string()))?;
        let executable = format!("worker{}", std::env::consts::EXE_SUFFIX);
        fs::copy(&self.executable, directory.join(&executable))
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        let manifest = PrecompiledManifest {
            protocol_version: WORKER_PROTOCOL_VERSION,
            executable,
            source: self.source.clone(),
            kind: self.kind,
            state: self.state_declaration.clone(),
            dependency_versions: self.dependency_versions.clone(),
            sdk: self.sdk_identity.clone(),
        };
        let path = directory.join("script.json");
        fs::write(
            &path,
            serde_json::to_vec_pretty(&manifest).map_err(|e| ScriptError::Setup(e.to_string()))?,
        )
        .map_err(|e| ScriptError::Setup(e.to_string()))?;
        Ok(path)
    }

    /// Load with package-root-relative asset access. The manifest's executable
    /// must remain inside its directory, including after resolving symlinks.
    pub fn load_precompiled(
        manifest_path: &Path,
        package_root: &Path,
    ) -> Result<Self, ScriptError> {
        Self::load_precompiled_with_sdk(manifest_path, package_root, &SdkIdentity::current())
    }

    /// Validate the exact portable API against this Player's supported identity;
    /// native loading does not inspect or require physical SDK source files.
    pub fn load_precompiled_with_sdk(
        manifest_path: &Path,
        package_root: &Path,
        expected_sdk: &SdkIdentity,
    ) -> Result<Self, ScriptError> {
        validate_supported_sdk(expected_sdk)?;
        let mut bytes = Vec::new();
        fs::File::open(manifest_path)
            .map_err(|e| ScriptError::Setup(e.to_string()))?
            .take(MAX_MANIFEST + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        if bytes.len() as u64 > MAX_MANIFEST {
            return Err(ScriptError::Setup(
                "precompiled manifest exceeds 8 MiB".into(),
            ));
        }
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| ScriptError::Setup(error.to_string()))?;
        if value.get("protocol_version").and_then(Value::as_u64)
            != Some(u64::from(WORKER_PROTOCOL_VERSION))
        {
            return Err(ScriptError::Setup(format!(
                "Unsupported precompiled script protocol; export the Player package for protocol {WORKER_PROTOCOL_VERSION}"
            )));
        }
        let manifest: PrecompiledManifest =
            serde_json::from_value(value).map_err(|e| ScriptError::Setup(e.to_string()))?;
        validate_sdk_match(&manifest.sdk, expected_sdk)?;
        if manifest.source.len() > MAX_PACKET {
            return Err(ScriptError::Setup(
                "precompiled source exceeds 1 MiB".into(),
            ));
        }
        if StateDeclaration::from_source(&manifest.source)? != manifest.state {
            return Err(ScriptError::Setup(
                "precompiled state declaration differs from source metadata".into(),
            ));
        }
        let world_inputs = script_world_inputs(&manifest.source)?;
        let relative = Path::new(&manifest.executable);
        if relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
            || relative.as_os_str().is_empty()
        {
            return Err(ScriptError::Setup(
                "precompiled executable must be a relative path without traversal".into(),
            ));
        }
        let directory = manifest_path
            .parent()
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        let executable = directory
            .join(relative)
            .canonicalize()
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        if !executable.starts_with(&directory) || !executable.is_file() {
            return Err(ScriptError::Setup(
                "precompiled executable escapes manifest directory".into(),
            ));
        }
        let working_dir = package_root
            .canonicalize()
            .map_err(|e| ScriptError::Setup(e.to_string()))?;
        let retained_scopes = [
            super::cleanup::fixture_for(manifest_path),
            super::cleanup::fixture_for(&working_dir),
        ]
        .into_iter()
        .flatten()
        .collect();
        Ok(Self {
            source: manifest.source,
            kind: manifest.kind,
            executable,
            working_dir,
            worker_lock: PathBuf::new(),
            dependency_versions: manifest.dependency_versions,
            instance: new_instance(&manifest.state),
            state_declaration: manifest.state,
            world_inputs,
            sdk_identity: manifest.sdk,
            _artifacts: None,
            _retained_scopes: retained_scopes,
        })
    }
}

fn validate_packet_sdk(packet: &Value, expected: &SdkIdentity) -> Result<(), ScriptError> {
    let sdk: SdkIdentity = serde_json::from_value(
        packet
            .get("sdk")
            .cloned()
            .ok_or_else(|| ScriptError::Packet("Missing worker SDK identity".into()))?,
    )
    .map_err(|error| ScriptError::Packet(format!("Worker SDK identity: {error}")))?;
    validate_sdk_match(&sdk, expected).map_err(|error| ScriptError::Packet(error.to_string()))
}

#[derive(Debug)]
struct Worker {
    child: super::OwnedChild,
    input: mpsc::SyncSender<Vec<u8>>,
    output: mpsc::Receiver<Result<Value, ScriptError>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    sequence: u64,
    probe_service: Option<mpsc::SyncSender<ProbeCommand>>,
    probe_identity: Option<ProbeIdentity>,
    probe_setup: Value,
    probe_outcome: Option<Value>,
}

impl Worker {
    fn start(executable: &Path, directory: &Path) -> Result<Self, ScriptError> {
        let service = probe_service(); // Ready before child spawn, outside exchange deadline.
        let mut command = Command::new(executable);
        command
            .arg(worker_argument())
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !latency_case_selected() {
            command.env_remove("MODULE_ENGINE_LATENCY_TRACE");
        }
        let mut child = super::OwnedChild::spawn(&mut command)?;
        let worker_id = child.id();
        let (probe_identity, probe_setup) = probe_register(service.as_ref(), worker_id);
        let mut stdin = child.stdin.take().unwrap();
        let (input, requests) = mpsc::sync_channel::<Vec<u8>>(1);
        thread::spawn(move || {
            while let Ok(bytes) = requests.recv() {
                let request = if latency_enabled().is_some() {
                    serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|v| v["request_id"].as_u64())
                        .unwrap_or(0)
                } else {
                    0
                };
                latency_trace("writer_begin", request, worker_id, "");
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
                latency_trace("writer_flushed", request, worker_id, "");
            }
        });
        // This is a startup handle for the private response writer. The worker
        // detaches it from stdout before invoking Custom code.
        let pipe = child.stdout.take().unwrap();
        let (responses, output) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            let mut line = Vec::new();
            loop {
                line.clear();
                let count = (&mut reader)
                    .take((MAX_PACKET + 2) as u64)
                    .read_until(b'\n', &mut line);
                let packet = match count {
                    Ok(0) => Err(ScriptError::Worker("worker closed output".into())),
                    Ok(_) if line.len() > MAX_PACKET + 1 => {
                        Err(ScriptError::Packet("worker output exceeds 1 MiB".into()))
                    }
                    Ok(_) if line.last() != Some(&b'\n') => {
                        Err(ScriptError::Packet("unterminated worker packet".into()))
                    }
                    Ok(_) => serde_json::from_slice::<Value>(&line)
                        .map_err(|error| ScriptError::Packet(error.to_string())),
                    Err(error) => Err(ScriptError::Worker(error.to_string())),
                };
                if let Ok(ref value) = packet {
                    latency_trace(
                        "reader_packet",
                        value.get("request_id").and_then(Value::as_u64).unwrap_or(0),
                        worker_id,
                        "",
                    );
                }
                let invalid = packet.is_err();
                if responses.send(packet).is_err() || invalid {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let diagnostic = Arc::clone(&stderr);
        let mut pipe = child.stderr.take().unwrap();
        thread::spawn(move || {
            let mut bytes = [0_u8; 8192];
            while let Ok(count) = pipe.read(&mut bytes) {
                if count == 0 {
                    break;
                }
                if let Ok(mut buffer) = diagnostic.lock() {
                    let remaining = 8192_usize.saturating_sub(buffer.len());
                    buffer.extend_from_slice(&bytes[..count.min(remaining)]);
                }
            }
        });
        Ok(Self {
            child,
            input,
            output,
            stderr,
            sequence: 0,
            probe_service: service,
            probe_identity,
            probe_setup,
            probe_outcome: None,
        })
    }

    fn exchange(
        &mut self,
        context: &ScriptContext,
        sdk: &SdkIdentity,
        timeout: Duration,
        physics: Option<QueryPhysics<'_>>,
    ) -> Result<Value, ScriptError> {
        let request = self.sequence.wrapping_add(1);
        let started_ns = latency_now();
        let result = self.exchange_body(context, sdk, timeout, physics);
        let finished_ns = latency_now(); // Freeze real outcome BEFORE diagnostics/collector wait.
        latency_trace(
            if result.is_ok() {
                "host_terminal_ok"
            } else {
                "host_terminal_error"
            },
            request,
            self.child.id(),
            &context.state_schema,
        );
        if probe_mode().is_some() {
            let snapshot = if matches!(&result, Err(ScriptError::Timeout(_))) {
                Some(probe_after_timeout(
                    self.probe_service.as_ref(),
                    self.probe_identity,
                ))
            } else {
                None
            };
            self.probe_outcome = Some(
                serde_json::json!({"host":std::process::id(),"child":self.child.id(),"request":request,
                "exchange_started_ns":started_ns.to_string(),"exchange_finished_ns":finished_ns.to_string(),
                "schema":&context.state_schema,"fixture_delay_ms":if context.state_schema=="diagnostic.boundary" {context.input.get("diagnostic_delay_ms").and_then(Value::as_u64)} else {None},"exchange_outcome":if result.is_ok(){"accepted"}else if matches!(&result,Err(ScriptError::Timeout(_))){"timeout"}else{"error"},
                "timeout_ms":timeout.as_millis(),"mode":probe_mode(),"setup":self.probe_setup,"probe":snapshot}),
            );
        }
        result
    }

    fn exchange_body(
        &mut self,
        context: &ScriptContext,
        sdk: &SdkIdentity,
        timeout: Duration,
        physics: Option<QueryPhysics<'_>>,
    ) -> Result<Value, ScriptError> {
        let start = Instant::now();
        self.sequence = self.sequence.wrapping_add(1);
        latency_trace(
            "host_begin",
            self.sequence,
            self.child.id(),
            &context.state_schema,
        );
        let mut packet = serde_json::json!({"request_id":self.sequence,"sdk":sdk});
        packet["context"] = serde_json::to_value(context)
            .map_err(|error| ScriptError::Packet(error.to_string()))?;
        if physics.is_some() {
            packet["physics_queries"] = Value::Bool(true);
        }
        if latency_enabled().is_some() {
            packet["trace_host_pid"] = std::process::id().into();
        }
        self.send(&packet)?;
        latency_trace(
            "host_enqueued",
            self.sequence,
            self.child.id(),
            &context.state_schema,
        );

        let mut queries = 0;
        loop {
            let remaining = timeout
                .checked_sub(start.elapsed())
                .ok_or(ScriptError::Timeout(timeout.as_millis()))?;
            let mut response = self.receive(remaining, timeout)?;
            latency_trace(
                if response.get("physics_query").is_some() {
                    "host_physics_packet"
                } else {
                    "host_final_packet"
                },
                self.sequence,
                self.child.id(),
                &context.state_schema,
            );
            if response.get("request_id").and_then(Value::as_u64) != Some(self.sequence) {
                return Err(ScriptError::Packet(
                    "worker returned a stale request ID".into(),
                ));
            }
            let Some(request) = response
                .as_object_mut()
                .and_then(|packet| packet.remove("physics_query"))
            else {
                return Ok(response);
            };
            validate_packet_sdk(&response, sdk)?;
            let physics =
                physics.ok_or_else(|| ScriptError::Packet("physics queries unavailable".into()))?;
            queries += 1;
            if queries > MAX_PHYSICS_QUERIES {
                return Err(ScriptError::Packet(
                    "worker exceeded 64 physics queries in one update".into(),
                ));
            }
            let query: PhysicsQuery = serde_json::from_value(request)
                .map_err(|error| ScriptError::Packet(format!("Invalid physics query: {error}")))?;
            self.send(&serde_json::json!({
                "request_id": self.sequence,
                "physics_result": physics(&query),
            }))?;
        }
    }

    fn send(&self, packet: &Value) -> Result<(), ScriptError> {
        let mut bytes =
            serde_json::to_vec(packet).map_err(|error| ScriptError::Packet(error.to_string()))?;
        if bytes.len() > MAX_PACKET {
            return Err(ScriptError::Packet("input exceeds 1 MiB".into()));
        }
        bytes.push(b'\n');
        self.input
            .try_send(bytes)
            .map_err(|_| ScriptError::Worker("worker input unavailable".into()))
    }

    fn receive(&self, remaining: Duration, timeout: Duration) -> Result<Value, ScriptError> {
        let response = self
            .output
            .recv_timeout(remaining)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => ScriptError::Timeout(timeout.as_millis()),
                mpsc::RecvTimeoutError::Disconnected => {
                    ScriptError::Worker("worker output unavailable".into())
                }
            })?;
        response.map_err(|error| {
            let details = self
                .stderr
                .lock()
                .ok()
                .map(|s| String::from_utf8_lossy(&s).to_string())
                .unwrap_or_default();
            if details.is_empty() {
                error
            } else {
                ScriptError::Worker(format!("{error}: {details}"))
            }
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.child.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "isolated diagnostic: bounded posttimeout probe and same executable boundaries"]
    fn diagnostic_postmortem_boundaries() {
        crate::requires_offline_sdk!();
        let _diagnostic_case =
            diagnostic_case_scope("persistent::tests::diagnostic_postmortem_boundaries");
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let package = PathBuf::from(
            std::env::var_os("MODULE_ENGINE_LATENCY_BOUNDARY_PACKAGE")
                .expect("explicit owned output required"),
        );
        fs::create_dir_all(&package).unwrap();
        let package = package.canonicalize().unwrap();
        assert!(package.starts_with(root.join("outputs")));
        if !package.join("script.json").is_file() {
            let artifacts =
                crate::TestArtifactGuard::new(&root.join(".work/test-temp"), "postmortem-boundary")
                    .unwrap();
            let compiler = crate::ScriptCompiler::new(root.clone(), artifacts.path().to_owned());
            let source = r#"// module-engine-state: {"schema":"diagnostic.boundary","initial":{"ticks":0}}
fn update(ctx: &mut ScriptContext) {
    let delay = ctx.input["diagnostic_delay_ms"].as_u64().unwrap();
    super::latency_sleep(std::time::Duration::from_millis(delay), &ctx.state_schema);
    ctx.state["ticks"] = serde_json::json!(ctx.state["ticks"].as_u64().unwrap()+1);
}
"#;
            compiler
                .compile(source)
                .unwrap()
                .export_precompiled(&package)
                .unwrap();
        }
        if std::env::var("MODULE_ENGINE_LATENCY_BOUNDARY_PREPARE")
            .ok()
            .as_deref()
            == Some("1")
        {
            return;
        }
        let mode = probe_mode().expect("explicit postmortem or filetrace required");
        let mut rows = Vec::new();
        for physics_queries in [false, true] {
            for delay in [0_u64, 80, 149, 151, 240] {
                let script =
                    CompiledScript::load_precompiled(&package.join("script.json"), &package)
                        .unwrap();
                let mut context = ScriptContext::new(1.0, 0.016, vec![]);
                context.input = serde_json::json!({"diagnostic_delay_ms":delay});
                let before = script.state().unwrap();
                let started = Instant::now();
                let tick = if physics_queries {
                    script.tick_with_physics_queries(&context, Duration::from_millis(150), |_| {
                        panic!("Unexpected boundary query")
                    })
                } else {
                    script.tick(&context, Duration::from_millis(150))
                };
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                let outcome = match tick {
                    Ok(tick) => {
                        script.commit_tick(&tick).unwrap();
                        "accepted"
                    }
                    Err(ScriptError::Timeout(ms)) => {
                        assert_eq!(ms, 150);
                        assert_eq!(script.state().unwrap(), before);
                        assert!(script.worker_process_id().unwrap().is_none());
                        "timeout150"
                    }
                    Err(error) => panic!("Boundary infrastructure: {error}"),
                };
                rows.push(serde_json::json!({"delay_ms":delay,"physics_queries":physics_queries,"outcome":outcome,
                    "elapsed_ms":elapsed,"state_before":before,"state_after":script.state().unwrap(),"pid_after":script.worker_process_id().unwrap()}));
                fs::write(
                    package.join(format!("boundary-{mode}.json")),
                    serde_json::to_vec_pretty(&rows).unwrap(),
                )
                .unwrap();
                if delay <= 80 {
                    assert_eq!(
                        outcome, "accepted",
                        "short positive control unexpectedly faulted; preserve and investigate"
                    );
                }
                if delay >= 151 {
                    assert_eq!(outcome, "timeout150", "real delay beyond150 was accepted");
                }
                //149 is intentionally observational: IPC/startup and scheduling also consume150.
                if delay == 0 && !physics_queries {
                    let instance = script.lock_instance().unwrap();
                    let worker = instance.worker.as_ref().unwrap();
                    let identity = worker
                        .probe_identity
                        .expect("collector setup was not ready");
                    let wrong = ProbeIdentity {
                        start_ticks: identity.start_ticks + 1,
                        ..identity
                    };
                    let negative = probe_after_timeout(worker.probe_service.as_ref(), Some(wrong));
                    assert_eq!(negative["snapshot"]["status"], "identity_mismatch");
                    let expired = std::sync::atomic::AtomicBool::new(true);
                    assert_eq!(
                        probe_snapshot(identity, 0, &expired)["status"],
                        "expired_before_read"
                    );
                    fs::write(
                        package.join(format!("guards-{mode}.json")),
                        serde_json::to_vec_pretty(&negative).unwrap(),
                    )
                    .unwrap();
                }
            }
        }
        //Model only: blocked collector must not make parent join/proc-read or accept a late result.
        let (sender, receiver) = mpsc::sync_channel(1);
        let fake = thread::spawn(move || {
            if let Ok(ProbeCommand::Snapshot(_, _, _, response)) = receiver.recv() {
                thread::sleep(Duration::from_millis(20));
                let _ = response.try_send(serde_json::json!({"late_result":true}));
            }
        });
        let late = probe_after_timeout(
            Some(&sender),
            Some(ProbeIdentity {
                pid: std::process::id(),
                parent: std::process::id(),
                start_ticks: 0,
            }),
        );
        assert!(late["snapshot"].is_null());
        fs::write(
            package.join(format!("late-guard-{mode}.json")),
            serde_json::to_vec_pretty(&late).unwrap(),
        )
        .unwrap();
        fake.join().unwrap(); //Only this model thread, AFTER parent wait evidence. Never the real collector.
    }

    #[test]
    #[ignore = "isolated diagnostic: exact precompiled packet replay"]
    fn diagnostic_replay_precompiled_latency_packet() {
        let directory = PathBuf::from(
            std::env::var_os("MODULE_ENGINE_LATENCY_REPLAY_PACKAGE")
                .expect("explicit diagnostic package required"),
        );
        let metadata: Value =
            serde_json::from_slice(&fs::read(directory.join("metadata.json")).unwrap()).unwrap();
        let physics_queries = metadata
            .get("physics_queries")
            .and_then(Value::as_bool)
            .expect("captured outer physics flag required");
        let working = PathBuf::from(metadata["working_dir"].as_str().unwrap());
        fs::create_dir_all(&working).unwrap();
        let context: ScriptContext =
            serde_json::from_slice(&fs::read(directory.join("context.json")).unwrap()).unwrap();
        let script =
            CompiledScript::load_precompiled(&directory.join("script.json"), &working).unwrap();
        assert_eq!(script.state_declaration().schema, context.state_schema);
        assert_eq!(metadata["schema"].as_str().unwrap(), context.state_schema);
        script.migrate_state(context.state.clone()).unwrap();
        assert_eq!(
            script.state().unwrap(),
            context.state,
            "captured committed state was not restored"
        );
        let rounds: usize = std::env::var("MODULE_ENGINE_LATENCY_REPLAY_ROUNDS")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(1);
        assert!((1..=64).contains(&rounds));
        let mut rows = Vec::new();
        for round in 0..rounds {
            let before = script.state().unwrap();
            let pid_before = script.worker_process_id().unwrap();
            let started = Instant::now();
            let result = if physics_queries {
                script.tick_with_physics_queries(&context, Duration::from_millis(150), |_| {
                    panic!("Unrecorded physics query in exact replay")
                })
            } else {
                script.tick(&context, Duration::from_millis(150))
            };
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
            let outcome = match result {
                Ok(tick) => {
                    script.commit_tick(&tick).unwrap();
                    "accepted"
                }
                Err(ScriptError::Timeout(ms)) => {
                    assert_eq!(ms, 150);
                    assert_eq!(
                        before,
                        script.state().unwrap(),
                        "timeout committed candidate state"
                    );
                    assert_eq!(
                        script.worker_process_id().unwrap(),
                        None,
                        "timeout retained worker"
                    );
                    "timeout150"
                }
                Err(error) => panic!("Unexpected replay failure: {error}"),
            };
            rows.push(serde_json::json!({"round":round,"outcome":outcome,"elapsed_ms":elapsed_ms,"pid_before":pid_before,"pid_after":script.worker_process_id().unwrap(),"state_before":before,"state":script.state().unwrap()}));
            if outcome == "timeout150" {
                break;
            }
        }
        let report = serde_json::json!({"package":directory,"executable":&script.executable,"schema":script.state_declaration().schema,"physics_queries":physics_queries,"restored_state":context.state,"captured_request_id":metadata["request_id"],"captured_child":metadata["child"],"rows":rows});
        eprintln!("LATENCY_REPLAY {}", serde_json::to_string(&report).unwrap());
        if let Some(root) = std::env::var_os("MODULE_ENGINE_LATENCY_TRACE") {
            fs::write(
                PathBuf::from(root).join(format!("replay-{}.json", std::process::id())),
                serde_json::to_vec_pretty(&report).unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn custom_inputs_use_only_explicit_leading_object_metadata() {
        let plain = "fn update(_: &mut ScriptContext) {}";
        assert_eq!(script_world_inputs(plain).unwrap(), None);
        assert_eq!(
            script_world_inputs(&format!("// module-engine-inputs: {{}}\n{plain}")).unwrap(),
            Some(ScriptWorldInputs::default())
        );
        let header = r#"// module-engine-inputs: {"objects":true,"components":["actor"]}"#;
        let inputs = script_world_inputs(&format!("\u{feff}{header}\n{plain}"))
            .unwrap()
            .unwrap();
        assert!(inputs.objects);
        assert!(!inputs.references);
        assert_eq!(
            inputs.components,
            std::collections::BTreeSet::from(["actor".to_owned()])
        );
        for bad in [
            "[]",
            "null",
            "{",
            r#"{"objects":"true"}"#,
            r#"{"object":true}"#,
            r#"{"components":[" "]}"#,
        ] {
            assert!(script_world_inputs(&format!("// module-engine-inputs: {bad}")).is_err());
        }
        assert!(script_world_inputs(&format!("{header}\n{header}")).is_err());
        assert_eq!(
            script_world_inputs(&format!("{plain}\n{header}")).unwrap(),
            None
        );
    }

    #[test]
    fn custom_stdout_and_stderr_are_separate_from_worker_packets() {
        crate::requires_offline_sdk!();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let artifacts =
            crate::TestArtifactGuard::new(&root.join(".work/test-temp"), "worker-output").unwrap();
        let compiler = crate::ScriptCompiler::new(root, artifacts.path().to_owned());
        let source = r#"// module-engine-state: {"schema":"output.v1","initial":{"count":0}}

#[cfg(windows)]
fn write_windows_stdout() {
    use std::{ffi::{c_char, c_void}, process::{Command, Stdio}};
    unsafe extern "C" {
        fn puts(message: *const c_char) -> i32;
        fn fflush(stream: *mut c_void) -> i32;
    }

    // Keep an unrelated file open where a stale CRT handle could be reused.
    let _sentinel = std::fs::OpenOptions::new()
        .write(true)
        .open("stdout-sentinel.bin").unwrap();
    // SAFETY: the message is NUL-terminated. fflush(NULL) flushes CRT output streams.
    let (put, flush) = unsafe {
        (puts(c"__MODULE_ENGINE_SCRIPT_PACKET__ CRT stdout".as_ptr()),
         fflush(std::ptr::null_mut()))
    };
    assert!(put >= 0 && flush == 0, "CRT stdout write/flush failed: {put}/{flush}");

    // The generated SDK probe prints its identity to stdout and then exits.
    let child = Command::new(std::env::current_exe().unwrap())
        .arg("__SDK_IDENTITY_ARGUMENT__")
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .status().unwrap();
    assert!(child.success(), "child with inherited stdout: {child}");
}

fn update(ctx: &mut ScriptContext) {
    #[cfg(windows)]
    write_windows_stdout();
    println!("ordinary output");
    println!("__MODULE_ENGINE_SCRIPT_PACKET__ user diagnostic");
    eprintln!("__MODULE_ENGINE_SCRIPT_PACKET__ user stderr");
    std::io::Write::write_all(&mut std::io::stdout(), &vec![b'x'; 1048578]).unwrap();
    let count = ctx.state["count"].as_u64().unwrap() + 1;
    ctx.state["count"] = serde_json::json!(count);
    ctx.set_color(1, [10, 20, 30, 255]);
    ctx.emit_event(serde_json::json!({"count":count}));
}
"#
        .replace("__SDK_IDENTITY_ARGUMENT__", crate::SDK_IDENTITY_ARGUMENT);
        let script = compiler.compile(&source).unwrap();
        let old_mode = Command::new(&script.executable)
            .arg("--module-engine-json-worker")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!old_mode.status.success());
        assert!(String::from_utf8_lossy(&old_mode.stderr).contains(&worker_argument()));
        #[cfg(windows)]
        let sentinel = artifacts.path().join("stdout-sentinel.bin");
        #[cfg(windows)]
        let untouched = b"ordinary fixture file";
        #[cfg(windows)]
        let script = {
            fs::write(&sentinel, untouched).unwrap();
            script.with_asset_root(artifacts.path()).unwrap()
        };
        let context = ScriptContext::new(1.0, 0.016, vec![]);
        let mut previous_pid = None;
        for count in 1..=2 {
            let pending = script.tick(&context, Duration::from_secs(5));
            #[cfg(windows)]
            assert_eq!(fs::read(&sentinel).unwrap(), untouched);
            let tick = pending.unwrap();
            assert_eq!(tick.state, serde_json::json!({"count":count}));
            assert_eq!(tick.events, [serde_json::json!({"count":count})]);
            assert_eq!(
                tick.commands,
                [module_engine_core::ControlCommand::World(
                    module_engine_core::WorldCommand::SetColor {
                        id: 1,
                        color: [10, 20, 30, 255],
                    }
                )]
            );
            script.commit_tick(&tick).unwrap();
            let pid = script.worker_process_id().unwrap().unwrap();
            assert_eq!(*previous_pid.get_or_insert(pid), pid);
        }

        {
            let mut instance = script.lock_instance().unwrap();
            let worker = instance.worker.as_mut().unwrap();
            // Dropping the sender closes the input pipe after the two requests.
            drop(std::mem::replace(
                &mut worker.input,
                mpsc::sync_channel(1).0,
            ));
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(status) = worker.child.try_wait().unwrap() {
                    assert!(status.success(), "worker exited with {status}");
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "worker did not exit at EOF"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        #[cfg(windows)]
        let process = {
            use std::os::windows::io::AsHandle;
            let instance = script.lock_instance().unwrap();
            instance
                .worker
                .as_ref()
                .unwrap()
                .child
                .as_handle()
                .try_clone_to_owned()
                .unwrap()
        };
        script.stop_worker().unwrap();
        assert_eq!(script.worker_process_id().unwrap(), None);
        assert_eq!(script.state().unwrap(), serde_json::json!({"count":2}));
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, RawHandle};
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn WaitForSingleObject(handle: RawHandle, milliseconds: u32) -> u32;
            }
            // SAFETY: process is a live duplicate of this worker's process
            // handle. A zero timeout only checks whether it has signaled exit.
            assert_eq!(
                unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
                0
            );
        }
        #[cfg(target_os = "linux")]
        {
            let pid = previous_pid.unwrap() as libc::pid_t;
            // SAFETY: signal 0 checks this positive PID without sending a signal.
            assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::ESRCH)
            );
        }
    }

    #[test]
    fn worker_packets_require_exact_sdk_before_any_payload_is_accepted() {
        let current = SdkIdentity::current();
        validate_packet_sdk(&serde_json::json!({"sdk":current}), &current).unwrap();
        for sdk in [
            Value::Null,
            serde_json::json!({"version":"old","data_api_fingerprint":"module-engine-data-api/v2"}),
            serde_json::json!({"version":current.version,"data_api_fingerprint":"module-engine-data-api/v1"}),
        ] {
            assert!(matches!(
                validate_packet_sdk(
                    &serde_json::json!({"sdk":sdk,"state":{"count":99},"commands":[]}),
                    &current
                ),
                Err(ScriptError::Packet(_))
            ));
        }
        assert!(validate_packet_sdk(&serde_json::json!({"state":{"count":99}}), &current).is_err());
    }

    #[test]
    fn precompiled_identity_is_exact_without_a_physical_sdk_or_worker_start() {
        let artifacts =
            super::super::TestArtifactGuard::new(&std::env::temp_dir(), "module-precompiled-sdk")
                .unwrap();
        let root = artifacts.path().to_path_buf();
        fs::write(
            root.join("not-started.exe"),
            b"not an executable; loading metadata must not run it",
        )
        .unwrap();
        let source = "fn update(_: &mut ScriptContext) {}";
        let manifest = PrecompiledManifest {
            protocol_version: WORKER_PROTOCOL_VERSION,
            executable: "not-started.exe".into(),
            source: source.into(),
            kind: ScriptKind::Update,
            state: StateDeclaration::default(),
            dependency_versions: vec![],
            sdk: SdkIdentity::current(),
        };
        let path = root.join("script.json");
        let value = serde_json::to_value(manifest).unwrap();
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        let loaded = CompiledScript::load_precompiled(&path, &root).unwrap();
        assert_eq!(loaded.sdk_identity(), &SdkIdentity::current());
        assert_eq!(loaded.worker_process_id().unwrap(), None);
        assert_eq!(loaded.state().unwrap(), Value::Null);
        assert!(!root.join("engine-sdk.json").exists());
        let prior_sdk = "module-engine-data-api/v3";
        let current = SdkIdentity::current();
        let protocol_error = "Unsupported precompiled script protocol";
        for (protocol, sdk_api, expected_error) in [
            (2, prior_sdk, protocol_error),
            (3, prior_sdk, protocol_error),
            (3, current.data_api_fingerprint.as_str(), protocol_error),
            (
                WORKER_PROTOCOL_VERSION,
                prior_sdk,
                "SDK requires exact data/API identity",
            ),
        ] {
            let mut wrong = value.clone();
            wrong["protocol_version"] = serde_json::json!(protocol);
            wrong["sdk"]["data_api_fingerprint"] = serde_json::json!(sdk_api);
            fs::write(&path, serde_json::to_vec(&wrong).unwrap()).unwrap();
            let error = CompiledScript::load_precompiled(&path, &root).unwrap_err();
            assert!(error.to_string().contains(expected_error), "{error}");
        }
        let mut wrong_version = value.clone();
        wrong_version["sdk"]["version"] = serde_json::json!("other");
        let mut missing_sdk = value;
        missing_sdk.as_object_mut().unwrap().remove("sdk");
        for wrong in [wrong_version, missing_sdk] {
            fs::write(&path, serde_json::to_vec(&wrong).unwrap()).unwrap();
            assert!(CompiledScript::load_precompiled(&path, &root).is_err());
        }
        assert_eq!(loaded.worker_process_id().unwrap(), None);
        assert_eq!(loaded.state().unwrap(), Value::Null);
    }

    #[test]
    fn state_schema_checks_structure_types_version_and_explicit_array_items() {
        let source = "// module-engine-state: {\"schema\":\"combat.v1\",\"initial\":{\"timer\":0.0,\"hits\":[{\"id\":0}]}}\nfn update(_: &mut ScriptContext) {}";
        let declared = StateDeclaration::from_source(source).unwrap();
        assert!(
            declared
                .validate(&serde_json::json!({"timer":2.0,"hits":[{"id":5},{"id":8}]}))
                .is_ok()
        );
        assert!(
            declared
                .validate(&serde_json::json!({"timer":"wrong","hits":[]}))
                .is_err()
        );
        assert!(
            declared
                .validate(&serde_json::json!({"timer":0,"hits":[{"name":"unexpected"}]}))
                .is_err()
        );
        assert!(declared.compatible_with(
            &StateDeclaration::from_source(&source.replace("0.0", "3.0")).unwrap()
        ));
        assert!(!declared.compatible_with(
            &StateDeclaration::from_source(&source.replace("combat.v1", "combat.v2")).unwrap()
        ));
        assert!(
            !declared.compatible_with(
                &StateDeclaration::from_source(
                    &source.replace("\"timer\":0.0", "\"cooldown\":0.0")
                )
                .unwrap()
            )
        );
        assert_eq!(StateDeclaration::from_source("#![doc = r#\"\n// module-engine-state: {\"schema\":\"not metadata\",\"initial\":{}}\n\"#]\nfn update(_: &mut ScriptContext) {}").unwrap(), StateDeclaration::default());
        let header = source.lines().next().unwrap();
        assert!(StateDeclaration::from_source(&format!("{header}\n{source}")).is_err());
        assert_eq!(StateDeclaration::from_source("fn update(_: &mut ScriptContext) { let text = r#\"\n// module-engine-state: {\"schema\":\"not metadata\",\"initial\":{}}\n\"#; }").unwrap(), StateDeclaration::default());
    }
}
