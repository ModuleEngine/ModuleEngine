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
// At80ms/callback: <=20 events/call + <100 heartbeat gaps/s => <151200 slots.
// 262142 slots leave >1.7x margin; scheduling anomalies remain explicit overflow.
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
pub struct Memory {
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
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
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
        Ok(memory)
    }
    pub fn descriptor(&self) -> i32 {
        self._file.as_raw_fd()
    }
    fn word(&self, i: usize) -> &AtomicU64 {
        assert!(i < WORDS);
        unsafe { &*self.address.as_ptr().add(i) }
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
        std::env::var("MODULE_ENGINE_PHASE_MODE").ok().as_deref() == Some("memory")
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
type Saved = (u32, u64, u64, bool, Vec<Option<[u64; 6]>>);
fn saved() -> &'static std::sync::Mutex<Vec<Saved>> {
    static S: std::sync::OnceLock<std::sync::Mutex<Vec<Saved>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}
static RETENTION_OVERFLOW: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub fn retain(child: u32, memory: &Memory) {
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
pub fn flush() {
    let Some(root) = std::env::var_os("MODULE_ENGINE_PHASE_OUTPUT") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let mut saved = saved()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut output = String::from(
        "{\"schema\":1,\"columns\":[\"phase\",\"request_or_heartbeat_start\",\"monotonic_ns\",\"thread_cpu_ns\",\"pid\",\"tid\"],\"workers\":[",
    );
    for (i, (child, nonce, host, overflow, rows)) in saved.iter().enumerate() {
        if i > 0 {
            output.push(',');
        }
        output.push_str(&format!(
            "{{\"child\":{child},\"nonce\":{nonce},\"host\":{host},\"overflow\":{overflow},\"rows\":["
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
        output.push_str("]}");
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
    if std::fs::create_dir_all(&root)
        .and_then(|_| {
            std::fs::write(
                root.join(format!("phase-{}.json", std::process::id())),
                output,
            )
        })
        .is_err()
    {
        eprintln!("PHASE_EXPORT_FAILED");
    } else {
        saved.clear();
    }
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
