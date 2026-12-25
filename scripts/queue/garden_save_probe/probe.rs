//! Disposable save-cost observer. Never compiled by ordinary packages.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, fs::{File, OpenOptions}, io::{Read, Write}, path::{Component, Path, PathBuf}, sync::OnceLock, time::Instant};
const MAX_ROWS: usize = 65536;
const MAX_CONTEXTS: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;
struct Config {
    memory: bool, trace: bool, output: PathBuf, root: PathBuf,
    job: String, launch: String, case: String, results: PathBuf, artifact: PathBuf,
    allowed: Vec<PathBuf>, _pins: Vec<File>,
}
fn env(name: &str) -> String { std::env::var(name).unwrap_or_else(|_| panic!("Missing {name}")) }
fn token(s: &str) -> bool { !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) }
fn clean(path: &Path) {
    let text = path.to_string_lossy().to_ascii_lowercase();
    assert!(path.is_absolute() && (text.starts_with("e:\\") || text.starts_with("e:/")), "Only E absolute paths allowed");
    assert!(!path.components().any(|p| matches!(p, Component::ParentDir | Component::CurDir)), "Unsafe component");
    assert!(!text.split(['/', '\\']).any(|p| p == "." || p == ".."), "Path aliases rejected");
}
fn no_link(meta: &std::fs::Metadata) {
    assert!(!meta.file_type().is_symlink(), "Symbolic link rejected");
    #[cfg(windows)] { use std::os::windows::fs::MetadataExt; assert_eq!(meta.file_attributes() & 0x400, 0, "Reparse point rejected"); }
}
fn pinned(path: &Path, directory: bool) -> File {
    let mut options = OpenOptions::new(); options.read(true);
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000 | if directory { 0x02000000 } else { 0 });
        // Publishing a child requires write sharing on its parent. Keep
        // DELETE unshared on every handle and immutable files read-only.
        options.share_mode(if directory { 1 | 2 } else { 1 });
    }
    let file = options.open(path).expect("Cannot pin owned path");
    let meta = file.metadata().unwrap(); no_link(&meta);
    assert_eq!(meta.is_dir(), directory, "Unexpected path type"); file
}
fn pin_chain(path: &Path, private: &Path, pins: &mut Vec<File>) {
    clean(path);
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if part.starts_with(private) { pins.push(pinned(part, true)); }
        else { let meta = std::fs::symlink_metadata(part).unwrap(); no_link(&meta); assert!(meta.is_dir()); }
    }
    let actual = std::fs::canonicalize(path).unwrap();
    let plain = actual.to_string_lossy().trim_start_matches("\\\\?\\").to_owned();
    assert_eq!(plain.to_ascii_lowercase().replace('/', "\\"), path.to_string_lossy().to_ascii_lowercase().replace('/', "\\"), "Physical path mismatch");
}
fn pin_descendants(path: &Path, pins: &mut Vec<File>) {
    for entry in std::fs::read_dir(path).unwrap() {
        let entry = entry.unwrap(); let meta = std::fs::symlink_metadata(entry.path()).unwrap(); no_link(&meta);
        if meta.is_dir() { pins.push(pinned(&entry.path(), true)); pin_descendants(&entry.path(), pins); }
        else { assert!(meta.is_file(), "Unexpected profile object"); }
    }
}
fn read_pinned(path: &Path, pins: &mut Vec<File>) -> Vec<u8> {
    let mut file = pinned(path, false); let mut bytes = Vec::new(); file.read_to_end(&mut bytes).unwrap(); pins.push(file); bytes
}
fn bound_path(value: &Value, field: &str, expected: &Path) { assert_eq!(Path::new(value[field].as_str().expect("Missing launch path")), expected, "Launch path mismatch: {field}"); }
fn config() -> &'static Config {
    static C: OnceLock<Config> = OnceLock::new();
    C.get_or_init(|| {
        let mode = env("ME_GARDEN_SAVE_MODE"); let observation = env("ME_GARDEN_SAVE_TRACE");
        assert!(mode == "disk" || mode == "memory"); assert!(observation == "0" || observation == "1");
        let job = env("ME_GARDEN_SAVE_JOB_ID"); assert!(!job.is_empty() && job.bytes().all(|b| b.is_ascii_digit()));
        let launch = env("ME_GARDEN_SAVE_LAUNCH_ID"); let case = env("ME_GARDEN_SAVE_CASE");
        assert!(launch.len() >= 16 && token(&launch) && token(&case));
        let results = PathBuf::from(env("ME_GARDEN_SAVE_RESULTS"));
        assert_eq!(results, Path::new("E:/ModuleEngine-queue/results").join(&job), "Results must belong to numeric job");
        let artifact = PathBuf::from(env("ME_GARDEN_SAVE_ARTIFACT_ROOT"));
        assert_eq!(artifact.parent(), Some(results.join("artifacts").as_path()));
        assert!(token(artifact.file_name().unwrap().to_str().unwrap()));
        let case_root = artifact.join(&case);
        let root = PathBuf::from(env("ME_GARDEN_SAVE_ROOT")); let output = PathBuf::from(env("ME_GARDEN_SAVE_OUTPUT"));
        assert_eq!(root, case_root.join("state")); assert_eq!(output, case_root.join("save-trace.json"));
        let mut pins = Vec::new(); pin_chain(&root, &case_root, &mut pins); pin_descendants(&root, &mut pins);
        assert!(std::fs::symlink_metadata(&output).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound), "Output exists/unverifiable");
        assert_eq!(read_pinned(&root.join(".garden-save-profile"), &mut pins), b"diagnostic-only\n");
        let ticket: Value = serde_json::from_slice(&read_pinned(&case_root.join("launch.json"), &mut pins)).unwrap();
        for (field, expected) in [("job_id", job.as_str()), ("launch_id", launch.as_str()), ("case", case.as_str()), ("mode", mode.as_str())] { assert_eq!(ticket[field].as_str(), Some(expected)); }
        assert_eq!(ticket["observation"].as_bool(), Some(observation == "1"));
        for (field, path) in [("result_root", &results), ("artifact_root", &artifact), ("profile_root", &root), ("output", &output)] { bound_path(&ticket, field, path); }
        let mut allowed = Vec::new();
        for (relative, hash) in ticket["profile"].as_object().expect("Pinned profile inventory required") {
            let rel = Path::new(relative);
            assert!(!relative.split(['/', '\\']).any(|p| p.is_empty() || p == "." || p == ".."));
            assert!(!rel.is_absolute() && !rel.components().any(|c| !matches!(c, Component::Normal(_))));
            // The ticket uses slash-delimited inventory keys. Persistence
            // joins the namespace and slot separately, using native separators.
            // Match its exact spelling before pinning; never normalize a caller.
            let path = rel.components().fold(root.clone(), |base, part| base.join(part));
            let raw = std::fs::read(&path).unwrap();
            assert_eq!(hash.as_str(), Some(format!("{:x}", Sha256::digest(&raw)).as_str()), "Initial profile bytes changed");
            if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("slot-") && n.ends_with(".json")) {
                let physical = std::fs::canonicalize(&path).unwrap();
                let plain = physical.to_string_lossy().trim_start_matches("\\\\?\\").to_ascii_lowercase().replace('/', "\\");
                assert_eq!(plain, path.to_string_lossy().to_ascii_lowercase().replace('/', "\\"), "Slot physical identity mismatch");
                assert_eq!(path.parent().unwrap().canonicalize().unwrap().join(path.file_name().unwrap()).as_os_str(),
                           physical.as_os_str(), "Canonical lease mismatch");
                allowed.push(path); allowed.push(physical);
            }
        }
        assert!(!allowed.is_empty(), "A known existing save slot is required");
        let executable = std::env::current_exe().unwrap(); clean(&executable);
        let actual_hash = format!("{:x}", Sha256::digest(read_pinned(&executable, &mut pins)));
        assert_eq!(ticket["diagnostic_exe_sha256"].as_str(), Some(actual_hash.as_str()), "Wrong diagnostic executable");
        let claim = case_root.join(".save-probe-claim");
        let mut claimed = OpenOptions::new().write(true).create_new(true).open(&claim).expect("Launch already claimed");
        write!(claimed, "{launch}\n{}", std::process::id()).unwrap(); pins.push(claimed);
        // Identical positive IO guard before simulation, also in memory mode.
        let probe = root.join(format!(".save-guard-{launch}")); let renamed = root.join(format!(".save-guard-{launch}-published"));
        let mut file = OpenOptions::new().write(true).create_new(true).open(&probe).unwrap();
        file.write_all(b"guard").unwrap(); file.sync_all().unwrap(); drop(file);
        assert!(!renamed.exists());
        std::fs::rename(&probe, &renamed).expect("Cannot publish the guard in the pinned profile");
        #[cfg(windows)]
        {
            let marker_pin = pinned(&renamed, false);
            assert_eq!(OpenOptions::new().write(true).open(&renamed).unwrap_err().raw_os_error(), Some(32));
            drop(marker_pin);
        }
        std::fs::remove_file(&renamed).unwrap();
        #[cfg(windows)]
        {
            // Exercise the same directory pin on a fresh disposable child.
            std::fs::create_dir(&probe).unwrap();
            let directory_pin = pinned(&probe, true);
            assert_eq!(std::fs::rename(&probe, &renamed).unwrap_err().raw_os_error(), Some(32));
            drop(directory_pin);
            std::fs::rename(&probe, &renamed).unwrap();
            std::fs::remove_dir(&renamed).unwrap();
        }
        Config { memory: mode == "memory", trace: observation == "1", output, root, job, launch, case, results, artifact, allowed, _pins: pins }
    })
}
pub fn memory() -> bool { config().memory }
pub struct PathGuard;
pub fn owned_path(path: &Path) -> PathGuard {
    // No path opens, stat calls or diagnostic IO inside a save/step.
    // Both lexical and canonical slot spellings were checked before simulation.
    // Accept those exact strings only; do not generally permit verbatim/UNC paths.
    assert!(config().allowed.iter().any(|p| p.as_os_str() == path.as_os_str()), "Unowned/unprepared save path");
    PathGuard
}
#[derive(Clone, Copy)]
enum Row {
    Span { phase: &'static str, tick: u64, start: u64, end: u64, context: usize },
    Step { before: u64, after: u64, ok: bool }, Publication { tick: u64 },
    Bytes { tick: u64, offset: usize, len: usize, context: usize },
}
#[derive(Clone, Copy)]
struct Context { bytes: [u8; 2048], len: usize }
struct Trace { tick: u64, current: usize, contexts: Vec<Context>, rows: Vec<Row>, bytes: Vec<u8>, overflow: bool }
impl Trace {
    fn new() -> Self {
        let mut contexts = Vec::with_capacity(MAX_CONTEXTS); contexts.push(Context { bytes: [0; 2048], len: 0 });
        Self { tick: 0, current: 0, contexts, rows: Vec::with_capacity(MAX_ROWS), bytes: Vec::with_capacity(MAX_BYTES), overflow: false }
    }
    fn push(&mut self, row: Row) { if self.rows.len() < MAX_ROWS { self.rows.push(row); } else { self.overflow = true; } }
}
thread_local! { static TRACE: RefCell<Trace> = RefCell::new(Trace::new()); }
fn origin() -> Instant { static O: OnceLock<Instant> = OnceLock::new(); *O.get_or_init(Instant::now) }
pub fn context<'a>(tick: u64, events: impl IntoIterator<Item = &'a str>) {
    if !config().trace { return; }
    TRACE.with(|trace| { let mut t = trace.borrow_mut(); t.tick = tick;
        if t.contexts.len() == MAX_CONTEXTS { t.overflow = true; return; }
        let mut c = Context { bytes: [0; 2048], len: 0 };
        for name in events {
            if name.contains('\0') || c.len + name.len() + 1 > c.bytes.len() { t.overflow = true; return; }
            c.bytes[c.len..c.len + name.len()].copy_from_slice(name.as_bytes()); c.len += name.len() + 1;
        }
        t.current = t.contexts.len(); t.contexts.push(c);
    });
}
pub struct Span { phase: &'static str, start: Option<Instant>, end: Option<Instant>, tick: u64 }
impl Span {
    pub fn new(phase: &'static str) -> Self {
        let _ = origin(); let start = config().trace.then(Instant::now); let tick = TRACE.with(|t| t.borrow().tick);
        Self { phase, start, end: None, tick }
    }
    pub fn finish_at(mut self, end: Instant) { self.end = Some(end); }
}
impl Drop for Span {
    fn drop(&mut self) { if let Some(start) = self.start {
        let end = self.end.unwrap_or_else(Instant::now);
        TRACE.with(|t| { let mut t = t.borrow_mut(); let context = t.current;
            t.push(Row::Span { phase: self.phase, tick: self.tick, start: start.saturating_duration_since(origin()).as_nanos() as u64,
                end: end.saturating_duration_since(origin()).as_nanos() as u64, context }); });
    } }
}
pub fn confirmed(before: u64, after: u64, ok: bool) { if config().trace { TRACE.with(|t| t.borrow_mut().push(Row::Step { before, after, ok })); } }
pub fn published() { if config().trace { TRACE.with(|t| { let mut t = t.borrow_mut(); let tick = t.tick; t.push(Row::Publication { tick }); }); } }
pub fn bytes(bytes: &[u8]) { if config().trace { TRACE.with(|t| { let mut t = t.borrow_mut();
    if t.bytes.len() + bytes.len() > MAX_BYTES { t.overflow = true; return; }
    let offset = t.bytes.len(); t.bytes.extend_from_slice(bytes); let (tick, context) = (t.tick, t.current);
    t.push(Row::Bytes { tick, offset, len: bytes.len(), context });
}); } }
fn names(t: &Trace, context: usize) -> Vec<&str> {
    let c = &t.contexts[context]; c.bytes[..c.len].split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| std::str::from_utf8(s).unwrap()).collect()
}
pub struct Flush;
impl Drop for Flush {
    fn drop(&mut self) { let c = config();
        let mut final_pins = Vec::new(); pin_chain(&c.root, &c.artifact.join(&c.case), &mut final_pins);
        TRACE.with(|t| { let t = t.borrow();
        // JSON and event-name allocation happen only after the worker loop exits.
        let rows = t.rows.iter().map(|r| match *r {
            Row::Span { phase, tick, start, end, context } => json!({"kind":"span","phase":phase,"tick":tick,"start_ns":start,"end_ns":end,"events":names(&t,context)}),
            Row::Step { before, after, ok } => json!({"kind":"step","before_tick":before,"tick":after,"ok":ok}),
            Row::Publication { tick } => json!({"kind":"publication","tick":tick}),
            Row::Bytes { tick, offset, len, context } => json!({"kind":"save_bytes","tick":tick,"events":names(&t,context),"bytes":&t.bytes[offset..offset+len]}),
        }).collect::<Vec<_>>();
        let report = json!({"schema":1,"mode":if c.memory {"memory"} else {"disk"},"observation":c.trace,"overflow":t.overflow,"rows":rows,
            "job_id":c.job,"launch_id":c.launch,"pid":std::process::id(),"case":c.case,"result_root":c.results,"artifact_root":c.artifact,"profile_root":c.root,"output":c.output});
        let mut file = OpenOptions::new().write(true).create_new(true).open(&c.output).expect("Fresh trace required");
        file.write_all(&serde_json::to_vec(&report).unwrap()).expect("Diagnostic trace write failed");
    }); }
}
