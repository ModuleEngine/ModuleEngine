//! Host-owned transactional state and bounded, reusable JSON-lines workers.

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
        if instance.worker.is_none() {
            let metadata = {
                #[cfg(target_os = "linux")]
                {
                    if super::phase_memory::capture_case() {
                        Some(serde_json::to_vec(&serde_json::json!({"source":&*self.source,"sdk":&self.sdk_identity,"state":&self.state_declaration,"asset_root":&self.working_dir,"worker_manifest_root":self.worker_lock.parent()})).map_err(|e|ScriptError::Setup(e.to_string()))?)
                    } else {
                        None
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    None
                }
            };
            instance.worker = Some(Worker::start(
                &self.executable,
                &self.working_dir,
                metadata,
                {
                    let mut leases: Vec<Arc<dyn Send + Sync>> = Vec::new();
                    #[cfg(target_os = "linux")]
                    if super::phase_memory::capture_case() {
                        if let Some(artifacts) = &self._artifacts {
                            leases.push(artifacts.clone());
                        }
                        for scope in &self._retained_scopes {
                            leases.push(scope.clone());
                        }
                    }
                    leases
                },
            )?);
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
        if let Err(error) = &result {
            self.retain_diagnostics(&error.to_string());
            instance.worker = None;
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
    #[allow(dead_code)]
    io_threads: Vec<std::thread::JoinHandle<()>>,
    #[cfg(target_os = "linux")]
    heartbeat: Option<(
        Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    )>,
    #[cfg(target_os = "linux")]
    phase: Option<Arc<super::phase_memory::Memory>>,
    child: super::OwnedChild,
    input: mpsc::SyncSender<Vec<u8>>,
    output: mpsc::Receiver<Result<Value, ScriptError>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    sequence: u64,
}

#[cfg(target_os = "linux")]
fn diagnostic_sdk_inputs(build_root: &Path, output: &Path) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    let mut result =
        serde_json::json!({"complete":false,"build_inputs":{},"sdk_inputs":[],"errors":[]});
    std::fs::write(output, result.to_string())?;
    let mut errors = Vec::new();
    let mut manifest = String::new();
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "src/main.rs",
        "src/user_program.rs",
        "build.rs",
    ] {
        let file = build_root.join(name);
        if name == "build.rs" && !file.exists() {
            continue;
        }
        let bytes = std::fs::read(file)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(std::io::Error::other("own build input bound"));
        }
        let text = String::from_utf8(bytes.clone()).map_err(std::io::Error::other)?;
        if name == "Cargo.toml" {
            manifest = text.clone();
        }
        result["build_inputs"][name] =
            serde_json::json!({"raw":text,"sha256":format!("{:x}",Sha256::digest(&bytes))});
    }
    let core = manifest
        .lines()
        .find_map(|line| line.strip_prefix("module-engine-core = { path = "))
        .and_then(|line| line.strip_suffix(" }"))
        .ok_or_else(|| std::io::Error::other("own canonical dependency locator absent"))?;
    let core: String = serde_json::from_str(core).map_err(std::io::Error::other)?;
    let root = Path::new(&core)
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| std::io::Error::other("own SDK root absent"))?;
    let raw = std::fs::read(root.join(".module-engine-package.json"))?;
    let package: Value = serde_json::from_slice(&raw).map_err(std::io::Error::other)?;
    result["sdk_manifest"] = String::from_utf8(raw)
        .map_err(std::io::Error::other)?
        .into();
    let mut inputs = std::collections::BTreeMap::new();
    for section in ["files", "backend_files"] {
        for (name, pin) in package[section]
            .as_object()
            .ok_or_else(|| std::io::Error::other("SDK pin inventory absent"))?
        {
            // Raw SDK/build sources only, no assets, personal files or external tool deliveries.
            if !(name.starts_with("crates/")
                || ["Cargo.toml", "Cargo.lock", "toolchain-manifest.json"].contains(&name.as_str()))
            {
                continue;
            }
            let path = Path::new(name);
            if path
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return Err(std::io::Error::other("SDK pin path rejected"));
            }
            let bytes = std::fs::read(root.join(path))?;
            if bytes.len() > 8 * 1024 * 1024 {
                return Err(std::io::Error::other("SDK source bound"));
            }
            let actual = format!("{:x}", Sha256::digest(&bytes));
            if pin.as_str() != Some(actual.as_str()) {
                errors.push(format!("SDK declared/source mismatch:{name}"));
            }
            inputs.insert(
                name.clone(),
                serde_json::json!({"sha256":actual,"declared":pin,"bytes":bytes.len()}),
            );
        }
    }
    result["sdk_inputs"] = serde_json::to_value(inputs).map_err(std::io::Error::other)?;
    result["complete"] = errors.is_empty().into();
    result["errors"] = serde_json::json!(errors);
    std::fs::write(output, result.to_string())?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(std::io::Error::other(
            "actual SDK source differs from declared immutable input pins",
        ))
    }
}
impl Worker {
    fn start(
        executable: &Path,
        directory: &Path,
        metadata: Option<Vec<u8>>,
        leases: Vec<Arc<dyn Send + Sync>>,
    ) -> Result<Self, ScriptError> {
        #[cfg(not(target_os = "linux"))]
        let _ = (metadata, leases);
        let mut command = Command::new(executable);
        command
            .arg(worker_argument())
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(target_os = "linux")]
        let phase = if super::phase_memory::capture_case() {
            static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let nonce = ((std::process::id() as u64) << 32) | NONCE.fetch_add(1, Ordering::Relaxed);
            let m = Arc::new(
                super::phase_memory::Memory::create(nonce)
                    .map_err(|e| ScriptError::Setup(e.to_string()))?,
            );
            super::phase_memory::register(Arc::clone(&m));
            m.keep_leases(leases);
            m.keep_source(metadata.as_deref().unwrap_or(&[]));
            let facts: Value = serde_json::from_slice(metadata.as_deref().unwrap_or(&[]))
                .map_err(|e| ScriptError::Setup(e.to_string()))?;
            let build_root = facts
                .get("worker_manifest_root")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .ok_or_else(|| ScriptError::Setup("missing own worker build root".into()))?;
            m.keep_sdk_export(Box::new(move |output| {
                diagnostic_sdk_inputs(&build_root, output)
            }));
            m.keep_executable(executable)
                .map_err(|e| ScriptError::Setup(e.to_string()))?;
            let enabled =
                std::env::var("MODULE_ENGINE_PHASE_MODE").ok().as_deref() == Some("memory");
            m.recording(enabled);
            super::phase_memory::install(&mut command, Arc::clone(&m), nonce);
            Some(m)
        } else {
            command
                .env_remove("MODULE_ENGINE_PHASE_FD")
                .env_remove("MODULE_ENGINE_PHASE_NONCE");
            None
        };
        let mut child = super::OwnedChild::spawn(&mut command)?;
        #[cfg(target_os = "linux")]
        if let Some(m) = &phase {
            super::phase_memory::spawned(m, child.id());
            m.start_probe(child.id());
        }
        let mut stdin = child.stdin.take().unwrap();
        let (input, requests) = mpsc::sync_channel::<Vec<u8>>(1);
        #[cfg(target_os = "linux")]
        let writer_phase = phase.clone();
        let writer_owner = thread::spawn(move || {
            while let Ok(bytes) = requests.recv() {
                #[cfg(target_os = "linux")]
                if let Some(m) = &writer_phase {
                    m.event(2, m.request());
                }
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
                #[cfg(target_os = "linux")]
                if let Some(m) = &writer_phase {
                    m.event(8, m.request());
                }
            }
        });
        // This is a startup handle for the private response writer. The worker
        // detaches it from stdout before invoking Custom code.
        let pipe = child.stdout.take().unwrap();
        let (responses, output) = mpsc::sync_channel(1);
        #[cfg(target_os = "linux")]
        let reader_phase = phase.clone();
        let reader_owner = thread::spawn(move || {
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
                #[cfg(target_os = "linux")]
                if let Some(m) = &reader_phase {
                    m.event(
                        3,
                        packet
                            .as_ref()
                            .ok()
                            .and_then(|v| v.get("request_id"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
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
        #[cfg(target_os = "linux")]
        let heartbeat = phase
            .as_ref()
            .and_then(|m| super::phase_memory::heartbeat(Arc::clone(m)));
        Ok(Self {
            io_threads: vec![writer_owner, reader_owner],
            #[cfg(target_os = "linux")]
            heartbeat,
            #[cfg(target_os = "linux")]
            phase,
            child,
            input,
            output,
            stderr,
            sequence: 0,
        })
    }

    fn exchange(
        &mut self,
        context: &ScriptContext,
        sdk: &SdkIdentity,
        timeout: Duration,
        physics: Option<QueryPhysics<'_>>,
    ) -> Result<Value, ScriptError> {
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.phase {
            m.begin(self.sequence.wrapping_add(1));
        }
        #[cfg(target_os = "linux")]
        let had_physics = physics.is_some();
        let r = self.exchange_body(context, sdk, timeout, physics);
        #[cfg(target_os = "linux")]
        let terminal = Instant::now();
        #[cfg(target_os = "linux")]
        let terminal_ns = self.phase.as_ref().map(|m| m.timestamp()).unwrap_or(0);
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.phase {
            m.event(if r.is_ok() { 4 } else { 5 }, self.sequence);
            m.event(
                match &r {
                    Ok(_) => 49,
                    Err(ScriptError::Timeout(_)) => 50,
                    Err(_) => 51,
                },
                self.sequence,
            );
            let aim = context
                .input
                .get("aim_world")
                .and_then(|v| v.get(0))
                .and_then(Value::as_f64);
            let selected = if r.is_err() {
                2
            } else if aim == Some(404.0) {
                404
            } else if aim == Some(555.0) {
                555
            } else {
                1
            };
            if matches!(&r, Err(ScriptError::Timeout(_))) {
                // The original result is already frozen. Never extend its150ms clock.
                m.observe_timeout(self.sequence, terminal, terminal_ns);
                m.event(60, self.sequence);
                self.child.stop(); // Original terminal failure owns this child; do not wait for collector completion.
                m.event(61, self.sequence);
            }
            if m.wants_request(selected) {
                match serde_json::to_vec(
                    &serde_json::json!({"request":self.sequence,"context":context,"sdk":sdk,"physics_queries":had_physics,"outcome":match &r {Ok(_)=>"accepted",Err(ScriptError::Timeout(_))=>"timeout",Err(_)=>"error"}}),
                ) {
                    Ok(bytes) => m.keep_request(selected, bytes),
                    Err(_) => {
                        super::phase_memory::issue("request evidence encoding failed after outcome")
                    }
                }
            }
        }
        r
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
        let mut packet = serde_json::json!({"request_id":self.sequence,"sdk":sdk});
        packet["context"] = serde_json::to_value(context)
            .map_err(|error| ScriptError::Packet(error.to_string()))?;
        if physics.is_some() {
            packet["physics_queries"] = Value::Bool(true);
        }
        self.send(&packet)?;

        let mut queries = 0;
        loop {
            let remaining = timeout
                .checked_sub(start.elapsed())
                .ok_or(ScriptError::Timeout(timeout.as_millis()))?;
            let mut response = self.receive(remaining, timeout)?;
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
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.phase {
            m.event(6, self.sequence);
        }
        self.child.stop();
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.phase {
            m.finish_probe();
        }
        #[cfg(target_os = "linux")]
        if self.phase.is_some() {
            let (dummy_sender, _) = mpsc::sync_channel(1);
            drop(std::mem::replace(&mut self.input, dummy_sender));
            let (_, dummy_receiver) = mpsc::sync_channel(1);
            drop(std::mem::replace(&mut self.output, dummy_receiver));
            for owner in self.io_threads.drain(..) {
                super::phase_memory::drain(owner);
            }
        }
        #[cfg(target_os = "linux")]
        if let Some((live, owner)) = self.heartbeat.take() {
            live.store(false, Ordering::Release);
            super::phase_memory::drain(owner);
        }
        #[cfg(target_os = "linux")]
        if let Some(m) = &self.phase {
            m.event(7, self.sequence);
            super::phase_memory::retain(self.child.id(), m);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
