//! Opt-in Linux diagnostic transport. No file IO or allocation in `event`.
//! A mapping is owned by every producer via Arc; only committed atomic slots are read.
use std::{
    fs::File,
    io,
    os::fd::{AsRawFd, FromRawFd},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};
// Current UI wait windows <196s. Lifecycle has34 static WAIT-bound call sites;
// adding2 extra active input iterations gives432s (128 queued inputs are paused).
// At80ms/callback: <=21 events/call + <100 heartbeat gaps/s => <156600 slots.
// 262142 slots leave >1.6x margin; scheduling anomalies remain explicit overflow.
const BYTES: usize = 16 * 1024 * 1024;
const WORDS: usize = BYTES / 8;
const HEADER: usize = 16;
const STRIDE: usize = 8;
const CAPACITY: usize = (WORDS - HEADER) / STRIDE;
static LIVE_MAPPINGS: AtomicU64 = AtomicU64::new(0);
const MAGIC: u64 = 0x4d45504841534501;
unsafe extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        off: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn gettid() -> i32;
    fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> i32;
    fn clock_gettime(clock: i32, output: *mut Timespec) -> i32;
}
#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}
impl std::fmt::Debug for Memory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhaseMemory(redacted)")
    }
}
type ProbeRequest = (
    std::sync::mpsc::SyncSender<serde_json::Value>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
);
struct OwnProbe {
    requests: std::sync::mpsc::SyncSender<ProbeRequest>,
    owner: std::thread::JoinHandle<()>,
}
fn owned_stat(file: &mut File) -> io::Result<(u64, u64, char, u64, u64)> {
    use std::io::{Read, Seek};
    file.rewind()?;
    // Consume at most field22; address fields are never read or exported.
    let mut byte = [0u8; 1];
    let mut closed = false;
    for _ in 0..96 {
        file.read_exact(&mut byte)?;
        if byte[0] == b')' {
            closed = true;
            break;
        }
    }
    if !closed {
        return Err(io::Error::other("owned stat command shape"));
    }
    let mut fields = Vec::new();
    let mut token = Vec::new();
    for _ in 0..1024 {
        file.read_exact(&mut byte)?;
        if byte[0].is_ascii_whitespace() {
            if !token.is_empty() {
                fields
                    .push(String::from_utf8(std::mem::take(&mut token)).map_err(io::Error::other)?);
                if fields.len() == 20 {
                    break;
                }
            }
        } else {
            token.push(byte[0]);
            if token.len() > 32 {
                return Err(io::Error::other("owned stat token bound"));
            }
        }
    }
    if fields.len() != 20 {
        return Err(io::Error::other("owned stat field count"));
    }
    let state = fields[0]
        .chars()
        .next()
        .ok_or_else(|| io::Error::other("missing state"))?;
    if !"RSDTtXZPIW".contains(state) {
        return Err(io::Error::other("unknown owned state"));
    }
    let number = |i: usize| fields[i].parse::<u64>().map_err(io::Error::other);
    Ok((number(1)?, number(19)?, state, number(11)?, number(12)?))
}
fn owned_sched(file: &mut File) -> io::Result<[u64; 3]> {
    use std::io::{Read, Seek};
    file.rewind()?;
    let mut text = String::new();
    file.take(128).read_to_string(&mut text)?;
    let values = text
        .split_whitespace()
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    values
        .try_into()
        .map_err(|_| io::Error::other("owned schedstat shape"))
}
impl OwnProbe {
    fn start(child: u32) -> (Option<Self>, bool) {
        let (requests, receiver) = std::sync::mpsc::sync_channel::<ProbeRequest>(1);
        let (ready, registration) = std::sync::mpsc::sync_channel(1);
        let parent = std::process::id() as u64;
        let owner=std::thread::Builder::new().name("own-child-postlimit".into()).spawn(move || {
            let opened=(|| -> io::Result<_> {
                let mut state=File::open(format!("/proc/{child}/stat"))?;
                let mut sched=File::open(format!("/proc/{child}/schedstat"))?;
                let identity=owned_stat(&mut state)?;
                if identity.0!=parent { return Err(io::Error::other("owned child PPid mismatch")); }
                let initial=owned_sched(&mut sched)?;
                Ok((state,sched,identity.1,initial))
            })();
            let Ok((mut state,mut sched,start,initial))=opened else { let _=ready.send(false); return; };
            if ready.send(true).is_err() { return; }
            while let Ok((sender,cancelled))=receiver.recv() {
                if cancelled.load(Ordering::Acquire) { continue; }
                let started=Memory::now(1);
                let mut record=serde_json::json!({"child":child,"tid":child,"collection_start_ns":started,"initial_schedstat":initial,"status":"incomplete"});
                let result=(|| -> io::Result<()> {
                    let before=owned_stat(&mut state)?;
                    if before.0!=parent || before.1!=start { return Err(io::Error::other("owned child identity changed")); }
                    if cancelled.load(Ordering::Acquire) { return Err(io::Error::other("cancelled before schedstat")); }
                    let current=owned_sched(&mut sched)?;
                    let after=owned_stat(&mut state)?;
                    if after.0!=parent || after.1!=start { return Err(io::Error::other("owned child identity changed after read")); }
                    record["state_before"]=before.2.to_string().into(); record["state_after"]=after.2.to_string().into();
                    record["start_ticks"]=start.into(); record["user_ticks"]=after.3.into(); record["system_ticks"]=after.4.into();
                    record["schedstat"]=serde_json::json!(current); Ok(())
                })();
                match result { Ok(())=>record["status"]="observed".into(), Err(error)=>record["error"]=error.to_string().into() }
                record["collection_end_ns"]=Memory::now(1).into();
                if !cancelled.load(Ordering::Acquire) { let _=sender.send(record); }
            }
        });
        let Ok(owner) = owner else {
            return (None, false);
        };
        let available = registration
            .recv_timeout(std::time::Duration::from_millis(5))
            .unwrap_or(false);
        (Some(Self { requests, owner }), available)
    }
}
pub struct Memory {
    sdk_export:
        std::sync::Mutex<Option<Box<dyn Fn(&std::path::Path) -> io::Result<()> + Send + Sync>>>,
    probe: std::sync::Mutex<Option<OwnProbe>>,
    probe_records: std::sync::Mutex<Vec<serde_json::Value>>,
    executable: std::sync::Mutex<Option<File>>,
    harness: std::sync::Mutex<Option<File>>,
    worker_identity: std::sync::Mutex<Option<[u64; 7]>>,
    harness_identity: std::sync::Mutex<Option<[u64; 7]>>,
    leases: std::sync::Mutex<Vec<std::sync::Arc<dyn Send + Sync>>>,
    source: std::sync::Mutex<Vec<u8>>,
    contexts: std::sync::Mutex<Vec<(u64, Vec<u8>)>>,
    address: NonNull<AtomicU64>,
    _file: File,
}
// All mapped reads/writes use initialized aligned atomics. The mapping has fixed size
// and cannot unmap while an Arc producer/reader exists. No borrowed pointers escape.
unsafe impl Send for Memory {}
unsafe impl Sync for Memory {}
impl Memory {
    fn map(file: File) -> io::Result<Self> {
        if file.metadata()?.len() != BYTES as u64 {
            return Err(io::Error::other("phase mapping size"));
        }
        if LIVE_MAPPINGS
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 8).then_some(n + 1)
            })
            .is_err()
        {
            return Err(io::Error::other("phase active mapping limit8"));
        }
        let p = unsafe { mmap(std::ptr::null_mut(), BYTES, 3, 1, file.as_raw_fd(), 0) };
        if p as isize == -1 {
            LIVE_MAPPINGS.fetch_sub(1, Ordering::AcqRel);
            return Err(io::Error::last_os_error());
        }
        let Some(address) = NonNull::new(p.cast()) else {
            unsafe {
                munmap(p, BYTES);
            }
            LIVE_MAPPINGS.fetch_sub(1, Ordering::AcqRel);
            return Err(io::Error::other("null phase mapping"));
        };
        Ok(Self {
            sdk_export: std::sync::Mutex::new(None),
            probe: std::sync::Mutex::new(None),
            probe_records: std::sync::Mutex::new(Vec::new()),
            executable: std::sync::Mutex::new(None),
            harness: std::sync::Mutex::new(None),
            worker_identity: std::sync::Mutex::new(None),
            harness_identity: std::sync::Mutex::new(None),
            leases: std::sync::Mutex::new(Vec::new()),
            source: std::sync::Mutex::new(Vec::new()),
            contexts: std::sync::Mutex::new(Vec::new()),
            address,
            _file: file,
        })
    }
    pub fn create(nonce: u64) -> io::Result<Self> {
        let fd = unsafe { memfd_create(c"module-engine-phase".as_ptr(), 3) }; // CLOEXEC remains set in parent.
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(BYTES as u64)?;
        if unsafe { fcntl(fd, 1033, 7) } < 0 {
            return Err(io::Error::last_os_error());
        } // seal/shrink/grow; writes remain allowed.
        let memory = Self::map(file)?;
        // Exclusive initialization before spawn or Arc publication; never reinitialize slots.
        for i in 0..WORDS {
            unsafe {
                memory.address.as_ptr().add(i).write(AtomicU64::new(0));
            }
        }
        memory.word(1).store(nonce, Ordering::Relaxed);
        memory
            .word(2)
            .store(std::process::id() as u64, Ordering::Relaxed);
        memory.word(6).store(1, Ordering::Release);
        memory.word(0).store(MAGIC, Ordering::Release);
        Ok(memory)
    }
    /// Caller owns a duplicate descriptor belonging to this exact child and nonce.
    pub fn attach(file: File, nonce: u64) -> io::Result<Self> {
        let seals = unsafe { fcntl(file.as_raw_fd(), 1034) };
        if seals < 0 || seals & 7 != 7 {
            return Err(io::Error::other("unsealed phase mapping"));
        }
        if unsafe { fcntl(file.as_raw_fd(), 2, 1) } < 0 {
            return Err(io::Error::last_os_error());
        } // child descriptor CLOEXEC again.
        let memory = Self::map(file)?;
        if memory.word(0).load(Ordering::Acquire) != MAGIC
            || memory.word(1).load(Ordering::Acquire) != nonce
        {
            return Err(io::Error::other("phase identity mismatch"));
        }
        if memory.word(7).load(Ordering::Acquire) != 0 {
            use std::os::unix::fs::MetadataExt;
            // Only this child's actually executed immutable file; no link path is exported.
            let executed = File::open("/proc/self/exe")?.metadata()?;
            memory.word(10).store(executed.dev(), Ordering::Release);
            memory.word(11).store(executed.ino(), Ordering::Release);
            memory.word(12).store(executed.len(), Ordering::Release);
            if [executed.dev(), executed.ino(), executed.len()]
                != [
                    memory.word(7).load(Ordering::Acquire),
                    memory.word(8).load(Ordering::Acquire),
                    memory.word(9).load(Ordering::Acquire),
                ]
            {
                return Err(io::Error::other("owned executable identity mismatch"));
            }
            memory.word(13).store(1, Ordering::Release);
        }
        Ok(memory)
    }
    pub fn recording(&self, enabled: bool) {
        self.word(6).store(enabled as u64, Ordering::Release);
    }
    pub fn keep_executable(&self, path: &std::path::Path) -> io::Result<()> {
        let harness = File::open(std::env::current_exe()?)?;
        *self
            .harness_identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(file_identity(&harness.metadata()?));
        *self
            .harness
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(harness);
        let file = File::open(path)?;
        let meta = file.metadata()?;
        *self
            .worker_identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(file_identity(&meta));
        {
            use std::os::unix::fs::MetadataExt;
            self.word(7).store(meta.dev(), Ordering::Release);
            self.word(8).store(meta.ino(), Ordering::Release);
            self.word(9).store(meta.len(), Ordering::Release);
        }
        if !meta.is_file() || meta.len() > 512 * 1024 * 1024 {
            return Err(io::Error::other("invalid owned worker executable"));
        }
        *self
            .executable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(file);
        Ok(())
    }

    pub fn keep_sdk_export(
        &self,
        export: Box<dyn Fn(&std::path::Path) -> io::Result<()> + Send + Sync>,
    ) {
        *self
            .sdk_export
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(export);
    }
    pub fn start_probe(&self, child: u32) {
        let (probe, ready) = OwnProbe::start(child);
        *self
            .probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = probe;
        self.probe_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(
                serde_json::json!({"registration":ready,"child":child,"observed_ns":Self::now(1)}),
            );
    }
    pub fn observe_timeout(&self, request: u64, terminal: std::time::Instant, frozen_ns: u64) {
        let mut record = serde_json::json!({"request":request,"terminal_ns":frozen_ns,"status":"collector_unavailable"});
        let mut probe = self
            .probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(probe) = probe.as_mut() {
            if std::time::Duration::from_millis(5)
                .checked_sub(terminal.elapsed())
                .is_some()
            {
                let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                if probe.requests.try_send((sender, cancelled.clone())).is_ok() {
                    record["status"] = "collector_wait_expired".into();
                    // Channel allocation/enqueue consume the SAME budget, never an extra5ms.
                    if let Some(remaining) =
                        std::time::Duration::from_millis(5).checked_sub(terminal.elapsed())
                    {
                        if let Ok(value) = receiver.recv_timeout(remaining) {
                            record["snapshot"] = value;
                            record["status"] = "received".into();
                        }
                    } else {
                        record["status"] = "budget_expired_after_enqueue".into();
                    }
                }
                cancelled.store(true, Ordering::Release);
            } else {
                record["status"] = "budget_expired_before_request".into();
            }
        }
        record["parent_wait_finished_ns"] = Self::now(1).into();
        record["parent_since_terminal_ns"] =
            (terminal.elapsed().as_nanos().min(u64::MAX as u128) as u64).into();
        // If descheduled, even bounded recv can return late. Keep this fact, never call it a5ms hardwall.
        self.probe_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }
    pub fn finish_probe(&self) {
        if let Some(probe) = self
            .probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            drop(probe.requests);
            drain(probe.owner);
        }
    }
    pub fn keep_leases(&self, leases: Vec<std::sync::Arc<dyn Send + Sync>>) {
        *self
            .leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = leases;
    }
    pub fn keep_source(&self, source: &[u8]) {
        *self
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = source.to_vec();
    }
    pub fn wants_request(&self, key: u64) -> bool {
        let q = self
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        q.len() < 8 && !q.iter().any(|(stored, _)| *stored == key)
    }
    pub fn keep_request(&self, key: u64, context: Vec<u8>) {
        let mut q = self
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if q.len() < 8 && !q.iter().any(|(stored, _)| *stored == key) {
            q.push((key, context));
        }
    }
    pub fn descriptor(&self) -> i32 {
        self._file.as_raw_fd()
    }
    fn word(&self, i: usize) -> &AtomicU64 {
        assert!(i < WORDS);
        unsafe { &*self.address.as_ptr().add(i) }
    }
    pub fn timestamp(&self) -> u64 {
        Self::now(1)
    }
    fn now(clock: i32) -> u64 {
        let mut t = Timespec { sec: 0, nsec: 0 };
        if unsafe { clock_gettime(clock, &mut t) } != 0 {
            return 0;
        }
        (t.sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(t.nsec as u64)
    }
    pub fn request(&self) -> u64 {
        self.word(5).load(Ordering::Acquire)
    }
    pub fn begin(&self, request: u64) {
        self.word(5).store(request, Ordering::Release);
        self.event(1, request);
    }
    pub fn event(&self, phase: u64, request: u64) {
        if self.word(6).load(Ordering::Acquire) == 0 {
            return;
        }
        // Reservation is atomic across host writer/reader and child. No slot reuse.
        let slot = self.word(3).fetch_add(1, Ordering::Relaxed) as usize;
        if slot >= CAPACITY {
            self.word(4).store(1, Ordering::Release);
            return;
        }
        let base = HEADER + slot * STRIDE;
        for (offset, value) in [
            (1, phase),
            (2, request),
            (3, Self::now(1)),
            (4, Self::now(3)),
            (5, std::process::id() as u64),
            (6, unsafe { gettid() } as u64),
        ] {
            self.word(base + offset).store(value, Ordering::Relaxed);
        }
        self.word(base).store(slot as u64 + 1, Ordering::Release);
    }
    /// Read only after frozen exchange outcome; incomplete slots remain explicit None.
    pub fn snapshot(&self) -> (bool, Vec<Option<[u64; 6]>>) {
        let count = self.word(3).load(Ordering::Acquire).min(CAPACITY as u64) as usize;
        let rows = (0..count)
            .map(|slot| {
                let base = HEADER + slot * STRIDE;
                if self.word(base).load(Ordering::Acquire) != slot as u64 + 1 {
                    return None;
                }
                Some(std::array::from_fn(|i| {
                    self.word(base + i + 1).load(Ordering::Relaxed)
                }))
            })
            .collect();
        (self.word(4).load(Ordering::Acquire) != 0, rows)
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe {
            munmap(self.address.as_ptr().cast(), BYTES);
            LIVE_MAPPINGS.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Configure only the intended exec child. The parent's descriptor remains CLOEXEC.
pub fn install(command: &mut std::process::Command, memory: std::sync::Arc<Memory>, nonce: u64) {
    use std::os::unix::process::CommandExt;
    let source = memory.descriptor();
    command
        .env("MODULE_ENGINE_PHASE_FD", source.to_string())
        .env("MODULE_ENGINE_PHASE_NONCE", nonce.to_string());
    unsafe {
        command.pre_exec(move || {
            // Only async-signal-safe syscalls here; captured Arc prevents unmap/close.
            let _keep_alive = &memory;
            // This descriptor is exclusively owned and CLOEXEC in the parent; no dup target.
            if fcntl(source, 2, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}
/// Worker-side setup, once before packet processing. Never maps arbitrary paths.
pub fn child_memory() -> Option<&'static Memory> {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let enabled = *ENABLED.get_or_init(|| {
        // Inherited MODE alone must not instrument unrelated original-prefix workers.
        std::env::var_os("MODULE_ENGINE_PHASE_FD").is_some()
            && std::env::var_os("MODULE_ENGINE_PHASE_NONCE").is_some()
    });
    static MAPPING: std::sync::OnceLock<Option<Memory>> = std::sync::OnceLock::new();
    let memory = MAPPING
        .get_or_init(|| {
            if !enabled {
                return None;
            }
            let fd = std::env::var("MODULE_ENGINE_PHASE_FD")
                .ok()?
                .parse::<i32>()
                .ok()?;
            if fd < 3 {
                return None;
            }
            let nonce = std::env::var("MODULE_ENGINE_PHASE_NONCE")
                .ok()?
                .parse::<u64>()
                .ok()?;
            let file = unsafe { File::from_raw_fd(fd) };
            Some(Memory::attach(file, nonce).unwrap_or_else(|_| panic!("PHASE_ATTACH_FAILED")))
        })
        .as_ref();
    if enabled && memory.is_none() {
        panic!("PHASE_ATTACH_FAILED");
    }
    memory
}

pub fn heartbeat(
    memory: std::sync::Arc<Memory>,
) -> Option<(
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
)> {
    if std::env::var("MODULE_ENGINE_PHASE_HEARTBEAT")
        .ok()
        .as_deref()
        != Some("1")
    {
        return None;
    }
    let live = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let running = live.clone();
    let thread = std::thread::spawn(move || {
        memory.event(91, 0);
        while running.load(Ordering::Acquire) {
            let before = Memory::now(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
            if Memory::now(1).saturating_sub(before) > 10_000_000 {
                memory.event(90, before);
            }
        }
        memory.event(92, 0);
    });
    Some((live, thread))
}
type Saved = (
    u32,
    u64,
    u64,
    bool,
    Vec<Option<[u64; 6]>>,
    std::sync::Arc<Memory>,
);
fn saved() -> &'static std::sync::Mutex<Vec<Saved>> {
    static S: std::sync::OnceLock<std::sync::Mutex<Vec<Saved>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}
static RETENTION_OVERFLOW: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub fn retain(child: u32, memory: &std::sync::Arc<Memory>) {
    let mut saved = saved()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if saved.len() >= 8 {
        RETENTION_OVERFLOW.store(true, Ordering::Release);
        return;
    }
    let (overflow, rows) = memory.snapshot();
    saved.push((
        child,
        memory.word(1).load(Ordering::Acquire),
        memory.word(2).load(Ordering::Acquire),
        overflow,
        rows,
        memory.clone(),
    ));
}
fn issues() -> &'static std::sync::Mutex<Vec<&'static str>> {
    static I: std::sync::OnceLock<std::sync::Mutex<Vec<&'static str>>> = std::sync::OnceLock::new();
    I.get_or_init(Default::default)
}
pub fn issue(message: &'static str) {
    let mut q = issues()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if q.len() < 128 {
        q.push(message);
    }
}
pub fn drain(owner: std::thread::JoinHandle<()>) {
    let start = std::time::Instant::now();
    while !owner.is_finished() && start.elapsed() < std::time::Duration::from_millis(10) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if start.elapsed() > std::time::Duration::from_millis(10) {
        issue("producer wait observed overrun10ms");
    }
    if owner.is_finished() {
        if owner.join().is_err() {
            issue("producer panicked");
        }
    } else {
        issue("producer drain exceeded10ms; detached Arc retained");
    }
}
static CASE_END: AtomicU64 = AtomicU64::new(0);
static QUIESCENCE_END: AtomicU64 = AtomicU64::new(0);
static UNWINDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn finish_case(barrier: fn() -> Result<(), String>) {
    CASE_END.store(Memory::now(1), Ordering::Release);
    UNWINDING.store(std::thread::panicking(), Ordering::Release);
    for _ in 0..2 {
        match std::panic::catch_unwind(barrier) {
            Ok(Ok(())) => {}
            Ok(Err(_)) => issue("owner barrier error"),
            Err(_) => issue("owner barrier panic"),
        }
    }
    QUIESCENCE_END.store(Memory::now(1), Ordering::Release);
    flush();
}
fn file_identity(m: &std::fs::Metadata) -> [u64; 7] {
    use std::os::unix::fs::MetadataExt;
    [
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime() as u64,
        m.mtime_nsec() as u64,
        m.ctime() as u64,
        m.ctime_nsec() as u64,
    ]
}
fn export_owned(
    root: &std::path::Path,
    name: String,
    file: Option<&mut File>,
    initial: Option<[u64; 7]>,
) -> bool {
    use std::io::{Read, Seek};
    use std::os::unix::fs::MetadataExt;
    let receipt = root.join(format!("{name}.receipt.json"));
    let mut record = serde_json::json!({"file":name,"complete":false,"copy_started_ns":Memory::now(1),"verified_byte_equal":false});
    let _ = std::fs::write(&receipt, record.to_string());
    let result = (|| -> io::Result<u64> {
        let source = file.ok_or_else(|| io::Error::other("owned file unavailable"))?;
        let before = source.metadata()?;
        record["identity_before"] = serde_json::json!(file_identity(&before));
        record["identity_before_spawn"] = serde_json::json!(initial);
        if initial != Some(file_identity(&before)) {
            return Err(io::Error::other(
                "owned executable changed since pre-spawn binding",
            ));
        }
        source.rewind()?;
        let path = root.join(&name);
        let mut target = File::create(&path)?;
        let bytes = std::io::copy(&mut *source, &mut target)?;
        drop(target);
        if bytes != before.len() {
            return Err(io::Error::other("owned copy length changed"));
        }
        source.rewind()?;
        let mut copied = File::open(path)?;
        let mut left = [0u8; 65536];
        let mut right = [0u8; 65536];
        let mut remaining = bytes;
        while remaining > 0 {
            let n = remaining.min(65536) as usize;
            source.read_exact(&mut left[..n])?;
            copied.read_exact(&mut right[..n])?;
            if left[..n] != right[..n] {
                return Err(io::Error::other("owned copy bytes differ"));
            }
            remaining -= n as u64;
        }
        let after = source.metadata()?;
        record["identity_after"] = serde_json::json!(file_identity(&after));
        if file_identity(&before) != file_identity(&after) {
            return Err(io::Error::other(
                "owned file changed during deferred export",
            ));
        }
        Ok(bytes)
    })();
    record["copy_finished_ns"] = Memory::now(1).into();
    match result {
        Ok(bytes) => {
            record["complete"] = true.into();
            record["verified_byte_equal"] = true.into();
            record["bytes"] = bytes.into();
        }
        Err(error) => record["error"] = error.to_string().into(),
    }
    let complete = record["complete"] == true;
    if std::fs::write(receipt, record.to_string()).is_err() {
        eprintln!("PHASE_COPY_RECEIPT_FAILED");
        return false;
    }
    complete
}
pub fn flush() {
    let Some(root) = std::env::var_os("MODULE_ENGINE_PHASE_OUTPUT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let mut saved = saved()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Include incomplete setup/late-drop records before writing the small frozen receipt.
    let pending = std::mem::take(
        &mut *pending()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for keeper in pending {
        let nonce = keeper.word(1).load(Ordering::Acquire);
        if !saved.iter().any(|row| row.1 == nonce) {
            let (overflow, rows) = keeper.snapshot();
            saved.push((
                keeper.word(15).load(Ordering::Acquire) as u32,
                nonce,
                keeper.word(2).load(Ordering::Acquire),
                overflow,
                rows,
                keeper,
            ));
            issue("early setup or producer teardown incomplete; primary records rescued");
        }
    }

    let mut output = String::from(
        "{\"schema\":1,\"columns\":[\"phase\",\"request_or_heartbeat_start\",\"monotonic_ns\",\"thread_cpu_ns\",\"pid\",\"tid\"],\"workers\":[",
    );
    for (i, (child, nonce, host, overflow, rows, _keeper)) in saved.iter().enumerate() {
        if i > 0 {
            output.push(',');
        }
        output.push_str(&format!(
            "{{\"child\":{child},\"nonce\":{nonce},\"host\":{host},\"overflow\":{overflow},\"exec_expected\":{:?},\"exec_actual\":{:?},\"exec_attested\":{},\"rows\":[", [ _keeper.word(7).load(Ordering::Acquire),_keeper.word(8).load(Ordering::Acquire),_keeper.word(9).load(Ordering::Acquire)],[_keeper.word(10).load(Ordering::Acquire),_keeper.word(11).load(Ordering::Acquire),_keeper.word(12).load(Ordering::Acquire)],_keeper.word(13).load(Ordering::Acquire)==1
        ));
        for (j, row) in rows.iter().enumerate() {
            if j > 0 {
                output.push(',');
            }
            if let Some(row) = row {
                output.push_str(&format!("{:?}", row));
            } else {
                output.push_str("null");
            }
        }
        output.push_str("],\"postlimit\":");
        output.push_str(
            &serde_json::to_string(
                &*_keeper
                    .probe_records
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .unwrap_or_else(|_| "null".into()),
        );
        output.push('}');
    }
    let status = issues()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    output.push_str(&format!(
        "],\"retention_overflow\":{},\"quiescence_ok\":{},\"issues\":{:?},\"case_end_ns\":{},\"quiescence_end_ns\":{},\"unwinding\":{}}}",
        RETENTION_OVERFLOW.load(Ordering::Acquire),
        status.is_empty(),
        *status,CASE_END.load(Ordering::Acquire),QUIESCENCE_END.load(Ordering::Acquire),UNWINDING.load(Ordering::Acquire)
    ));
    let written = std::fs::create_dir_all(&root).and_then(|_| {
        std::fs::write(
            root.join(format!("phase-{}.json", std::process::id())),
            output,
        )
    });
    if written.is_err() {
        eprintln!("PHASE_EXPORT_FAILED");
        return;
    }
    // The natural series stops at case failure; this is rescue export, never timing data.
    for (child, nonce, _, _, _, keeper) in saved.iter() {
        let expected = root.join(format!("inventory-{child}-{nonce}.json"));
        let context_keys: Vec<_> = keeper
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(key, _)| *key)
            .collect();
        let record = serde_json::json!({"child":child,"nonce":nonce,"complete":false,"source":format!("source-{child}-{nonce}.json"),"worker":format!("worker-{child}-{nonce}.bin"),"harness":format!("harness-{}.bin",std::process::id()),"sdk":format!("sdk-{child}-{nonce}.json"),"contexts":context_keys});
        if std::fs::write(expected, record.to_string()).is_err() {
            eprintln!("PHASE_INVENTORY_EXPORT_FAILED");
            return;
        }
        // Publish all small primary evidence before any deferred EXE copy can fail.
        let source = keeper
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if std::fs::write(root.join(format!("source-{child}-{nonce}.json")), &*source).is_err() {
            eprintln!("PHASE_SOURCE_EXPORT_FAILED");
            return;
        }
        drop(source);
        for (key, bytes) in keeper
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            if std::fs::write(
                root.join(format!("context-{child}-{nonce}-{key}.json")),
                bytes,
            )
            .is_err()
            {
                eprintln!("PHASE_CONTEXT_EXPORT_FAILED");
                return;
            }
        }
    }
    let mut harness_exported = false;
    let mut all_exports_ok = true;
    for (child, nonce, _, _, _, keeper) in saved.iter() {
        if !harness_exported {
            let mut harness = keeper
                .harness
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !export_owned(
                &root,
                format!("harness-{}.bin", std::process::id()),
                harness.as_mut(),
                *keeper
                    .harness_identity
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ) {
                all_exports_ok = false;
                eprintln!("PHASE_HARNESS_EXPORT_FAILED");
            }
            harness_exported = true;
        }
        if std::fs::write(
            root.join(format!("postlimit-{child}-{nonce}.json")),
            serde_json::to_vec(
                &*keeper
                    .probe_records
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
            .unwrap_or_default(),
        )
        .is_err()
        {
            eprintln!("PHASE_POSTLIMIT_EXPORT_FAILED");
            return;
        }
        if std::fs::write(
            root.join(format!("source-{child}-{nonce}.json")),
            &*keeper
                .source
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
        .is_err()
        {
            eprintln!("PHASE_SOURCE_EXPORT_FAILED");
            return;
        }
        for (request, context) in keeper
            .contexts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            if std::fs::write(
                root.join(format!("context-{child}-{nonce}-{request}.json")),
                context,
            )
            .is_err()
            {
                eprintln!("PHASE_CONTEXT_EXPORT_FAILED");
                return;
            }
        }
        let mut file = keeper
            .executable
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sdk_path = root.join(format!("sdk-{child}-{nonce}.json"));
        let sdk_export = keeper
            .sdk_export
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sdk_ok = match sdk_export.as_ref() {
            Some(export) => export(&sdk_path).is_ok(),
            None => false,
        };
        if !sdk_ok {
            all_exports_ok = false;
            eprintln!("PHASE_SDK_EXPORT_FAILED");
        }
        if !export_owned(
            &root,
            format!("worker-{child}-{nonce}.bin"),
            file.as_mut(),
            *keeper
                .worker_identity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        ) {
            all_exports_ok = false;
            eprintln!("PHASE_WORKER_EXPORT_FAILED");
        }
    }
    if all_exports_ok {
        for (child, nonce, _, _, _, _) in saved.iter() {
            let path = root.join(format!("inventory-{child}-{nonce}.json"));
            let result = (|| -> io::Result<()> {
                let mut value: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&path)?).map_err(io::Error::other)?;
                value["complete"] = true.into();
                std::fs::write(&path, value.to_string())
            })();
            if result.is_err() {
                eprintln!("PHASE_INVENTORY_COMMIT_FAILED");
                return;
            }
        }
        saved.clear();
    } // Failed exports keep exact files and artifact leases until process exit.
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn atomic_memory_preserves_partial_overflow_and_identity() {
        let memory = std::sync::Arc::new(Memory::create(91).unwrap());
        assert!(Memory::attach(memory._file.try_clone().unwrap(), 92).is_err());
        let other = Memory::attach(memory._file.try_clone().unwrap(), 91).unwrap();
        memory.begin(7);
        other.event(30, 7);
        assert_eq!(memory.snapshot().1.len(), 2);
        // An unpublished reservation is not read as initialized/completed evidence.
        memory.word(3).fetch_add(1, Ordering::Relaxed);
        assert!(memory.snapshot().1[2].is_none());
        for _ in 0..CAPACITY {
            memory.event(8, 7);
        }
        assert!(memory.snapshot().0);
    }
    #[test]
    #[ignore = "explicit owned child method control"]
    fn child_echo() {
        let memory = child_memory().expect("owned descriptor mapping");
        memory.event(30, 1);
        std::thread::sleep(std::time::Duration::from_millis(
            std::env::var("MODULE_ENGINE_PHASE_CONTROL_DELAY")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(80),
        ));
        memory.event(31, 1);
    }
    #[test]
    #[ignore = "explicit owned spawn/kill/late producer controls"]
    fn failure_and_kill_controls() {
        let memory = std::sync::Arc::new(Memory::create(321).unwrap());
        let mut invalid =
            std::process::Command::new("/module-engine-intentionally-missing-phase-executable");
        install(&mut invalid, memory.clone(), 321);
        assert!(invalid.spawn().is_err());
        drop(invalid);
        assert_eq!(std::sync::Arc::strong_count(&memory), 1);
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "phase_memory::tests::child_echo",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("MODULE_ENGINE_PHASE_MODE", "memory")
            .env("MODULE_ENGINE_PHASE_CONTROL_DELAY", "240");
        install(&mut command, memory.clone(), 321);
        let mut child = command.spawn().unwrap();
        drop(command);
        let start = std::time::Instant::now();
        while !memory.snapshot().1.iter().flatten().any(|r| r[0] == 30) {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
        child.kill().unwrap();
        child.wait().unwrap();
        let snapshot = memory.snapshot();
        assert!(!snapshot.0);
        assert_eq!(
            snapshot.1.iter().flatten().filter(|r| r[0] == 30).count(),
            1
        );
        assert!(!snapshot.1.iter().flatten().any(|r| r[0] == 31));
        let weak = std::sync::Arc::downgrade(&memory);
        let copy = memory.clone();
        let owner = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            copy.event(99, 0);
        });
        let before = std::time::Instant::now();
        drain(owner);
        eprintln!("PHASE_DRAIN_WALL_NS={}", before.elapsed().as_nanos());
        drop(memory);
        assert!(weak.upgrade().is_some());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(weak.upgrade().is_none());
    }
    #[test]
    #[ignore = "explicit Linux diagnostic preflight, not natural acceptance"]
    fn observation_smoke_and_overhead() {
        let memory = std::sync::Arc::new(Memory::create(123).unwrap());
        let executable = std::env::current_exe().unwrap();
        let mut command = std::process::Command::new(executable);
        command
            .args([
                "phase_memory::tests::child_echo",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("MODULE_ENGINE_PHASE_MODE", "memory");
        install(&mut command, memory.clone(), 123);
        let result = command.status().unwrap();
        assert!(result.success());
        let rows = memory.snapshot();
        assert!(!rows.0);
        let published: Vec<_> = rows.1.into_iter().flatten().collect();
        assert_eq!(published.len(), 2);
        assert_eq!(published[0][0], 30);
        assert_eq!(published[1][0], 31);
        assert!(published[1][2] - published[0][2] >= 80_000_000);
        // No descriptor inheritance in an unrelated child started from the same parent.
        assert!(
            std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    &format!("test ! -e /proc/self/fd/{}", memory.descriptor())
                ])
                .status()
                .unwrap()
                .success()
        );
        for enabled in [false, true] {
            let probe = Memory::create(10).unwrap();
            let start = std::time::Instant::now();
            for _ in 0..512 {
                if enabled {
                    probe.event(100, 0)
                } else {
                    std::hint::black_box(());
                }
            }
            eprintln!(
                "PHASE_OVERHEAD enabled={enabled} iterations=512 elapsed_ns={}",
                start.elapsed().as_nanos()
            );
        }
    }
}

/// Cache before the exchange; never inspect argv/environment from a phase hook.
pub fn capture_case() -> bool {
    static ACTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ACTIVE.get_or_init(|| {
        std::env::var("MODULE_ENGINE_PHASE_CAPTURE").ok().as_deref() == Some("1")
            && std::env::var("MODULE_ENGINE_PHASE_CASE_FILTER")
                .ok()
                .is_some_and(|filter| {
                    std::env::args().any(|arg| filter.split(',').any(|case| case == arg))
                })
    })
}

fn pending() -> &'static std::sync::Mutex<Vec<std::sync::Arc<Memory>>> {
    static P: std::sync::OnceLock<std::sync::Mutex<Vec<std::sync::Arc<Memory>>>> =
        std::sync::OnceLock::new();
    P.get_or_init(Default::default)
}
pub fn register(memory: std::sync::Arc<Memory>) {
    pending()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(memory);
}
pub fn spawned(memory: &Memory, pid: u32) {
    memory.word(15).store(pid as u64, Ordering::Release);
}
