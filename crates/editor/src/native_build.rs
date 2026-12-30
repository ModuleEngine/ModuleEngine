//! Native Player compiler selection and reproducible source-path remapping.
//! This builds a whole native application; it accepts no authored Rust snippets.
use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub(crate) struct NativePlayerTools {
    pub cargo_home: Option<PathBuf>,
    pub cargo_binary: Option<PathBuf>,
    pub rustc_binary: Option<PathBuf>,
    pub rustup_home: Option<PathBuf>,
    pub rustup_toolchain: Option<String>,
}
impl NativePlayerTools {
    pub fn new(project_root: PathBuf, _work_dir: PathBuf) -> Self {
        let tool_root = compiler_tool_root(&project_root);
        let explicit_cargo = env::var_os("CARGO").map(PathBuf::from);
        let explicit_rustc = env::var_os("RUSTC").map(PathBuf::from);
        let portable_bin = tool_root.join(".tools/cargo/bin");
        let executable =
            |name: &str| portable_bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        let uses_portable = (explicit_cargo.is_none() && executable("cargo").is_file())
            || (explicit_rustc.is_none() && executable("rustc").is_file());
        let pinned = portable_manifest_rustup(cfg!(windows), uses_portable);
        Self {
            cargo_home: resolve_cargo_home(
                &tool_root,
                env::var_os("CARGO_HOME").map(PathBuf::from),
            ),
            cargo_binary: resolve_tool_program(&tool_root, "cargo", explicit_cargo),
            rustc_binary: resolve_tool_program(&tool_root, "rustc", explicit_rustc),
            rustup_home: pinned.then(|| tool_root.join(".tools/rustup")),
            rustup_toolchain: pinned.then(|| project_toolchain(&tool_root)),
        }
    }
    pub fn configure_player_paths(
        &self,
        build: &mut Command,
        mut probe: Command,
        target: &Path,
    ) -> Result<(), String> {
        let backend = build.get_current_dir().ok_or_else(|| {
            build_error("Expected the Player backend as Cargo working directory".into())
        })?;
        let scratch = NativeBuildScratch::new(target)?;
        let selected = prepare_flag_probe(&mut probe, &scratch.directory)?;
        let result = run_probe(probe, &scratch.directory, Duration::from_secs(180))?;
        if !result.success {
            return Err(build_error(format!(
                "Player target flags could not be resolved: {}{}",
                result.stderr, result.stdout
            )));
        }
        let configured = fs::read_to_string(selected)
            .map_err(|error| build_error(format!("Read Player Cargo flags: {error}")))?;
        let mut flags = Vec::new();
        if !configured.is_empty() {
            flags.push(OsString::from(configured));
        }
        let home = env::home_dir();
        let cargo = self
            .cargo_home
            .clone()
            .or_else(|| env::var_os("CARGO_HOME").map(PathBuf::from))
            .or_else(|| home.as_ref().map(|p| p.join(".cargo")));
        let rustup = self
            .rustup_home
            .clone()
            .or_else(|| env::var_os("RUSTUP_HOME").map(PathBuf::from))
            .or_else(|| home.as_ref().map(|p| p.join(".rustup")));
        for (path, logical) in [
            (home, "/module-engine/home"),
            (cargo, "/module-engine/cargo"),
            (rustup, "/module-engine/rustup"),
            (Some(backend.to_owned()), "/module-engine/sdk"),
            (Some(target.to_owned()), "/module-engine/target"),
        ] {
            let Some(path) = path else { continue };
            let path = backend.join(path);
            if path.parent().is_some() {
                let start = flags.len();
                remap(&mut flags, &path, logical);
                if flags[start..]
                    .iter()
                    .any(|flag| flag.as_encoded_bytes().contains(&0x1f))
                {
                    return Err(build_error(
                        "Player source path contains the Cargo flag separator".into(),
                    ));
                }
            }
        }
        build.env("CARGO_ENCODED_RUSTFLAGS", flags.join(OsStr::new("\x1f")));
        Ok(())
    }
}
pub(crate) fn prepare_flag_probe(command: &mut Command, target: &Path) -> Result<PathBuf, String> {
    let probe = target.join("flag-probe");
    let manifest = probe.join("Cargo.toml");
    let probe_target = cargo_target_argument(&probe.join("target"));
    let setup = |error: io::Error| build_error(format!("Prepare Cargo flag selection: {error}"));
    fs::create_dir(&probe).map_err(setup)?;
    fs::write(
        &manifest,
        "[package]\nname = \"module_engine_export_flags\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n[lib]\npath = \"lib.rs\"\n",
    ).map_err(setup)?;
    fs::write(
        probe.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"module_engine_export_flags\"\nversion = \"0.0.0\"\n",
    )
    .map_err(setup)?;
    fs::write(probe.join("lib.rs"), "").map_err(setup)?;
    fs::write(
        probe.join("build.rs"),
        r#"fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let flags = std::env::var_os("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let output = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resolved-rustflags");
    std::fs::write(output, flags.as_encoded_bytes()).expect("write resolved Cargo flags");
}
"#,
    )
    .map_err(setup)?;
    command
        .args(["check", "--offline", "--locked", "--manifest-path"])
        .arg(cargo_target_argument(&manifest))
        .env("CARGO_TARGET_DIR", &probe_target)
        .env("CARGO_BUILD_BUILD_DIR", &probe_target);
    Ok(probe.join("resolved-rustflags"))
}

fn remap(flags: &mut Vec<OsString>, path: &Path, logical: &str) {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let native = cargo_target_argument(&canonical);
    for physical in [path, &canonical, &native] {
        let mut arg = OsString::from("--remap-path-prefix=");
        arg.push(physical);
        arg.push("=");
        arg.push(logical);
        if !flags.contains(&arg) {
            flags.push(arg);
        }
    }
    #[cfg(windows)]
    if let Some(path) = native.to_str() {
        flags.push(format!("--remap-path-prefix={}={logical}", path.replace('\\', "/")).into());
    }
}
fn cargo_target_argument(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
        let prefix = [92, 92, 63, 92];
        if wide.starts_with(&prefix) {
            let rest = &wide[4..];
            let value = if rest.starts_with(&[85, 78, 67, 92]) {
                [92, 92]
                    .into_iter()
                    .chain(rest[4..].iter().copied())
                    .collect::<Vec<_>>()
            } else {
                rest.to_vec()
            };
            return std::ffi::OsString::from_wide(&value).into();
        }
    }
    path.into()
}
fn resolve_cargo_home(project_root: &Path, environment: Option<PathBuf>) -> Option<PathBuf> {
    resolve_cargo_home_for_platform(project_root, environment, cfg!(target_os = "linux"))
}
fn resolve_cargo_home_for_platform(
    project_root: &Path,
    environment: Option<PathBuf>,
    linux: bool,
) -> Option<PathBuf> {
    // The shipped project's legacy cache can belong to the Windows build. An
    // explicitly selected native Linux cache must stay isolated from it.
    if linux && environment.is_some() {
        return environment;
    }
    let local = project_root.join(".work/cargo-home");
    let sibling = project_root.parent().map(|p| p.join("cargo-home"));
    let portable = project_root.join(".tools/cargo");
    [Some(local), sibling, Some(portable)]
        .into_iter()
        .flatten()
        .find(|p| p.is_dir())
        .or(environment)
}
fn resolve_tool_program(root: &Path, name: &str, explicit: Option<PathBuf>) -> Option<PathBuf> {
    explicit.or_else(|| {
        let path = root
            .join(".tools/cargo/bin")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        path.is_file().then_some(path)
    })
}
fn portable_manifest_rustup(windows: bool, portable_tools_selected: bool) -> bool {
    windows && portable_tools_selected
}
fn project_toolchain(root: &Path) -> String {
    fs::read(root.join("toolchain-manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|manifest| {
            Some(format!(
                "{}-{}",
                manifest.get("rust")?.get("version")?.as_str()?,
                manifest.get("rust")?.get("target")?.as_str()?
            ))
        })
        .unwrap_or_else(|| "1.99.0-x86_64-pc-windows-msvc".into())
}
fn compiler_tool_root(root: &Path) -> PathBuf {
    root.to_path_buf()
}
fn build_error(text: String) -> String {
    text
}
struct NativeBuildScratch {
    directory: PathBuf,
    _owner: module_engine_jobs::TestArtifactGuard,
}
impl NativeBuildScratch {
    fn new(target: &Path) -> Result<Self, String> {
        let owner = module_engine_jobs::TestArtifactGuard::new(target, "native-player-flags")?;
        Ok(Self {
            directory: owner.path().to_path_buf(),
            _owner: owner,
        })
    }
}
struct ProbeResult {
    success: bool,
    stdout: String,
    stderr: String,
}
fn run_probe(
    mut command: Command,
    scratch: &Path,
    timeout: Duration,
) -> Result<ProbeResult, String> {
    let stdout = scratch.join("stdout.log");
    let stderr = scratch.join("stderr.log");
    command
        .stdin(Stdio::null())
        .stdout(fs::File::create(&stdout).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&stderr).map_err(|e| e.to_string())?);
    let mut child = OwnedChild::spawn(&mut command)?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => break status,
            None if start.elapsed() >= timeout => {
                child.stop();
                return Err("Native Player flag probe exceeded 180 seconds".into());
            }
            None => thread::sleep(Duration::from_millis(2)),
        }
    };
    drop(child);
    let read = |path: &Path| -> Result<String, String> {
        if fs::metadata(path).map_err(|e| e.to_string())?.len() > 1024 * 1024 {
            return Err("Native Player flag probe output exceeds 1 MiB".into());
        }
        fs::read_to_string(path).map_err(|e| e.to_string())
    };
    Ok(ProbeResult {
        success: status.success(),
        stdout: read(&stdout)?,
        stderr: read(&stderr)?,
    })
}
#[derive(Debug)]
struct OwnedChild {
    child: std::process::Child,
    #[cfg(windows)]
    job: WindowsJob,
    #[cfg(target_os = "linux")]
    stopped: bool,
    #[cfg(target_os = "linux")]
    exit_status: Option<std::process::ExitStatus>,
}
impl OwnedChild {
    fn spawn(command: &mut Command) -> Result<Self, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW.
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            // Set before exec, rather than racing Cargo/rustc or a worker's
            // first child after spawn. Descendants inherit this private group.
            command.process_group(0);
        }
        Self::new(
            command
                .spawn()
                .map_err(|error| String::Setup(error.to_string()))?,
        )
    }

    fn new(mut child: std::process::Child) -> Result<Self, String> {
        #[cfg(windows)]
        let job = WindowsJob::new(&child).map_err(|error| {
            let _ = child.kill();
            let _ = child.wait();
            String::Setup(format!("Cannot own child process tree: {error}"))
        })?;
        #[cfg(target_os = "linux")]
        {
            // SAFETY: getpgid only inspects this live/unreaped child. Refuse to
            // signal an inherited group which could also contain the editor.
            if unsafe { libc::getpgid(child.id() as libc::pid_t) } != child.id() as libc::pid_t {
                let _ = child.kill();
                let _ = child.wait();
                return Err(String::Setup(
                    "Child was not started in its own Linux process group".into(),
                ));
            }
        }
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            #[cfg(target_os = "linux")]
            stopped: false,
            #[cfg(target_os = "linux")]
            exit_status: None,
        })
    }

    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        #[cfg(target_os = "linux")]
        {
            if self.stopped {
                return Ok(self.exit_status);
            }
            // WNOWAIT keeps the group leader unreaped. Its PID cannot be reused
            // between observing exit and terminating the remaining owned group.
            // Child::try_wait would reap it too soon and allow a PGID reuse race.
            let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
            // SAFETY: valid writable siginfo, this owned child PID, no handler.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    self.child.id() as libc::id_t,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // SAFETY: waitid initialized siginfo (zero PID means still running).
            if unsafe { info.assume_init().si_pid() } == 0 {
                return Ok(None);
            }
            self.stop();
            Ok(self.exit_status)
        }
        #[cfg(not(target_os = "linux"))]
        self.child.try_wait()
    }

    fn stop(&mut self) {
        #[cfg(windows)]
        self.job.terminate();
        #[cfg(target_os = "linux")]
        {
            if self.stopped {
                return;
            }
            self.stopped = true;
            // SAFETY: the unreaped private group leader still reserves this ID.
            // Negative PID addresses exactly its group; never PID 0 or -1.
            unsafe { libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL) };
            let _ = self.child.kill();
            self.exit_status = self.child.wait().ok();
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
impl std::ops::Deref for OwnedChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.child
    }
}
impl std::ops::DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.child
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.stop();
    }
}

// Own the actual process handles, rather than starting taskkill after cancellation.
// Its startup alone can outlast a short worker. Descendants inherit this job;
// terminating it covers Cargo/rustc and native compiler descendants, without PID reuse.
#[cfg(windows)]
#[derive(Debug)]
struct WindowsJob(isize);
#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> isize;
    fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    fn SetInformationJobObject(
        job: isize,
        class: i32,
        data: *const std::ffi::c_void,
        size: u32,
    ) -> i32;
    fn TerminateJobObject(job: isize, code: u32) -> i32;
    fn QueryInformationJobObject(
        job: isize,
        class: i32,
        data: *mut std::ffi::c_void,
        size: u32,
        returned: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}
#[cfg(windows)]
impl WindowsJob {
    fn new(child: &std::process::Child) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: null requests an unnamed job with default security attributes.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let job = Self(handle);
        #[repr(C)]
        #[derive(Default)]
        struct BasicLimits {
            process_user_time: i64,
            job_user_time: i64,
            flags: u32,
            minimum_working_set: usize,
            maximum_working_set: usize,
            active_process_limit: u32,
            affinity: usize,
            priority_class: u32,
            scheduling_class: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct ExtendedLimits {
            basic: BasicLimits,
            io_counters: [u64; 6],
            process_memory_limit: usize,
            job_memory_limit: usize,
            peak_process_memory: usize,
            peak_job_memory: usize,
        }
        let mut limits = ExtendedLimits::default();
        limits.basic.flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        // SAFETY: the extended-limit layout is the Windows C ABI. Closing the
        // last non-inheritable handle also kills children after a host crash.
        if unsafe {
            SetInformationJobObject(
                handle,
                9,
                (&limits as *const ExtendedLimits).cast(),
                std::mem::size_of::<ExtendedLimits>() as u32,
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both handles are live; Child owns its process handle.
        if unsafe { AssignProcessToJobObject(handle, child.as_raw_handle() as isize) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }
    fn terminate(&self) {
        #[repr(C)]
        #[derive(Default)]
        struct Accounting {
            times: [i64; 4],
            page_faults: u32,
            total_processes: u32,
            active_processes: u32,
            terminated_processes: u32,
        }
        // SAFETY: this wrapper exclusively owns the live job. Wait for all owned
        // descendants to leave before their artifact leases can be released.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
        loop {
            let mut accounting = Accounting::default();
            let success = unsafe {
                QueryInformationJobObject(
                    self.0,
                    1,
                    (&mut accounting as *mut Accounting).cast(),
                    std::mem::size_of::<Accounting>() as u32,
                    std::ptr::null_mut(),
                )
            };
            if success == 0 || accounting.active_processes == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}
#[cfg(windows)]
impl Drop for WindowsJob {
    fn drop(&mut self) {
        self.terminate();
        // SAFETY: close exactly the handle returned by CreateJobObjectW.
        unsafe {
            CloseHandle(self.0);
        }
    }
}
