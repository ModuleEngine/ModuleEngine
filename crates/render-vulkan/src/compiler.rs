mod manifest;
use crate::graph::{Pass, PassRole, StateResource};
use crate::shader_library::{
    CULLED_VERTEX, CULLING, ENVIRONMENT_PREAMBLE, LIGHT_GRID, LIGHTING_PREAMBLE, RESIDENT_VERTEX,
    SHADOW_MASKED, SHADOW_OPAQUE, SHADOW_PREAMBLE, SKINNED_SHADOW, SKINNING, Shader, Source,
    surface_library,
};
use crate::{ShaderError, VulkanError};
use manifest::{Catalog, Request};
pub(crate) use manifest::{Shaders, sealed_root, validate_delivery};
use sha2::{Digest, Sha256, digest::Output};
use std::sync::Arc;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fmt,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct ShaderPerformance {
    pub dependency_walks: u64,
    pub root_resolutions: u64,
    pub include_reads: u64,
    pub include_bytes: u64,
    pub dxc_invocations: u64,
    pub spirv_cache_hits: u64,
}
static DEPENDENCY_WALKS: AtomicU64 = AtomicU64::new(0);
static ROOT_RESOLUTIONS: AtomicU64 = AtomicU64::new(0);
static INCLUDE_READS: AtomicU64 = AtomicU64::new(0);
static INCLUDE_BYTES: AtomicU64 = AtomicU64::new(0);
static DXC_INVOCATIONS: AtomicU64 = AtomicU64::new(0);
static SPIRV_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
/// Process-wide cumulative counters; callers can subtract snapshots around a
/// measured operation without resetting counters used by background workers.
pub fn shader_performance() -> ShaderPerformance {
    ShaderPerformance {
        dependency_walks: DEPENDENCY_WALKS.load(Ordering::Relaxed),
        root_resolutions: ROOT_RESOLUTIONS.load(Ordering::Relaxed),
        include_reads: INCLUDE_READS.load(Ordering::Relaxed),
        include_bytes: INCLUDE_BYTES.load(Ordering::Relaxed),
        dxc_invocations: DXC_INVOCATIONS.load(Ordering::Relaxed),
        spirv_cache_hits: SPIRV_CACHE_HITS.load(Ordering::Relaxed),
    }
}
/// Content revision of the selected graph's complete literal include closure.
/// Failed preparations use a rate-limited snapshot of this Result so fixing a
/// header (including recreating a missing file) can retry without a JSON edit.
pub fn shader_dependency_revision_at(
    graph: &module_engine_core::Graph,
    sources: &BTreeMap<String, String>,
    root: &Path,
) -> Result<u64, VulkanError> {
    let plan = crate::graph::build_plan_at(graph, sources, root)?;
    let mut hash = Sha256::new();
    hash.update(b"module-engine/vulkan/graph-shader-revision/v1\0");
    for pass in plan.passes {
        hash_field(&mut hash, pass.id.as_bytes());
        hash.update(pass.dependency_hash.to_le_bytes());
    }
    Ok(short_fingerprint(&hash.finalize()))
}
struct TemporaryShaderFiles {
    input: PathBuf,
    output: PathBuf,
}
impl Drop for TemporaryShaderFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.input);
        let _ = std::fs::remove_file(&self.output);
    }
}
#[derive(Clone, Debug)]
pub struct ShaderArtifact {
    pub words: Vec<u32>,
    pub diagnostics: String,
}
/// Assets/tool/cache root of a full workspace or a source-free team package.
/// Compiled shader sources remain embedded; a relocated package supplies DXC
/// and authored include files without consulting the author's source checkout.
pub fn resource_root() -> PathBuf {
    if let Some(root) = std::env::var_os("MODULE_ENGINE_RESOURCE_ROOT") {
        return root.into();
    }
    let executable = std::env::current_exe().ok();
    let mut candidates = vec![];
    // A distributed team executable owns its assets even when launched from
    // the author's full checkout. The Custom SDK is not a native source root.
    if let Some(root) = executable.as_ref().and_then(|path| path.parent())
        && root.join(".sdk").is_dir()
        && root.join(".module-engine-package.json").is_file()
    {
        candidates.push(root.to_path_buf());
    }
    candidates.extend(std::env::current_dir().ok());
    if let Some(executable) = executable
        && let Some(parent) = executable.parent()
    {
        candidates.push(parent.to_path_buf());
        if let Some(parent) = parent.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    candidates
        .into_iter()
        // Source-free Player packages need assets, not a compiler. Linux may
        // use a native DXC from PATH instead of any bundled Windows tools.
        .find(|root| root.join("assets/gpu").is_dir())
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}
pub fn dxc_path() -> PathBuf {
    let root = resource_root();
    resolve_dxc_at(
        &root,
        std::env::var_os("MODULE_ENGINE_DXC").as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
    .unwrap_or_else(|_| bundled_dxc_candidates(&root).remove(0))
}

fn bundled_dxc_candidates(root: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![root.join("tools/dxc/dxc.exe")]
    } else {
        vec![root.join("tools/dxc/bin/dxc"), root.join("tools/dxc/dxc")]
    }
}

fn resolve_dxc_at(
    root: &Path,
    explicit: Option<&std::ffi::OsStr>,
    search_path: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, ShaderError> {
    if let Some(explicit) = explicit {
        let path = PathBuf::from(explicit);
        // Preserve Windows Command's existing bare-command override behavior.
        #[cfg(windows)]
        return Ok(path);
        #[cfg(not(windows))]
        {
            let wrap = |path, source| ShaderError::DxcOverride {
                path,
                source: Arc::new(source),
            };
            let resolved = if path.components().count() == 1 && !path.is_file() {
                find_native_dxc(dxc_path_candidates(search_path, explicit))
                    .map_err(|source| wrap(path.clone(), source))?
                    .unwrap_or(path)
            } else {
                path
            };
            validate_native_dxc(&resolved).map_err(|source| wrap(resolved.clone(), source))?;
            return Ok(resolved);
        }
    }
    let candidates = bundled_dxc_candidates(root);
    let executable = std::ffi::OsStr::new(if cfg!(windows) { "dxc.exe" } else { "dxc" });
    find_native_dxc(
        candidates
            .iter()
            .cloned()
            .chain(dxc_path_candidates(search_path, executable)),
    )?
    .ok_or_else(|| ShaderError::MissingDxc {
        platform: std::env::consts::OS,
        bundled: candidates[0].clone(),
    })
}

fn dxc_path_candidates<'a>(
    search_path: Option<&'a std::ffi::OsStr>,
    name: &'a std::ffi::OsStr,
) -> impl Iterator<Item = PathBuf> + 'a {
    search_path
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(move |directory| directory.join(name))
}

fn find_native_dxc(
    candidates: impl Iterator<Item = PathBuf>,
) -> Result<Option<PathBuf>, ShaderError> {
    let mut invalid = None;
    for path in candidates {
        match validate_native_dxc(&path) {
            Ok(()) => return Ok(Some(path)),
            Err(ShaderError::Io { ref source, .. })
                if source.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                invalid.get_or_insert(error);
            }
        }
    }
    invalid.map_or(Ok(None), Err)
}

fn validate_native_dxc(path: &Path) -> Result<(), ShaderError> {
    let metadata =
        std::fs::metadata(path).map_err(|source| ShaderError::io("Inspect DXC", path, source))?;
    if !metadata.is_file() {
        return Err(ShaderError::InvalidDxc {
            path: path.into(),
            reason: "not a regular file",
        });
    }
    #[cfg(target_os = "linux")]
    {
        use std::{io::Read, os::unix::fs::PermissionsExt};
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(ShaderError::InvalidDxc {
                path: path.into(),
                reason: "native Linux DXC is not executable (check file permissions)",
            });
        }
        let mut magic = [0_u8; 4];
        std::fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut magic))
            .map_err(|source| ShaderError::io("Read DXC executable", path, source))?;
        if magic != *b"\x7fELF" {
            return Err(ShaderError::InvalidDxc {
                path: path.into(),
                reason: "expected a native Linux ELF DXC executable",
            });
        }
    }
    Ok(())
}

fn configured_dxc(root: &Path) -> Result<PathBuf, ShaderError> {
    resolve_dxc_at(
        root,
        std::env::var_os("MODULE_ENGINE_DXC").as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

pub(crate) fn probe_dxc(root: &Path) -> Result<(), ShaderError> {
    let path = configured_dxc(root)?;
    let output = dxc_command(&path)?
        .arg("--version")
        .output()
        .map_err(|source| ShaderError::DxcLaunch {
            path: path.clone(),
            source: Arc::new(source),
        })?;
    if !output.status.success() {
        return Err(ShaderError::DxcVersion {
            path,
            status: output.status,
            diagnostics: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(())
}

fn dxc_command(path: &Path) -> Result<Command, ShaderError> {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // Never open a compiler console.
    }
    #[cfg(target_os = "linux")]
    {
        // Native DXC release archives use bin/ and lib/. Restrict loader changes
        // to this child, preserving the caller's existing paths afterwards.
        let libraries = path.parent().and_then(|parent| {
            // Release layout: bin/dxc + lib/. Also support the documented
            // flat fallback dxc + lib/, without accidentally selecting tools/lib.
            let root = if parent.file_name() == Some(std::ffi::OsStr::new("bin")) {
                parent.parent()?
            } else {
                parent
            };
            Some(root.join("lib"))
        });
        if let Some(libraries) = libraries.filter(|path| path.is_dir()) {
            let mut paths = vec![libraries];
            if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            command.env(
                "LD_LIBRARY_PATH",
                std::env::join_paths(paths)
                    .map_err(|source| ShaderError::DxcLibraryPath(Arc::new(source)))?,
            );
        }
    }
    Ok(command)
}
/// Fingerprint literal includes conservatively across all conditional branches.
/// The same content walk is used before compiling and when selecting a pipeline,
/// so editing a nested include invalidates cached SPIR-V/pipelines without DXC
/// work on every unchanged frame. Macro names have no complete dependency set.
pub(crate) fn dependency_fingerprint_at(root: &Path, source: &str) -> Result<u64, ShaderError> {
    if sealed_root(root) {
        return Ok(0);
    }
    Ok(short_fingerprint(&dependency_digest_at(root, source)?))
}

fn dependency_digest_at(root: &Path, source: &str) -> Result<Output<Sha256>, ShaderError> {
    DEPENDENCY_WALKS.fetch_add(1, Ordering::Relaxed);
    let mut hash = Sha256::new();
    hash.update(b"module-engine/vulkan/shader-dependencies/v1\0");
    hash_field(&mut hash, shader_root_text(source).as_bytes());
    // Builtins and most inline shaders have no includes. Their source is the
    // entire dependency set, so even explicit prepare needs no filesystem IO.
    if literal_includes(source)?.is_empty() {
        return Ok(hash.finalize());
    }
    ROOT_RESOLUTIONS.fetch_add(1, Ordering::Relaxed);
    let root = root
        .canonicalize()
        .map_err(|e| ShaderError::io("HLSL workspace", root, e))?;
    let mut seen = BTreeSet::new();
    let mut pending = vec![(None, source.to_owned())];
    while let Some((parent, text)) = pending.pop() {
        for (include, quoted) in literal_includes(&text)? {
            if include.starts_with('/') || include.contains(':') {
                return Err(ShaderError::Include(format!(
                    "HLSL absolute include is forbidden: {include}"
                )));
            }
            // Inline HLSL has no authored file directory: its documented roots
            // are assets/gpu then workspace. Nested files resolve their local
            // includes first, matching DXC's containing-file path behavior.
            let file = [
                parent.as_deref().filter(|_| quoted),
                Some(root.join("assets/gpu").as_path()),
                Some(root.as_path()),
            ]
            .into_iter()
            .flatten()
            .map(|directory| directory.join(&include))
            .filter_map(|candidate| candidate.canonicalize().ok())
            .find(|candidate| candidate.starts_with(&root) && candidate.is_file())
            .ok_or_else(|| {
                ShaderError::Include(format!("HLSL missing or out-of-project include: {include}"))
            })?;
            if !seen.insert(file.clone()) {
                continue;
            }
            let bytes =
                std::fs::read(&file).map_err(|e| ShaderError::io("HLSL include", &file, e))?;
            INCLUDE_READS.fetch_add(1, Ordering::Relaxed);
            INCLUDE_BYTES.fetch_add(bytes.len() as u64, Ordering::Relaxed);
            hash_include_path(&mut hash, file.strip_prefix(&root).unwrap());
            hash_field(&mut hash, &bytes);
            let text = String::from_utf8(bytes).map_err(|e| ShaderError::IncludeEncoding {
                path: file.clone(),
                source: Arc::new(e),
            })?;
            pending.push((file.parent().map(Path::to_path_buf), text));
        }
    }
    Ok(hash.finalize())
}

fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn short_fingerprint(digest: &Output<Sha256>) -> u64 {
    u64::from_le_bytes(digest[..8].try_into().unwrap())
}

fn hash_include_path(hash: &mut Sha256, relative: &Path) {
    // Encoding components independently gives portable UTF-8 names the same
    // identity regardless of the host's path separators or absolute root.
    hash.update((relative.components().count() as u64).to_le_bytes());
    for component in relative.components() {
        let name = component.as_os_str();
        if let Some(unicode) = name.to_str() {
            hash.update([0]);
            hash_field(hash, unicode.as_bytes());
        } else {
            hash_native_component(hash, name);
        }
    }
}

#[cfg(windows)]
fn hash_native_component(hash: &mut Sha256, name: &OsStr) {
    use std::os::windows::ffi::OsStrExt;
    hash.update([1]);
    hash.update((name.encode_wide().count() as u64).to_le_bytes());
    for word in name.encode_wide() {
        hash.update(word.to_le_bytes());
    }
}

#[cfg(unix)]
fn hash_native_component(hash: &mut Sha256, name: &OsStr) {
    use std::os::unix::ffi::OsStrExt;
    hash.update([2]);
    hash_field(hash, name.as_bytes());
}

#[cfg(not(any(windows, unix)))]
fn hash_native_component(hash: &mut Sha256, name: &OsStr) {
    hash.update([3]);
    hash_field(hash, name.as_encoded_bytes());
}
fn literal_includes(source: &str) -> Result<Vec<(String, bool)>, ShaderError> {
    let text = without_comments(source.trim_start_matches('\u{feff}'));
    let mut includes = vec![];
    for line in text.lines() {
        let Some(directive) = line.trim_start().strip_prefix('#') else {
            continue;
        };
        let Some(rest) = directive.trim_start().strip_prefix("include") else {
            continue;
        };
        if !rest.starts_with(char::is_whitespace)
            && !rest.starts_with('"')
            && !rest.starts_with('<')
        {
            continue;
        }
        let rest = rest.trim();
        let close = if rest.starts_with('"') {
            '"'
        } else if rest.starts_with('<') {
            '>'
        } else {
            return Err(ShaderError::Include(format!(
                "HLSL macro include has no stable dependency contract: {rest}"
            )));
        };
        let end = rest[1..]
            .find(close)
            .ok_or(ShaderError::Include("HLSL malformed #include".into()))?
            + 1;
        let include = rest[1..end].replace('\\', "/");
        if include.is_empty() {
            return Err(ShaderError::Include("HLSL empty #include".into()));
        }
        includes.push((include, close == '"'));
    }
    Ok(includes)
}
fn without_comments(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::new();
    let (mut index, mut block, mut quote) = (0, false, false);
    while index < chars.len() {
        let character = chars[index];
        let next = chars.get(index + 1).copied();
        if block {
            if character == '*' && next == Some('/') {
                block = false;
                index += 2;
                out.push(' ');
                continue;
            }
            if character == '\n' {
                out.push(character);
            }
            index += 1;
            continue;
        }
        if character == '"' && (index == 0 || chars[index - 1] != '\\') {
            quote = !quote;
            out.push(character);
            index += 1;
            continue;
        }
        if !quote && character == '/' && next == Some('*') {
            block = true;
            index += 2;
            out.push(' ');
            continue;
        }
        if !quote && character == '/' && next == Some('/') {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        out.push(character);
        index += 1;
    }
    out
}
pub fn compile_hlsl(
    source: &str,
    entry: &str,
    profile: &str,
) -> Result<ShaderArtifact, ShaderError> {
    compile_hlsl_at(&resource_root(), source, entry, profile)
}
/// Compile against an explicitly selected package, including its local includes.
pub fn compile_hlsl_at(
    root: &Path,
    source: &str,
    entry: &str,
    profile: &str,
) -> Result<ShaderArtifact, ShaderError> {
    compile_cached_at(&DxcShaderCompiler, root, source, entry, profile)
}

/// Compiles one uncached HLSL input into the supplied temporary SPIR-V file.
/// The caller owns validation and atomic cache publication.
pub(crate) trait ShaderCompiler {
    fn compile_file(
        &self,
        root: &Path,
        input: &Path,
        output: &Path,
        entry: &str,
        profile: &str,
    ) -> Result<String, ShaderError>;
}

struct DxcShaderCompiler;

impl ShaderCompiler for DxcShaderCompiler {
    fn compile_file(
        &self,
        root: &Path,
        input: &Path,
        output: &Path,
        entry: &str,
        profile: &str,
    ) -> Result<String, ShaderError> {
        let dxc = configured_dxc(root)?;
        DXC_INVOCATIONS.fetch_add(1, Ordering::Relaxed);
        let result = dxc_command(&dxc)?
            .args([
                "-spirv",
                "-fspv-target-env=vulkan1.3",
                "-HV",
                "2021",
                "-T",
                profile,
                "-E",
                entry,
                "-Fo",
            ])
            .arg(output)
            .arg("-I")
            .arg(root.join("assets/gpu"))
            .arg("-I")
            .arg(root)
            .arg(input)
            .output()
            .map_err(|source| ShaderError::DxcLaunch {
                path: dxc,
                source: Arc::new(source),
            })?;
        let diagnostics = format!(
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        if !result.status.success() {
            return Err(ShaderError::Compile {
                profile: profile.into(),
                entry: entry.into(),
                diagnostics,
                status: result.status,
            });
        }
        Ok(diagnostics)
    }
}

fn compile_cached_at(
    compiler: &impl ShaderCompiler,
    root: &Path,
    source: &str,
    entry: &str,
    profile: &str,
) -> Result<ShaderArtifact, ShaderError> {
    if sealed_root(root) {
        return Err(ShaderError::Manifest(
            "source compilation is unavailable in Player".into(),
        ));
    }
    let key = shader_key(root, source, entry, profile)?;
    let cache = root.join(".work/shader-cache");
    std::fs::create_dir_all(&cache)
        .map_err(|e| ShaderError::io("Create shader cache", &cache, e))?;
    let stable = cache.join(format!("{key}.spv"));
    if let Ok(bytes) = std::fs::read(&stable)
        && let Ok(shader) = artifact(bytes, "Cached SPIR-V".into())
    {
        SPIRV_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
        return Ok(shader);
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = format!(
        "{key}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let input = cache.join(format!("{name}.hlsl"));
    let output = cache.join(format!("{name}.spv"));
    let _temporary = TemporaryShaderFiles {
        input: input.clone(),
        output: output.clone(),
    };
    std::fs::write(&input, source)
        .map_err(|source| ShaderError::io("Write HLSL input", &input, source))?;
    let diagnostics = compiler.compile_file(root, &input, &output, entry, profile)?;
    let bytes = std::fs::read(&output)
        .map_err(|source| ShaderError::io("Read DXC output", &output, source))?;
    let result = artifact(bytes.clone(), diagnostics)?;
    if shader_key(root, source, entry, profile)? != key {
        return Err(ShaderError::DependenciesChanged);
    }
    // Publish a complete artifact, avoiding partial reads by parallel compilation.
    if let Err(error) = std::fs::rename(&output, &stable) {
        if std::fs::read(&stable)
            .ok()
            .and_then(|b| artifact(b, String::new()).ok())
            .is_none()
        {
            return Err(ShaderError::io("Publish shader cache", &stable, error));
        }
        let _ = std::fs::remove_file(output);
    }
    let _ = std::fs::remove_file(input);
    Ok(result)
}
// Embedded and authored root text may carry different Windows line endings.
// Includes still contribute their exact bytes to the dependency fingerprint.
fn shader_root_text(source: &str) -> std::borrow::Cow<'_, str> {
    if source.contains("\r\n") {
        std::borrow::Cow::Owned(source.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(source)
    }
}
#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ShaderKey(Output<Sha256>);

impl fmt::Display for ShaderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v1-{:x}", self.0)
    }
}

pub(crate) fn shader_key(
    root: &Path,
    source: &str,
    entry: &str,
    profile: &str,
) -> Result<ShaderKey, ShaderError> {
    let mut hash = Sha256::new();
    // Version the DXC SPIR-V target and options together with the key encoding.
    // Only authoring and export compute this key. The Player reads the binding.
    hash.update(b"module-engine/vulkan/dxc-spirv-key/v1\0");
    hash.update(dependency_digest_at(root, source)?);
    hash_field(&mut hash, entry.as_bytes());
    hash_field(&mut hash, profile.as_bytes());
    Ok(ShaderKey(hash.finalize()))
}
fn artifact(bytes: Vec<u8>, diagnostics: String) -> Result<ShaderArtifact, ShaderError> {
    if !bytes.len().is_multiple_of(4) {
        return Err(ShaderError::InvalidSpirv("DXC emitted malformed SPIR-V"));
    }
    let words: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    if words.len() < 5 || words.first() != Some(&0x07230203) {
        return Err(ShaderError::InvalidSpirv("DXC output is not SPIR-V"));
    }
    Ok(ShaderArtifact { words, diagnostics })
}

pub(crate) struct ShaderInput<'a> {
    pub source: Cow<'a, str>,
    pub entry: &'a str,
    pub profile: &'static str,
}

impl<'a> From<Shader<'a>> for ShaderInput<'a> {
    fn from(shader: Shader<'a>) -> Self {
        Self {
            source: shader.source.into(),
            entry: shader.entry,
            profile: shader.profile,
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PassShader {
    Compatibility,
    Indexed,
    Culled,
    Vertex,
}

impl PassShader {
    fn export_variants(pass: &Pass) -> impl Iterator<Item = Self> {
        let indexed = pass.has_bindless_variant();
        [
            Some(Self::Compatibility),
            indexed.then_some(Self::Indexed),
            (indexed && pass.resident_geometry()).then_some(Self::Culled),
            (pass.manifest.stage != "compute").then_some(Self::Vertex),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn entry_profile(self, pass: &Pass) -> (&str, &'static str) {
        if self == Self::Vertex {
            let shader = pass.vertex_shader();
            (shader.entry, shader.profile)
        } else {
            (
                &pass.manifest.entry,
                if pass.manifest.stage == "compute" {
                    "cs_6_0"
                } else {
                    "ps_6_0"
                },
            )
        }
    }

    pub(crate) fn input(self, pass: &Pass) -> ShaderInput<'_> {
        let source = match self {
            Self::Compatibility => compatibility_source(pass),
            Self::Indexed => bindless_source(pass).into(),
            Self::Culled => culled_fragment_source(pass).into(),
            Self::Vertex => return pass.vertex_shader().into(),
        };
        let (entry, profile) = self.entry_profile(pass);
        ShaderInput {
            source,
            entry,
            profile,
        }
    }

    pub(crate) fn verify(self, pass: &Pass, words: &[u32]) -> Result<(), ShaderError> {
        match self {
            Self::Compatibility => verify_shader(pass, words, false),
            Self::Indexed | Self::Culled => verify_bindless_shader(pass, words),
            Self::Vertex => verify_shader(pass, words, true),
        }
    }
}

enum ExportValidation<'a> {
    Pass(PassShader, &'a Pass),
    LightGrid,
    ResidentVertex { culled: bool },
    None,
}

impl ExportValidation<'_> {
    fn verify(self, words: &[u32]) -> Result<(), ShaderError> {
        match self {
            Self::Pass(variant, pass) => variant.verify(pass, words),
            Self::LightGrid => verify_light_grid(words),
            Self::ResidentVertex { culled } => verify_resident_vertex(words, culled),
            Self::None => Ok(()),
        }
    }
}
/// Compile every selected graph shader during export. A package with `.spirv`
/// uses only these files: it never starts DXC or falls back to author tools.
pub fn precompile_graph_at(
    graph: &module_engine_core::Graph,
    sources: &BTreeMap<String, String>,
    root: &Path,
    destination: &Path,
) -> Result<usize, VulkanError> {
    let plan = crate::graph::build_plan_at(graph, sources, root)?;
    let mut catalog = Catalog::for_export(destination)?;
    let mut jobs = BTreeMap::new();
    visit_export_shaders(&plan, root, |request, validation| {
        let input = request.input();
        let key = shader_key(root, &input.source, input.entry, input.profile)?;
        let shader = compile_hlsl_at(root, &input.source, input.entry, input.profile)?;
        validation.verify(&shader.words)?;
        if shader_key(root, &input.source, input.entry, input.profile)? != key {
            return Err(ShaderError::DependenciesChanged);
        }
        let bytes = shader
            .words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>();
        catalog.bind(request, key.to_string(), &bytes)?;
        jobs.insert(key, bytes);
        Ok(())
    })?;

    let output = destination.join(".spirv");
    std::fs::create_dir_all(&output)
        .map_err(|source| ShaderError::io("Create Player shader directory", &output, source))?;
    for (key, bytes) in &jobs {
        let path = output.join(format!("{key}.spv"));
        std::fs::write(&path, bytes)
            .map_err(|source| ShaderError::io("Write Player shader", &path, source))?;
    }
    catalog.write(destination)?;
    Ok(jobs.len())
}

fn visit_export_shaders(
    plan: &crate::graph::Plan,
    root: &Path,
    mut visit: impl FnMut(Request<'_>, ExportValidation<'_>) -> Result<(), ShaderError>,
) -> Result<(), VulkanError> {
    let surface_plan = plan.with_surface_payload();
    let blend_plan = match surface_plan
        .as_ref()
        .unwrap_or(plan)
        .with_transparency(root)
    {
        Ok(plan) => Some(plan),
        Err(VulkanError::PassLimit) => None,
        Err(other) => return Err(other),
    };
    let surfaces = surface_plan
        .iter()
        .flat_map(|plan| &plan.passes)
        .filter(|pass| {
            pass.reads_surface_materials()
                || pass.has_role(PassRole::GeometryBuffer) && pass.surface_materials()
        });
    let blends = blend_plan
        .iter()
        .flat_map(|plan| &plan.passes)
        .filter(|pass| pass.transparency());
    let mut visit_pass = |pass: &Pass| {
        for variant in PassShader::export_variants(pass) {
            visit(
                Request::Pass(variant, pass),
                ExportValidation::Pass(variant, pass),
            )?;
        }
        Ok::<_, ShaderError>(())
    };
    for pass in plan.passes.iter().chain(surfaces).chain(blends) {
        visit_pass(pass)?;
        if pass.light_receiver() {
            let mut variant = pass.clone();
            variant.clustered_lights = true;
            for environment in [false, true] {
                variant.environment = environment;
                for shadow_atlas in [false, true] {
                    variant.shadow_atlas = shadow_atlas;
                    visit_pass(&variant)?;
                }
            }
        }
    }
    if plan.passes.iter().any(Pass::light_receiver)
        || surface_plan
            .as_ref()
            .is_some_and(|plan| plan.passes.iter().any(Pass::light_receiver))
    {
        visit(LIGHT_GRID.into(), ExportValidation::LightGrid)?;
        for shader in SHADOW_OPAQUE.into_iter().chain(SHADOW_MASKED) {
            visit(shader.into(), ExportValidation::None)?;
        }
        let sky =
            crate::graph::environment_sky_pass(root, "sky".into(), "color".into(), "depth".into())?;
        let variant = PassShader::Compatibility;
        visit(
            Request::Pass(variant, &sky),
            ExportValidation::Pass(variant, &sky),
        )?;
    }
    if plan.passes.iter().any(Pass::resident_geometry) {
        for (shader, culled) in [(RESIDENT_VERTEX, false), (CULLED_VERTEX, true)] {
            visit(shader.into(), ExportValidation::ResidentVertex { culled })?;
        }
        for shader in CULLING.into_iter().chain([SKINNING]).chain(SKINNED_SHADOW) {
            visit(shader.into(), ExportValidation::None)?;
        }
    }
    Ok(())
}

fn compatibility_source(pass: &Pass) -> Cow<'_, str> {
    let environment = if pass.environment {
        ENVIRONMENT_PREAMBLE
    } else {
        ""
    };
    if pass.sky() {
        return format!("{environment}\n{}", pass.source).into();
    }
    let lighting = if pass.clustered_lights {
        LIGHTING_PREAMBLE
    } else {
        ""
    };
    let shadows = if pass.shadow_atlas {
        SHADOW_PREAMBLE
    } else {
        ""
    };
    if pass.surface_materials() {
        let (define, source) = if pass.transparency() {
            (
                "#define MODULE_ENGINE_TRANSPARENT_SURFACE 1\n",
                pass.source.as_str(),
            )
        } else if pass.has_role(PassRole::GeometryBuffer) {
            (
                "#define MODULE_ENGINE_GBUFFER_SURFACE 1\n",
                Source::Forward.text(),
            )
        } else {
            ("", pass.source.as_str())
        };
        let surface = surface_library(pass.lighting_model);
        format!("{lighting}\n{shadows}\n{environment}\n#define MODULE_ENGINE_SURFACE_MATERIALS 1\n{define}{surface}\n{source}")
        .into()
    } else if pass.reads_surface_materials() {
        let surface = surface_library(pass.lighting_model);
        format!(
            "{lighting}\n{shadows}\n{environment}\n#define MODULE_ENGINE_DEFERRED_SURFACE 1\n{surface}\n{}",
            pass.source,
        )
        .into()
    } else {
        pass.source.as_str().into()
    }
}

fn bindless_source(pass: &Pass) -> String {
    format!(
        "#define MODULE_ENGINE_BINDLESS_MATERIALS 1\n{}",
        compatibility_source(pass)
    )
}

fn culled_fragment_source(pass: &Pass) -> String {
    format!(
        "#define MODULE_ENGINE_GPU_CULLING 1\n{}",
        bindless_source(pass)
    )
}

enum SceneDescriptors {
    Bindless,
    IndexedSurface,
    AtlasSurface,
    IndexedBlend,
    AtlasBlend,
    DeferredLighting,
    EnvironmentSky,
    LightGrid,
    Resident,
    Culled,
}

fn verify_bindless_shader(pass: &Pass, words: &[u32]) -> Result<(), ShaderError> {
    let descriptors = if pass.transparency() {
        SceneDescriptors::IndexedBlend
    } else if pass.surface_materials() {
        SceneDescriptors::IndexedSurface
    } else {
        SceneDescriptors::Bindless
    };
    verify_scene_descriptors(
        &pass.id,
        words,
        descriptors,
        pass.clustered_lights,
        pass.shadow_atlas,
        pass.environment,
    )
}

#[cfg(feature = "bench")]
pub(crate) fn verify_meshlet_fragment(pass: &Pass, words: &[u32]) -> Result<(), ShaderError> {
    verify_scene_descriptors(
        &pass.id,
        words,
        SceneDescriptors::Bindless,
        false,
        false,
        false,
    )
}

pub(crate) fn verify_resident_vertex(words: &[u32], culling: bool) -> Result<(), ShaderError> {
    let descriptors = if culling {
        SceneDescriptors::Culled
    } else {
        SceneDescriptors::Resident
    };
    verify_scene_descriptors("resident vertex", words, descriptors, false, false, false)
}

pub(crate) fn verify_light_grid(words: &[u32]) -> Result<(), ShaderError> {
    verify_scene_descriptors(
        "cluster lights",
        words,
        SceneDescriptors::LightGrid,
        true,
        false,
        false,
    )
}

fn verify_scene_descriptors(
    name: &str,
    words: &[u32],
    descriptors: SceneDescriptors,
    clustered: bool,
    shadow_atlas: bool,
    environment: bool,
) -> Result<(), ShaderError> {
    let mut bindings = BTreeMap::new();
    let mut sets = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut variables = BTreeMap::new();
    let mut strides = BTreeMap::new();
    let mut read_only_rows = std::collections::BTreeSet::new();
    let mut locals = None;
    let mut index = 5;
    while index < words.len() {
        let instruction = words[index];
        let count = (instruction >> 16) as usize;
        if count == 0 || index + count > words.len() {
            return Err(ShaderError::InvalidSpirv("Malformed SPIR-V instruction"));
        }
        let opcode = instruction & 0xffff;
        let a = &words[index + 1..index + count];
        match opcode {
            16 if a.len() >= 5 && a[1] == 17 => locals = Some([a[2], a[3], a[4]]),
            71 if a.len() >= 3 && a[1] == 33 => {
                bindings.insert(a[0], a[2]);
            }
            71 if a.len() >= 3 && a[1] == 34 => {
                sets.insert(a[0], a[2]);
            }
            71 if a.len() >= 3 && a[1] == 6 => {
                strides.insert(a[0], a[2]);
            }
            72 if a.len() >= 3 && a[1] == 0 && a[2] == 24 => {
                read_only_rows.insert(a[0]);
            }
            21 | 22 | 25 | 26 | 29 | 30 | 32 if !a.is_empty() => {
                types.insert(a[0], (opcode, &a[1..]));
            }
            59 if a.len() >= 3 => {
                variables.insert(a[1], (a[0], a[2]));
            }
            _ => {}
        }
        index += count;
    }
    let matches = |id: &u32, set, binding| {
        let (pointer, storage) = *variables.get(id)?;
        let (32, [_, element]) = types.get(&pointer).copied()? else {
            return None;
        };
        let (opcode, operands) = types.get(element).copied()?;
        let sampled_float = |opcode, operands: &[u32]| {
            let (25, [component, 1, _, 0, 0, 1, ..]) = (opcode, operands) else {
                return None;
            };
            (types.get(component).copied() == Some((22, &[32]))).then_some(())
        };
        let storage_array = || {
            let (12, 30, [rows]) = (storage, opcode, operands) else {
                return None;
            };
            read_only_rows.contains(element).then_some(*rows)
        };
        if shadow_atlas && set == 0 && binding == crate::vulkan::shadows::SHADOW_BINDING {
            return sampled_float(opcode, operands);
        }
        if environment && set == 0 {
            use crate::vulkan::environment_gpu::{CUBE, LUT, ROWS, SAMPLER};
            match binding {
                CUBE => {
                    let (25, [component, 3, _, 0, 0, 1, ..]) = (opcode, operands) else {
                        return None;
                    };
                    return (types.get(component).copied() == Some((22, &[32]))).then_some(());
                }
                LUT => return sampled_float(opcode, operands),
                SAMPLER => return (storage == 0 && opcode == 26).then_some(()),
                ROWS => return (strides.get(&storage_array()?) == Some(&16)).then_some(()),
                _ => {}
            }
        }
        if matches!(descriptors, SceneDescriptors::EnvironmentSky) && set == 0 {
            return match binding {
                0 | 1 => sampled_float(opcode, operands),
                2 => {
                    let (25, [component, 1, _, 0, 0, 2, 1, ..]) = (opcode, operands) else {
                        return None;
                    };
                    (types.get(component).copied() == Some((22, &[32]))).then_some(())
                }
                _ => None,
            };
        }
        if clustered && set == 0 && matches!(binding, 8 | 9) {
            if binding == 9 && matches!(descriptors, SceneDescriptors::LightGrid) {
                let (12, 30, [rows]) = (storage, opcode, operands) else {
                    return None;
                };
                return (!read_only_rows.contains(element) && strides.get(rows) == Some(&4))
                    .then_some(());
            }
            return (strides.get(&storage_array()?) == Some(&if binding == 8 { 16 } else { 4 }))
                .then_some(());
        }
        if matches!(descriptors, SceneDescriptors::DeferredLighting) && set == 0 {
            return match binding {
                0..=3 => sampled_float(opcode, operands),
                4 => {
                    let (25, [component, 1, _, 0, 0, 2, 1, ..]) = (opcode, operands) else {
                        return None;
                    };
                    (types.get(component).copied() == Some((22, &[32]))).then_some(())
                }
                _ => None,
            };
        }
        if matches!(
            descriptors,
            SceneDescriptors::Resident | SceneDescriptors::Culled
        ) {
            let rows = storage_array()?;
            let stride = match binding {
                1 | 2 | 5 => 4,
                3 => 64,
                4 => 16,
                _ => return None,
            };
            return (strides.get(&rows) == Some(&stride)).then_some(());
        }
        if matches!(descriptors, SceneDescriptors::IndexedBlend) && set == 0 {
            return (binding == 1 && storage == 0)
                .then(|| sampled_float(opcode, operands))
                .flatten();
        }
        if matches!(
            descriptors,
            SceneDescriptors::AtlasSurface | SceneDescriptors::AtlasBlend
        ) {
            let (atlas, params) = if matches!(descriptors, SceneDescriptors::AtlasBlend) {
                (2, 3)
            } else {
                (0, 1)
            };
            return if binding == params {
                (strides.get(&storage_array()?) == Some(&128)).then_some(())
            } else if storage == 0
                && (binding == atlas
                    || matches!(descriptors, SceneDescriptors::AtlasBlend) && binding == 1)
            {
                sampled_float(opcode, operands)
            } else {
                None
            };
        }
        match (binding, storage, opcode, operands) {
            (0, 0, 29, [image]) => {
                let (25, [component, 1, _, 0, 0, 1, ..]) = types.get(image).copied()? else {
                    return None;
                };
                (types.get(component).copied() == Some((22, &[32]))).then_some(())
            }
            (1, 0, 26, []) => Some(()),
            (2, ..) => {
                let rows = storage_array()?;
                let (29, [component]) = types.get(&rows).copied()? else {
                    return None;
                };
                (strides.get(&rows) == Some(&4)
                    && types.get(component).copied() == Some((21, &[32, 0])))
                .then_some(())
            }
            (3, ..)
                if matches!(
                    descriptors,
                    SceneDescriptors::IndexedSurface | SceneDescriptors::IndexedBlend
                ) =>
            {
                (strides.get(&storage_array()?) == Some(&64)).then_some(())
            }
            _ => None,
        }
    };
    let actual = bindings
        .iter()
        .filter_map(|(id, &binding)| Some((*sets.get(id)?, binding)))
        .collect::<std::collections::BTreeSet<_>>();
    let expected: &[(u32, u32)] = match descriptors {
        SceneDescriptors::Bindless => &[(1, 0), (1, 1), (1, 2)],
        SceneDescriptors::IndexedSurface => &[(1, 0), (1, 1), (1, 2), (1, 3)],
        SceneDescriptors::AtlasSurface => &[(0, 0), (0, 1)],
        SceneDescriptors::IndexedBlend => &[(0, 1), (1, 0), (1, 1), (1, 2), (1, 3)],
        SceneDescriptors::AtlasBlend => &[(0, 1), (0, 2), (0, 3)],
        SceneDescriptors::DeferredLighting => &[(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)],
        SceneDescriptors::EnvironmentSky => &[(0, 0), (0, 1), (0, 2)],
        SceneDescriptors::LightGrid => &[],
        SceneDescriptors::Resident => &[(0, 1), (0, 2), (0, 3), (0, 4)],
        SceneDescriptors::Culled => &[(0, 1), (0, 2), (0, 3), (0, 4), (0, 5)],
    };
    let mut expected = expected
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    if clustered {
        expected.extend([(0, 8), (0, 9)]);
    }
    if shadow_atlas {
        expected.insert((0, crate::vulkan::shadows::SHADOW_BINDING));
    }
    if environment {
        use crate::vulkan::environment_gpu::{CUBE, LUT, ROWS, SAMPLER};
        expected.extend([(0, CUBE), (0, ROWS), (0, SAMPLER)]);
        if !matches!(descriptors, SceneDescriptors::EnvironmentSky) {
            expected.insert((0, LUT));
        }
    }
    let expected_locals = match descriptors {
        SceneDescriptors::DeferredLighting | SceneDescriptors::EnvironmentSky => Some([8, 8, 1]),
        SceneDescriptors::LightGrid => Some([32, 1, 1]),
        _ => None,
    };
    if bindings.len() != expected.len()
        || actual != expected
        || expected_locals.is_some_and(|expected| locals != Some(expected))
        || bindings.iter().any(|(id, binding)| {
            matches(id, sets.get(id).copied().unwrap_or(u32::MAX), *binding).is_none()
        })
    {
        return Err(ShaderError::ShaderInterface(format!(
            "Pass {name} has an invalid scene descriptor interface"
        )));
    }
    Ok(())
}

pub(crate) fn verify_shader(pass: &Pass, words: &[u32], vertex: bool) -> Result<(), ShaderError> {
    if !vertex && pass.sky() {
        return verify_scene_descriptors(
            &pass.id,
            words,
            SceneDescriptors::EnvironmentSky,
            false,
            false,
            true,
        );
    }
    if !vertex && pass.clustered_lights && pass.reads_surface_materials() {
        return verify_scene_descriptors(
            &pass.id,
            words,
            SceneDescriptors::DeferredLighting,
            true,
            pass.shadow_atlas,
            pass.environment,
        );
    }
    if !vertex && pass.surface_materials() {
        let descriptor = if pass.transparency() {
            SceneDescriptors::AtlasBlend
        } else {
            SceneDescriptors::AtlasSurface
        };
        return verify_scene_descriptors(
            &pass.id,
            words,
            descriptor,
            pass.clustered_lights,
            pass.shadow_atlas,
            pass.environment,
        );
    }
    let mut bindings = BTreeMap::new();
    let mut sets = BTreeMap::new();
    let mut pointer_types = BTreeMap::new();
    let mut variables = BTreeMap::new();
    let mut image_types = BTreeMap::new();
    let mut locals = None;
    let mut float_types = std::collections::BTreeSet::new();
    let mut index = 5;
    while index < words.len() {
        let instruction = words[index];
        let count = (instruction >> 16) as usize;
        let opcode = instruction & 0xffff;
        if count == 0 || index + count > words.len() {
            return Err(ShaderError::InvalidSpirv("Malformed SPIR-V instruction"));
        }
        let a = &words[index + 1..index + count];
        match opcode {
            16 if a.len() >= 5 && a[1] == 17 => locals = Some([a[2], a[3], a[4]]),
            71 if a.len() >= 3 && a[1] == 33 => {
                bindings.insert(a[0], a[2]);
            }
            71 if a.len() >= 3 && a[1] == 34 => {
                sets.insert(a[0], a[2]);
            }
            32 if a.len() >= 3 => {
                pointer_types.insert(a[0], a[2]);
            }
            59 if a.len() >= 3 => {
                variables.insert(a[1], (a[0], a[2]));
            }
            22 if a.len() >= 2 && a[1] == 32 => {
                float_types.insert(a[0]);
            }
            25 if a.len() >= 8 => {
                image_types.insert(a[0], (a[6], a[7], a[1], a[2], a[4], a[5]));
            }
            _ => {}
        }
        index += count;
    }
    if pass.manifest.stage == "compute" && !vertex && locals != Some(pass.manifest.workgroup) {
        return Err(ShaderError::ShaderInterface(format!(
            "Custom {} workgroup manifest {:?} differs from compiled shader {:?}",
            pass.id, pass.manifest.workgroup, locals
        )));
    }
    let images: Vec<_> = pass
        .manifest
        .inputs
        .iter()
        .filter(|s| s.format != "scene")
        .collect();
    let material_input = usize::from(pass.manifest.scene_materials);
    let expected = images.len()
        + material_input
        + if pass.manifest.stage == "compute" && !vertex {
            pass.manifest.outputs.len()
        } else {
            0
        };
    let state = pass.state().filter(|_| !vertex);
    let mut private_bindings = std::collections::BTreeSet::new();
    for (id, binding) in &bindings {
        let state_resource = state.and_then(|state| {
            state
                .bindings()
                .find_map(|(slot, resource)| (slot == *binding).then_some(resource))
        });
        if sets.get(id) != Some(&0) || (*binding as usize >= expected && state_resource.is_none()) {
            return Err(ShaderError::ShaderInterface(format!(
                "Pass {} shader binding set={:?}, binding={} outside declared resources",
                pass.id,
                sets.get(id),
                binding
            )));
        }
        if let Some(resource) = state_resource {
            if !private_bindings.insert(*binding) {
                return Err(ShaderError::ShaderInterface(format!(
                    "Pass {} reuses declared state binding {binding}",
                    pass.id
                )));
            }
            if resource == StateResource::StorageBuffer {
                if !variables.get(id).is_some_and(|(_, class)| *class == 12) {
                    return Err(ShaderError::ShaderInterface(format!(
                        "Pass {} state binding {binding} needs a storage buffer",
                        pass.id
                    )));
                }
                continue;
            }
        }
        let type_id = variables
            .get(id)
            .and_then(|(pointer, _)| pointer_types.get(pointer))
            .ok_or(ShaderError::ShaderInterface(
                "Shader resource is not a declared image".into(),
            ))?;
        let (sampled, format, component, dimension, arrayed, multisampled) = image_types
            .get(type_id)
            .ok_or(ShaderError::ShaderInterface(
                "Only typed texture resources are supported by the 0.2 Custom manifest".into(),
            ))?;
        if !float_types.contains(component)
            || *dimension != 1
            || *arrayed != 0
            || *multisampled != 0
        {
            return Err(ShaderError::ShaderInterface(
                "Manifest resources require floating-point, 2D, single-layer, single-sample images"
                    .into(),
            ));
        }
        let output = state_resource
            .map_or(*binding as usize >= images.len() + material_input, |kind| {
                kind == StateResource::StorageImage
            });
        if *sampled != if output { 2 } else { 1 } {
            return Err(ShaderError::ShaderInterface(
                "Compiled HLSL sampled/storage image type conflicts with declared access".into(),
            ));
        }
        if output {
            if state_resource.is_some() {
                if *format != 1 {
                    return Err(ShaderError::ShaderInterface(
                        "TAA history requires rgba32f".into(),
                    ));
                }
                continue;
            }
            let spec = &pass.manifest.outputs[*binding as usize - images.len()];
            let expected_format = match spec.format.as_str() {
                "rgba32float" => 1,
                "rgba8unorm" => 4,
                "r32float" => 3,
                _ => {
                    return Err(ShaderError::ShaderInterface(
                        "Unsupported SPIR-V image format".into(),
                    ));
                }
            };
            if *format != expected_format {
                return Err(ShaderError::ShaderInterface(format!(
                    "Output {} image format decoration {} differs from manifest {}; use [[vk::image_format(...)]]",
                    spec.name, format, spec.format
                )));
            }
        }
    }
    let expected_private_count = state.map_or(0, |state| state.bindings().count());
    if private_bindings.len() != expected_private_count {
        return Err(ShaderError::ShaderInterface(format!(
            "Pass {} lacks declared state resources",
            pass.id
        )));
    }
    if pass.manifest.stage == "compute" && !vertex {
        for binding in images.len()..expected {
            if !bindings.values().any(|b| *b == binding as u32) {
                return Err(ShaderError::ShaderInterface(format!(
                    "Pass {} declared output binding {binding} is not used by compiled shader",
                    pass.id
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod dependency_tests {
    use super::*;

    #[test]
    fn ssao_compilation_preserves_precise_arithmetic() {
        let Some(_guard) = crate::verification::requires(&[crate::verification::Capability::Dxc])
        else {
            return;
        };
        let source = Source::Ssao.text();
        let artifact = compile_hlsl(source, "main", "cs_6_0").unwrap();
        let mut protected = BTreeSet::new();
        let mut arithmetic = Vec::new();
        let mut cursor = 5;
        while cursor < artifact.words.len() {
            let instruction = artifact.words[cursor];
            let count = (instruction >> 16) as usize;
            let opcode = instruction & 0xffff;
            assert!(count > 0 && cursor + count <= artifact.words.len());
            let operands = &artifact.words[cursor + 1..cursor + count];
            // OpDecorate NoContraction and the arithmetic whose evaluation may
            // otherwise change between executions on identical SSAO inputs.
            if opcode == 71 && operands.len() == 2 && operands[1] == 42 {
                protected.insert(operands[0]);
            }
            if matches!(opcode, 129 | 131 | 133 | 136 | 142 | 148) {
                arithmetic.push(operands[1]);
            }
            cursor += count;
        }
        assert!(!arithmetic.is_empty(), "SSAO must contain arithmetic");
        for result in arithmetic {
            assert!(
                protected.contains(&result),
                "SSAO result %{result} allows contraction"
            );
        }
    }

    pub(super) fn eol_fixture(label: &str) -> PathBuf {
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let root = parent.join(format!(
            "module-hlsl-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn root_eol_identity_preserves_content_entry_profile_and_lone_cr() {
        let absent = std::env::temp_dir().join("module-hlsl-eol-no-root-needed");
        let lf = "// root comment\n#define GAIN (1 + \\\n2)\nfloat gain = GAIN;\n";
        let crlf = lf.replace('\n', "\r\n");
        let mixed = lf.replacen('\n', "\r\n", 1);
        let fingerprint = dependency_fingerprint_at(&absent, lf).unwrap();
        let key = shader_key(&absent, lf, "main", "cs_6_0").unwrap();
        for source in [crlf.as_str(), mixed.as_str()] {
            assert_eq!(
                dependency_fingerprint_at(&absent, source).unwrap(),
                fingerprint
            );
            assert_eq!(shader_key(&absent, source, "main", "cs_6_0").unwrap(), key);
        }
        for source in [lf.replace("1 +", "3 +"), lf.replacen('\n', "\r", 1)] {
            assert_ne!(
                dependency_fingerprint_at(&absent, &source).unwrap(),
                fingerprint
            );
            assert_ne!(shader_key(&absent, &source, "main", "cs_6_0").unwrap(), key);
        }
        assert_ne!(shader_key(&absent, lf, "other", "cs_6_0").unwrap(), key);
        assert_ne!(shader_key(&absent, lf, "main", "ps_6_0").unwrap(), key);
    }

    #[test]
    fn root_eol_identity_keeps_nested_include_bytes_and_old_mtime_changes_exact() {
        let root = eol_fixture("includes");
        std::fs::create_dir_all(root.join("assets/gpu/sub")).unwrap();
        std::fs::write(
            root.join("assets/gpu/shared.hlsli"),
            "#include \"sub/gain.hlsli\"\n",
        )
        .unwrap();
        let include = root.join("assets/gpu/sub/gain.hlsli");
        std::fs::write(&include, "float gain = 0.2;\n").unwrap();
        let before_time = std::fs::metadata(&include).unwrap().modified().unwrap();
        let lf = "// root\n#include \"shared.hlsli\"\n";
        let first = dependency_fingerprint_at(&root, lf).unwrap();
        let key = shader_key(&root, lf, "main", "cs_6_0").unwrap();
        // Fixed v1 filename, computed independently from the framed root,
        // resolved include paths and bytes, entry point and target profile.
        assert_eq!(
            key.to_string(),
            "v1-b3d8f2c3169154c6c689f5388112693beb11cb0ab4c7436363912fd0b8c56e18"
        );
        assert_eq!(
            dependency_fingerprint_at(&root, &lf.replace('\n', "\r\n")).unwrap(),
            first
        );
        assert_eq!(
            shader_key(&root, &lf.replace('\n', "\r\n"), "main", "cs_6_0").unwrap(),
            key
        );
        std::fs::write(&include, "float gain = 0.8;\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&include)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(before_time))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&include).unwrap().modified().unwrap(),
            before_time
        );
        assert_ne!(dependency_fingerprint_at(&root, lf).unwrap(), first);
        assert_ne!(shader_key(&root, lf, "main", "cs_6_0").unwrap(), key);
        std::fs::write(&include, "float gain = 0.2;\r\n").unwrap();
        assert_ne!(
            dependency_fingerprint_at(&root, lf).unwrap(),
            first,
            "Included EOL bytes remain exact"
        );
        assert_ne!(shader_key(&root, lf, "main", "cs_6_0").unwrap(), key);
        std::fs::write(&include, "float gain = 0.2;\n").unwrap();
        assert_eq!(dependency_fingerprint_at(&root, lf).unwrap(), first);
        assert_eq!(shader_key(&root, lf, "main", "cs_6_0").unwrap(), key);
        assert_eq!(root.canonicalize().unwrap(), root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cached_and_sealed_lookups_do_not_call_the_shader_compiler() {
        struct FixtureCompiler(std::cell::Cell<usize>);

        impl ShaderCompiler for FixtureCompiler {
            fn compile_file(
                &self,
                _root: &Path,
                input: &Path,
                output: &Path,
                entry: &str,
                profile: &str,
            ) -> Result<String, ShaderError> {
                assert_eq!(std::fs::read_to_string(input).unwrap(), "// authored\r\n");
                assert_eq!((entry, profile), ("main", "cs_6_0"));
                self.0.set(self.0.get() + 1);
                let bytes: Vec<_> = [0x0723_0203_u32, 0, 0, 1, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect();
                std::fs::write(output, bytes).unwrap();
                Ok("Fixture compiler".into())
            }
        }

        let root = eol_fixture("compiler-cache");
        let compiler = FixtureCompiler(std::cell::Cell::new(0));
        let source = "// authored\r\n";
        let key = shader_key(&root, source, "main", "cs_6_0").unwrap();
        let compile = || compile_cached_at(&compiler, &root, source, "main", "cs_6_0");
        let first = compile().unwrap();
        assert_eq!(first.diagnostics, "Fixture compiler");
        assert_eq!(compile().unwrap().diagnostics, "Cached SPIR-V");

        let sealed = root.join(".spirv");
        std::fs::create_dir(&sealed).unwrap();
        assert!(matches!(compile(), Err(ShaderError::Manifest(_))));
        let name = format!("{key}.spv");
        std::fs::copy(
            root.join(".work/shader-cache").join(&name),
            sealed.join(name),
        )
        .unwrap();
        assert!(matches!(compile(), Err(ShaderError::Manifest(_))));
        let mut catalog = Catalog::default();
        let request = Request::Fixed(LIGHT_GRID);
        let bytes = std::fs::read(sealed.join(format!("{key}.spv"))).unwrap();
        catalog.bind(request, key.to_string(), &bytes).unwrap();
        catalog.write(&root).unwrap();
        let reader = Shaders::new(&root).unwrap();
        assert_eq!(reader.fixed(LIGHT_GRID).unwrap().words, first.words);
        assert!(reader.fixed(RESIDENT_VERTEX).is_err());
        assert_eq!(compiler.0.get(), 1);
        assert_eq!(root.canonicalize().unwrap(), root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn genuine_dxc_shader_sealed_lookup_accepts_root_eol_only_without_fallback() {
        crate::requires_capabilities!(Dxc);
        let package = eol_fixture("sealed");
        let source = format!(
            "// unique fixture {}\n[[vk::binding(0,0)]] RWStructuredBuffer<uint> result;\n#define VALUE (1u + \\\n2u)\n[numthreads(1,1,1)] void main(uint3 id : SV_DispatchThreadID) {{ result[0] = VALUE; }}\n",
            package.file_name().unwrap().to_string_lossy()
        );
        let compiler_root = resource_root();
        let compiled = compile_hlsl_at(&compiler_root, &source, "main", "cs_6_0").unwrap();
        assert_ne!(compiled.diagnostics, "Cached SPIR-V");
        assert_ne!(compiled.diagnostics, "Precompiled Player SPIR-V");
        let key = shader_key(&package, &source, "main", "cs_6_0").unwrap();
        let sealed = package.join(".spirv");
        std::fs::create_dir(&sealed).unwrap();
        let artifact = sealed.join(format!("{key}.spv"));
        let bytes: Vec<_> = compiled
            .words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        std::fs::write(&artifact, &bytes).unwrap();
        let dxc_before = shader_performance().dxc_invocations;
        let shader = Shader {
            program: "Test",
            source: "",
            entry: "main",
            profile: "cs_6_0",
        };
        let mut catalog = Catalog::default();
        catalog
            .bind(Request::Fixed(shader), key.to_string(), &bytes)
            .unwrap();
        catalog.write(&package).unwrap();
        let reader = Shaders::new(&package).unwrap();
        for text in [
            &source,
            &source.replace('\n', "\r\n"),
            &source.replacen('\n', "\r\n", 1),
        ] {
            assert_eq!(
                shader_key(&compiler_root, text, "main", "cs_6_0").unwrap(),
                key
            );
            assert!(compile_hlsl_at(&package, text, "main", "cs_6_0").is_err());
        }
        let loaded = reader.fixed(shader).unwrap();
        assert_eq!(loaded.words, compiled.words);
        assert_eq!(loaded.diagnostics, "Precompiled Player SPIR-V");
        let mut damaged = bytes.clone();
        *damaged.last_mut().unwrap() ^= 1;
        std::fs::write(&artifact, damaged).unwrap();
        assert!(
            reader
                .fixed(shader)
                .unwrap_err()
                .to_string()
                .contains("damaged")
        );
        std::fs::remove_file(&artifact).unwrap();
        assert!(
            reader
                .fixed(shader)
                .unwrap_err()
                .to_string()
                .contains("re-export")
        );
        // Like the native GPU checks, run this global-counter delta serially.
        assert_eq!(shader_performance().dxc_invocations, dxc_before);
        assert!(
            !package.join(".work").exists(),
            "A sealed lookup must not enter compiler/cache fallback"
        );
        assert_eq!(package.canonicalize().unwrap(), package);
        std::fs::remove_dir_all(package).unwrap();
    }

    #[test]
    fn native_dxc_discovery_is_deterministic_and_missing_tool_is_actionable() {
        let root = std::env::temp_dir().join(format!(
            "module-engine-dxc-discovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let error = resolve_dxc_at(&root, None, None).unwrap_err();
        assert!(error.to_string().contains("No native DXC compiler"));
        assert!(error.to_string().contains("MODULE_ENGINE_DXC"));
        assert!(
            error
                .to_string()
                .contains("Precompiled Player shaders do not require DXC")
        );
        let candidate = bundled_dxc_candidates(&root).remove(0);
        assert_eq!(
            candidate.file_name().unwrap(),
            if cfg!(windows) { "dxc.exe" } else { "dxc" }
        );
        std::fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        // Selection fixture only, not a compiler invocation or Linux runtime proof.
        std::fs::write(&candidate, b"\x7fELFfixture").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(resolve_dxc_at(&root, None, None).unwrap(), candidate);
        let explicit = root.join(if cfg!(windows) {
            "explicit.exe"
        } else {
            "explicit"
        });
        std::fs::copy(&candidate, &explicit).unwrap();
        assert_eq!(
            resolve_dxc_at(&root, Some(explicit.as_os_str()), None).unwrap(),
            explicit
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_dxc_rejects_pe_and_non_executable_files_and_uses_child_local_libraries() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("module-engine-dxc-linux-{}", std::process::id()));
        let compiler = root.join("tools/dxc/bin/dxc");
        std::fs::create_dir_all(compiler.parent().unwrap()).unwrap();
        std::fs::create_dir_all(root.join("tools/dxc/lib")).unwrap();
        std::fs::write(&compiler, b"MZWindowsExecutable").unwrap();
        std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            validate_native_dxc(&compiler)
                .unwrap_err()
                .to_string()
                .contains("ELF")
        );
        let error = resolve_dxc_at(&root, Some(compiler.as_os_str()), None).unwrap_err();
        assert!(error.to_string().contains("MODULE_ENGINE_DXC"));
        assert!(error.to_string().contains("not Windows dxc.exe"));
        std::fs::write(&compiler, b"\x7fELFfixture").unwrap();
        std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            validate_native_dxc(&compiler)
                .unwrap_err()
                .to_string()
                .contains("not executable")
        );
        let broken_path = std::env::join_paths([compiler.parent().unwrap()]).unwrap();
        let configured = std::ffi::OsStr::new("dxc");
        let error = resolve_dxc_at(&root, Some(configured), Some(&broken_path)).unwrap_err();
        assert!(
            !error.dxc_unavailable(),
            "an invalid configured executable must fail"
        );

        std::fs::set_permissions(&compiler, std::fs::Permissions::from_mode(0o755)).unwrap();
        let flat_compiler = root.join("tools/dxc/dxc");
        std::fs::copy(&compiler, &flat_compiler).unwrap();
        for native_compiler in [&compiler, &flat_compiler] {
            let command = dxc_command(native_compiler).unwrap();
            let library_path = command
                .get_envs()
                .find(|(key, _)| *key == "LD_LIBRARY_PATH")
                .unwrap()
                .1
                .unwrap();
            assert_eq!(
                std::env::split_paths(library_path).next().unwrap(),
                root.join("tools/dxc/lib"),
                "native library path for {}",
                native_compiler.display()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn source_without_includes_needs_no_filesystem_root() {
        let absent = std::env::temp_dir().join("module-engine-no-root-needed-for-inline-hlsl");
        let first =
            dependency_fingerprint_at(&absent, "// #include BAD\nfloat gain = 0.2;").unwrap();
        assert_ne!(
            first,
            dependency_fingerprint_at(&absent, "float gain = 0.8;").unwrap()
        );
        assert!(
            dependency_fingerprint_at(&absent, "#include MISSING")
                .unwrap_err()
                .to_string()
                .contains("macro include")
        );
        assert!(dependency_fingerprint_at(&absent, "#include \"missing.hlsli\"").is_err());
    }
    #[test]
    fn recursive_content_roots_comments_cycles_and_angle_resolution() {
        let root =
            std::env::temp_dir().join(format!("module-engine-hlsl-roots-{}", std::process::id()));
        std::fs::create_dir_all(root.join("assets/gpu/sub")).unwrap();
        std::fs::write(
            root.join("assets/gpu/shared.hlsli"),
            "#include \"sub/weight.hlsli\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("assets/gpu/sub/weight.hlsli"),
            "#include \"../shared.hlsli\"\nfloat gain = 0.2;\n",
        )
        .unwrap();
        std::fs::write(root.join("shared.hlsli"), "float shadowed = 99.;\n").unwrap();
        let source =
            "\u{feff}/* #include MISSING */\n// #include \"absent\"\n# include <shared.hlsli>\n";
        let first = dependency_fingerprint_at(&root, source).unwrap();
        std::fs::write(root.join("shared.hlsli"), "float shadowed = 12.;\n").unwrap();
        assert_eq!(
            dependency_fingerprint_at(&root, source).unwrap(),
            first,
            "DXC assets/gpu root must take priority"
        );
        std::fs::write(
            root.join("assets/gpu/sub/weight.hlsli"),
            "#include \"../shared.hlsli\"\nfloat gain = 0.8;\n",
        )
        .unwrap();
        assert_ne!(
            dependency_fingerprint_at(&root, source).unwrap(),
            first,
            "Nested bytes must affect fingerprint despite cycle"
        );
        std::fs::write(
            root.join("assets/gpu/shared.hlsli"),
            "#include <sub/weight.hlsli>\n",
        )
        .unwrap();
        assert!(
            dependency_fingerprint_at(&root, source).is_ok(),
            "Angle include uses explicit assets/gpu root"
        );
        std::fs::write(
            root.join("assets/gpu/sub/local.hlsli"),
            "float local_value = 1.;\n",
        )
        .unwrap();
        std::fs::write(
            root.join("assets/gpu/sub/weight.hlsli"),
            "#include <local.hlsli>\n",
        )
        .unwrap();
        assert!(
            dependency_fingerprint_at(&root, source)
                .unwrap_err()
                .to_string()
                .contains("missing"),
            "Nested angle include must not accidentally search local parent"
        );
        for unsupported in [
            "#include HEADER\n",
            "#include \"absent.hlsli\"\n",
            "#include \"C:/outside.hlsli\"\n",
            "#include \"../../outside.hlsli\"\n",
        ] {
            assert!(
                dependency_fingerprint_at(&root, unsupported).is_err(),
                "Dependency gaps require an explicit error: {unsupported}"
            );
        }
    }
}
