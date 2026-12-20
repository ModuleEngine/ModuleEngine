//! Standalone game export: runtime executable, authored data, assets and compiled code.
use crate::game_host::script_ids;
use module_engine_content::ContentLibrary;
use module_engine_core::GraphDocument;
use module_engine_project::{AssetManifest, hash_file, resolve_relative};
use module_engine_script::{ScriptCompiler, ScriptInput};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub use module_engine_player::package::PlayerManifest;
use module_engine_player::package::{PLAYER_EXECUTABLE, native_platform};

#[cfg(test)]
pub(crate) fn selected_features(
    document: &GraphDocument,
    backend: &Path,
) -> Result<BTreeSet<String>, String> {
    selected_features_at(document, backend, None)
}

pub(crate) fn selected_features_at(
    document: &GraphDocument,
    backend: &Path,
    asset_root: Option<&Path>,
) -> Result<BTreeSet<String>, String> {
    let composition = crate::host::composition_at(backend)?;
    crate::engine_profiles::validate(document, backend)?;
    let mut features = module_engine_player::native_features::installed_native_features()?
        .select_document(document, &composition)?;
    if let Some(asset_root) = asset_root
        && composition.animation.default_solver().is_some()
        && !features.contains("animation-gltf")
        && needs_legacy_animation(document, backend, asset_root)?
    {
        features.insert("animation-gltf".into());
    }
    let subset = module_engine_player::composition_for_features(backend, &features)?;
    module_engine_project::EngineProfile::from_document(document)?.validate_with_sdk(
        document,
        &subset,
        Some(&module_engine_core::SdkIdentity::current()),
    )?;
    validate_selected_document(document, &subset)?;
    Ok(features)
}
/// A legacy mesh keeps autoplay if the imported model has an applicable clip.
fn needs_legacy_animation(
    document: &GraphDocument,
    backend: &Path,
    asset_root: &Path,
) -> Result<bool, String> {
    let entities = crate::host::active_game_entities_at(document, backend)?;
    let mut references = BTreeSet::new();
    for entity in &entities {
        if let Some(mesh) = entity.components.get("mesh")
            && let Some(path) = mesh.get("path").and_then(serde_json::Value::as_str)
            && mesh
                .get(module_engine_core::MESH_ANIMATION_KEY)
                .and_then(|animation| animation.get("solver"))
                .is_none()
        {
            references.insert(path);
        }
    }
    if references.is_empty() {
        return Ok(false);
    }
    let manifest = AssetManifest::from_value(&document.asset_manifest)?;
    let mut content = ContentLibrary::new(asset_root)?;
    content.set_asset_paths(manifest.asset_paths());
    for reference in references {
        if content
            .load_model(reference)?
            .animation_clips()
            .iter()
            .any(module_engine_core::PoseClip::applicable)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_selected_document(
    document: &GraphDocument,
    composition: &module_engine_core::CompositionContext,
) -> Result<(), String> {
    let errors = composition
        .validate_document(document)
        .into_iter()
        .filter(|diagnostic| diagnostic.severity == module_engine_core::Severity::Error)
        .map(|diagnostic| diagnostic.message)
        .collect::<Vec<_>>();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
#[cfg(test)]
pub fn native_feature_key(document: &GraphDocument, backend: &Path) -> Result<String, String> {
    Ok(selected_features(document, backend)?
        .into_iter()
        .collect::<Vec<_>>()
        .join("-"))
}
/// Team data may add/remove cues without changing its frozen audio system.
/// Deliver both exact native variants on hosts that implement audio. A host
/// without playback may package only projects that explicitly request no audio.
#[cfg(test)]
pub fn team_feature_sets(
    document: &GraphDocument,
    backend: &Path,
) -> Result<Vec<BTreeSet<String>>, String> {
    team_feature_sets_at(document, backend, None)
}

fn team_feature_sets_at(
    document: &GraphDocument,
    backend: &Path,
    asset_root: Option<&Path>,
) -> Result<Vec<BTreeSet<String>>, String> {
    let base = selected_features_at(document, backend, asset_root)?;
    require_native_service_support(&base)?;
    let activity = crate::host::composition_at(backend)?.activity(document)?;
    let mut variants = if activity.modules.contains("game.audio")
        && module_engine_host_services::WAV_PLAYBACK_SUPPORTED
    {
        let mut without = base.clone();
        without.remove("audio");
        let mut with = base;
        with.insert("audio".into());
        vec![without, with]
    } else {
        vec![base]
    };
    // Team may place/replace models from its asset library. Deliver the two
    // native glTF variants without granting a different procedural composition.
    if asset_root.is_some()
        && activity.components.contains("mesh")
        && module_engine_player::compiled_features().contains("animation-gltf")
    {
        let alternatives = variants
            .iter()
            .cloned()
            .map(|mut features| {
                if !features.remove("animation-gltf") {
                    features.insert("animation-gltf".into());
                }
                features
            })
            .collect::<Vec<_>>();
        variants.extend(alternatives);
        let without_extensions = variants
            .iter()
            .filter_map(|features| {
                let mut alternative = features.clone();
                alternative
                    .remove("animation-solvers")
                    .then_some(alternative)
            })
            .collect::<Vec<_>>();
        variants.extend(without_extensions);
        variants.sort();
    }
    Ok(variants)
}
pub fn team_player_variants(
    document: &GraphDocument,
    backend: &Path,
    asset_root: &Path,
) -> Result<Vec<(String, PathBuf)>, String> {
    team_feature_sets_at(document, backend, Some(asset_root))?
        .into_iter()
        .map(|features| {
            let key = features.iter().cloned().collect::<Vec<_>>().join("-");
            Ok((key, build_native_player_variant(backend, features)?))
        })
        .collect()
}
fn build_native_player_variant(
    backend: &Path,
    features: BTreeSet<String>,
) -> Result<PathBuf, String> {
    require_native_service_support(&features)?;
    module_engine_player::composition_for_features(backend, &features)?;
    let key = features.iter().cloned().collect::<Vec<_>>().join("-");
    let prebuilt = backend.join("players").join(&key).join(PLAYER_EXECUTABLE);
    if prebuilt.is_file() {
        let manifest: crate::distribution::PackageManifest = serde_json::from_slice(
            &fs::read(backend.join(crate::distribution::MANIFEST_NAME))
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let relative = format!("players/{key}/{PLAYER_EXECUTABLE}");
        if manifest.backend_files.get(&relative) != Some(&hash_file(&prebuilt)?) {
            return Err("Prebuilt Player is not covered by the checked backend inventory".into());
        }
        return Ok(prebuilt);
    }
    if !backend.join("crates/player/Cargo.toml").is_file() {
        return Err(format!(
            "This installation lacks the '{key}' native Player; rebuild the Team package from Full sources"
        ));
    }
    let build_root = native_cache_root(backend, "player-build");
    let compiler = ScriptCompiler::new(backend.into(), build_root.clone());
    let target = native_cache_root(backend, "player-native-target");
    build_native_player_snapshot(&compiler, backend, &target, &features, &build_root, &key)
}

fn native_player_build_lease(build_root: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(build_root).map_err(|e| e.to_string())?;
    // One shared dependency target; serialize build + immutable snapshot creation
    // across exporting editor/CLI processes. Windows closes this lease on crash.
    #[cfg(windows)]
    let lease = {
        use std::os::windows::fs::OpenOptionsExt;
        let started = std::time::Instant::now();
        loop {
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(build_root.join("build.lock"))
            {
                Ok(file) => break file,
                Err(error)
                    if error.raw_os_error() == Some(32)
                        && started.elapsed() < std::time::Duration::from_secs(600) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(error) => return Err(format!("Native Player build lease: {error}")),
            }
        }
    };
    // Cargo serializes compilation, but its lock ends before we hash/copy the
    // result. Hold our own lease through immutable snapshot publication too.
    #[cfg(unix)]
    let lease = {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(build_root.join("build.lock"))
            .map_err(|error| format!("Native Player build lease: {error}"))?;
        let started = std::time::Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => break file,
                Err(fs::TryLockError::WouldBlock)
                    if started.elapsed() < std::time::Duration::from_secs(600) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(error) => return Err(format!("Native Player build lease: {error}")),
            }
        }
    };
    Ok(lease)
}

fn build_native_player_snapshot(
    compiler: &ScriptCompiler,
    backend: &Path,
    target: &Path,
    features: &BTreeSet<String>,
    build_root: &Path,
    key: &str,
) -> Result<PathBuf, String> {
    let _build_lease = native_player_build_lease(build_root)?;
    let executable = build_native_player_product(
        compiler,
        backend,
        target,
        features,
        &build_root.join(format!("{key}.log")),
    )?;
    let snapshot = build_root
        .join(key)
        .join(hash_file(&executable)?)
        .join(PLAYER_EXECUTABLE);
    if !snapshot.is_file() {
        fs::create_dir_all(snapshot.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::copy(&executable, &snapshot).map_err(|e| e.to_string())?;
    }
    if hash_file(&snapshot)? != hash_file(&executable)? {
        return Err("Native Player snapshot integrity mismatch".into());
    }
    Ok(snapshot)
}

fn native_player_command(
    compiler: &ScriptCompiler,
    binary: &Path,
    backend: &Path,
) -> std::process::Command {
    let mut command = std::process::Command::new(binary);
    command.current_dir(backend);
    if let Some(path) = &compiler.cargo_home {
        command.env("CARGO_HOME", path);
    }
    if let Some(path) = &compiler.rustc_binary {
        command.env("RUSTC", path);
    }
    if let Some(path) = &compiler.rustup_home {
        command.env("RUSTUP_HOME", path);
    }
    if let Some(toolchain) = &compiler.rustup_toolchain {
        command.env("RUSTUP_TOOLCHAIN", toolchain);
    }
    command.env("CARGO_INCREMENTAL", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    command
}

/// Cargo paths and HOST/TARGET proof are shared with Custom. Keep the caller's
/// build lease alive until its immutable snapshot has been verified.
fn build_native_player_product(
    compiler: &ScriptCompiler,
    backend: &Path,
    target: &Path,
    features: &BTreeSet<String>,
    log_path: &Path,
) -> Result<PathBuf, String> {
    use module_engine_script::cargo_build::{Collector, Selector, native_host};
    let cargo = compiler
        .cargo_binary
        .as_deref()
        .unwrap_or_else(|| Path::new("cargo"));
    let rustc = compiler
        .rustc_binary
        .as_deref()
        .unwrap_or_else(|| Path::new("rustc"));
    let version = native_player_command(compiler, rustc, backend)
        .arg("-vV")
        .output()
        .map_err(|error| format!("Player rustc probe: {error}"))?;
    if !version.status.success() {
        return Err(format!(
            "Player rustc probe failed: {}",
            String::from_utf8_lossy(&version.stderr)
        ));
    }
    let host = native_host(&String::from_utf8_lossy(&version.stdout))
        .map_err(|error| error.to_string())?;
    let metadata = native_player_command(compiler, cargo, backend)
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version=1",
        ])
        .output()
        .map_err(|error| format!("Player Cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(format!(
            "Player Cargo metadata failed: {}",
            String::from_utf8_lossy(&metadata.stderr)
        ));
    }
    let selector = Selector::workspace_binary(
        &String::from_utf8_lossy(&metadata.stdout),
        &backend.join("crates/player/Cargo.toml"),
        "module-engine-player",
        "module-engine-player",
    )
    .map_err(|error| error.to_string())?;
    let mut collector = Collector::executable_only(selector);
    let mut command = native_player_command(compiler, cargo, backend);
    command
        .args([
            "build",
            "--offline",
            "--locked",
            "--release",
            "--message-format=json",
            "-p",
            "module-engine-player",
            "--bin",
            "module-engine-player",
            "--no-default-features",
            "--features",
        ])
        .arg(features.iter().cloned().collect::<Vec<_>>().join(","))
        .arg("--target-dir")
        .arg(target);
    use std::io::Read;
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Player Cargo launch: {error}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let diagnostics = std::thread::spawn(move || -> Result<Vec<u8>, std::io::Error> {
        let mut retained = Vec::new();
        let mut buffer = [0_u8; 8192];
        loop {
            let count = stderr.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            let keep = count.min((1024 * 1024_usize).saturating_sub(retained.len()));
            retained.extend_from_slice(&buffer[..keep]);
        }
        Ok(retained)
    });
    let read_result = (|| -> std::io::Result<()> {
        let mut buffer = [0_u8; 8192];
        loop {
            let count = stdout.read(&mut buffer)?;
            if count == 0 {
                return Ok(());
            }
            collector.feed(&buffer[..count]);
        }
    })();
    if read_result.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|error| format!("Player Cargo wait: {error}"));
    let stderr = diagnostics
        .join()
        .map_err(|_| "Player Cargo diagnostics reader failed".to_owned())?
        .map_err(|error| format!("Player Cargo diagnostics: {error}"))?;
    read_result.map_err(|error| format!("Player Cargo output: {error}"))?;
    let output = collector.finish();
    let log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&stderr),
        output.diagnostics()
    );
    fs::write(log_path, &log).map_err(|error| error.to_string())?;
    if !status?.success() {
        return Err(format!("Selected Player build failed: {log}"));
    }
    output
        .executable(&host, target)
        .map_err(|error| format!("Native Player product: {error}"))
}

fn native_cache_root(backend: &Path, directory: &str) -> PathBuf {
    let root = backend.join(".work").join(directory);
    // A Windows checkout can also be used through WSL. Keep its already tested
    // Windows cache in place, and isolate non-Windows host Cargo outputs/leases.
    if cfg!(windows) {
        root
    } else {
        root.join(native_platform())
    }
}

/// Feature closure and platform capability are distinct. Never silently remove
/// a requested service to produce a package that only works in its verifier,
/// where external effects are intentionally disabled.
fn require_native_service_support(features: &BTreeSet<String>) -> Result<(), String> {
    if features.contains("audio") && !module_engine_host_services::WAV_PLAYBACK_SUPPORTED {
        return Err(format!(
            "Native Player export requests host service 'audio.wav', but native audio playback is unavailable on {}. Explicitly remove the audio request/cues or choose an Engine profile without this service; the exporter will not change authored data or silently disable sound.",
            std::env::consts::OS
        ));
    }
    Ok(())
}
fn owners_prove_asset_free_sources(document: &GraphDocument) -> bool {
    let owners = module_engine_editor_composition::authoring();
    document
        .custom_sources
        .keys()
        .all(|source| owners.asset_free_source_owner(document, source).is_some())
}

fn prepare_player_assets(
    document: &mut GraphDocument,
    asset_root: &Path,
    backend: &Path,
) -> Result<(), String> {
    let composition = crate::host::composition_at(backend)?;
    if let Some(game) = &document.game
        && !script_ids(game, &composition.modules).is_empty()
        && owners_prove_asset_free_sources(document)
    {
        // This newly permitted reduction must retain the former Custom export
        // preflight over the entire declared library before dropping any entry.
        // The existing no-scheduled-Custom path still selects only needed assets.
        prepare_files(document, game, asset_root, backend)?;
    }
    select_player_assets(document, backend)
}

fn select_player_assets(document: &mut GraphDocument, backend: &Path) -> Result<(), String> {
    let composition = crate::host::composition_at(backend)?;
    let Some(game) = document.game.as_ref() else {
        return Ok(());
    };
    let mut references = crate::host::component_asset_references(document, backend)?;
    let mut requests = vec![];
    // The preferences slot has no authored assets.
    for contribution in composition
        .systems
        .active_game_contributions(&game.execution)
    {
        requests.extend((contribution.service_requests)(game)?);
    }
    for request in &requests {
        references.extend(request.asset_references.iter().cloned());
    }
    // Keep the established no-scheduled-Custom policy. To extend pruning to an
    // active Custom schedule, every retained source needs a unique owner proof;
    // an unknown scheduled or retained root source keeps the library intact.
    let no_scheduled_custom = script_ids(game, &composition.modules).is_empty();
    if no_scheduled_custom || owners_prove_asset_free_sources(document) {
        let mut manifest = AssetManifest::from_value(&document.asset_manifest)?;
        let paths = references
            .iter()
            .map(|r| manifest.resolve_reference(r))
            .collect::<Result<BTreeSet<_>, _>>()?;
        // Owner evidence only extends removal to unused declared cue WAVs;
        // unrelated author data remains available even to an asset-free worker.
        let cue_paths = game
            .audio_cues
            .values()
            .filter_map(|cue| manifest.resolve_reference(cue).ok())
            .filter(|path| path.to_ascii_lowercase().ends_with(".wav"))
            .collect::<BTreeSet<_>>();
        let mut retained = manifest
            .assets
            .iter()
            .filter(|(id, entry)| {
                (!no_scheduled_custom && !cue_paths.contains(&entry.path))
                    || references.contains(&format!("asset://{id}"))
                    || paths.contains(&entry.path)
            })
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>();
        let mut pending = retained.iter().cloned().collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            for dependency in &manifest.assets[&id].dependencies {
                if !manifest.assets.contains_key(dependency) {
                    return Err(format!("Asset {id}: missing dependency {dependency}"));
                }
                if retained.insert(dependency.clone()) {
                    pending.push(dependency.clone());
                }
            }
        }
        manifest.assets.retain(|id, _| retained.contains(id));
        document.asset_manifest = serde_json::to_value(manifest).map_err(|e| e.to_string())?;
    }
    if !requests
        .iter()
        .any(|request| module_engine_host_services::AUDIO_SERVICE_MANIFEST.matches(&request.id))
    {
        document.game.as_mut().unwrap().audio_cues.clear();
    }
    Ok(())
}

pub fn export(
    document: &GraphDocument,
    asset_root: &Path,
    backend_root: &Path,
    compile_root: &Path,
    destination: &Path,
) -> Result<PathBuf, String> {
    let absolute = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| error.to_string())?
            .join(destination)
    };
    let parent = absolute
        .parent()
        .ok_or("Player destination has no parent")?;
    let name = absolute
        .file_name()
        .ok_or("Player destination has no filename")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let parent = parent.canonicalize().map_err(|error| error.to_string())?;
    let destination = parent.join(name);
    let existing_empty = if destination.exists() {
        if fs::symlink_metadata(&destination)
            .map_err(|error| error.to_string())?
            .file_type()
            .is_symlink()
            || !destination.is_dir()
            || fs::read_dir(&destination)
                .map_err(|error| error.to_string())?
                .next()
                .is_some()
        {
            return Err("Game export needs a new or empty directory".into());
        }
        true
    } else {
        false
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let stage = parent.join(format!(
        ".module-engine-game-export-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&stage).map_err(|error| error.to_string())?;
    let stage = stage.canonicalize().map_err(|error| error.to_string())?;
    let result = export_into_staging(document, asset_root, backend_root, compile_root, &stage)
        .and_then(|_| {
            if existing_empty {
                // remove_dir refuses a racing writer's nonempty directory. It
                // never recursively removes a selected destination.
                fs::remove_dir(&destination).map_err(|error| {
                    format!("Player destination changed before publication: {error}")
                })?;
            }
            publish_new_directory(&stage, &destination)?;
            Ok(destination.clone())
        });
    // Only this operation's freshly created sibling stage may be cleaned up.
    // A failed export never leaves compiled workers/resources at the final path.
    if stage.exists() {
        if stage.parent() != Some(parent.as_path())
            || stage.canonicalize().ok().as_ref() != Some(&stage)
            || !stage.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .starts_with(".module-engine-game-export-")
            })
        {
            return Err("Player staging cleanup path failed ownership check".into());
        }
        if let Err(error) = fs::remove_dir_all(&stage) {
            return Err(format!(
                "{}; staging retained at {}: {error}",
                result
                    .as_ref()
                    .err()
                    .map_or("Player export cleanup failed", String::as_str),
                stage.display()
            ));
        }
    }
    if result.is_err() && existing_empty && !destination.exists() {
        // Restore an explicitly selected empty folder when publication failed;
        // create_dir does not replace a racing file or directory.
        let _ = fs::create_dir(&destination);
    }
    result
}

#[cfg(windows)]
fn publish_new_directory(stage: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, destination: *const u16, flags: u32) -> i32;
    }
    let source: Vec<_> = stage
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target: Vec<_> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // Same-volume rename, write-through, and deliberately NO replace-existing.
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0x0000_0008) } == 0 {
        return Err(format!(
            "Player destination was not published: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn publish_new_directory(stage: &Path, destination: &Path) -> Result<(), String> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(stage.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
    let target =
        CString::new(destination.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
    // Never replace a racing empty directory: exists()+rename() is not atomic
    // on Unix. An unsupported kernel/filesystem fails instead of weakening the
    // established no-replace publication guarantee.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            target.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        if matches!(
            error.raw_os_error(),
            Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
        ) {
            return Err(format!(
                "Player destination filesystem/kernel does not support atomic no-replace directory publication ({error}). Choose a native Linux filesystem such as ext4 instead of this mounted filesystem. Export refused without falling back to replacement."
            ));
        }
        return Err(format!(
            "Player destination was not published atomically without replacement: {error}"
        ));
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn publish_new_directory(stage: &Path, destination: &Path) -> Result<(), String> {
    if destination.exists() {
        return Err("Player destination appeared during export".into());
    }
    fs::rename(stage, destination).map_err(|error| error.to_string())
}

fn export_into_staging(
    document: &GraphDocument,
    asset_root: &Path,
    backend_root: &Path,
    compile_root: &Path,
    destination: &Path,
) -> Result<PathBuf, String> {
    let mut prepared = crate::runtime_delivery::prepare(document, backend_root)?;
    prepare_player_assets(&mut prepared, asset_root, backend_root)?;
    let features = selected_features_at(&prepared, backend_root, Some(asset_root))?;
    require_native_service_support(&features)?;
    let document = &prepared;
    let asset_root = asset_root.canonicalize().map_err(|e| e.to_string())?;
    let backend_root = backend_root.canonicalize().map_err(|e| e.to_string())?;
    let composition = crate::host::composition_at(&backend_root)?;
    let renderer = composition.modules.render_route(document)?.renderer;
    let adapter = composition
        .modules
        .renderer_adapter(&renderer.module)
        .ok_or("Missing renderer delivery adapter")?;
    let delivery = adapter.delivery();
    if delivery.bake_textures && !cfg!(feature = "texture-bake") {
        return Err(
            "This renderer requires an Editor built with --features texture-bake for Player export"
                .into(),
        );
    }
    let game = document
        .game
        .as_ref()
        .ok_or("Project has no authored game")?;
    game.validate_scene_data()?;
    // Validate the complete plan before creating an export directory. Assets
    // belong to the selected project; immutable GPU sources belong to backend.
    let files = prepare_files(document, game, &asset_root, &backend_root)?;
    let destination = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(destination)
    };
    if destination.exists()
        && (!destination.is_dir()
            || fs::read_dir(&destination)
                .map_err(|e| e.to_string())?
                .next()
                .is_some())
    {
        return Err("Game export needs a new or empty directory".into());
    }
    fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
    let destination = destination.canonicalize().map_err(|e| e.to_string())?;
    if asset_root.starts_with(&destination) || backend_root.starts_with(&destination) {
        return Err("Export destination must not contain the source project".into());
    }
    for file in files.values() {
        let target = destination.join(&file.relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut input = fs::File::open(&file.source).map_err(|e| e.to_string())?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        drop(output);
        if hash_file(&destination.join(&file.relative))? != file.hash {
            return Err(format!(
                "Player resource changed during export: {}",
                file.relative
            ));
        }
    }
    let runtimes = module_engine_player::script_runtime_registry()?;
    for id in script_ids(game, &composition.modules) {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("Game script IDs need letters, digits, underscore or dash".into());
        }
        let source = document
            .custom_sources
            .get(&id)
            .ok_or_else(|| format!("Missing Custom source '{id}'"))?;
        runtimes
            .resolve()?
            .prepare(ScriptInput::Export {
                sdk: compile_root,
                source,
            })?
            .export_precompiled(&destination.join("scripts").join(id))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(feature = "texture-bake")]
    if delivery.bake_textures {
        let manifest = AssetManifest::from_value(&document.asset_manifest)?;
        let mut content = ContentLibrary::new(&destination)?;
        content.set_asset_paths(manifest.asset_paths());
        content.bake_player_textures(
            &asset_root,
            &crate::host::active_game_entities_at(document, &backend_root)?,
        )?;
    }
    if delivery.shader_cache.is_some() {
        adapter
            .precompile_delivery(renderer, document, &destination)
            .map_err(|error| error.to_string())?;
    }
    let player = build_native_player_variant(&backend_root, features.clone())?;
    fs::copy(player, destination.join(PLAYER_EXECUTABLE)).map_err(|e| e.to_string())?;
    // The binary embeds third-party code whose licenses require these notices.
    for name in crate::distribution::LICENSE_FILES {
        let source = backend_root.join(name);
        if !source.is_file() {
            return Err(format!(
                "Player export requires {name} in the engine package"
            ));
        }
        fs::copy(&source, destination.join(name)).map_err(|e| e.to_string())?;
    }
    fs::write(
        destination.join("project.json"),
        serde_json::to_vec_pretty(&{
            // Player consumes a sealed hydrated projection, not editable sources.
            let mut runtime = document.clone();
            if let Some(game) = &mut runtime.game {
                game.scene_assets.clear();
            }
            runtime
        })
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    fs::write(destination.join("README.txt"),format!("ModuleEngine standalone Player\nLaunch ./{PLAYER_EXECUTABLE}. Rust, Cargo, DXC and engine sources are not required.\nNative platform: {}. Packages are not cross-platform binaries.\nSelected native features: {}\nGameplay and window shortcuts are defined by the selected game. Follow its on-screen controls; use the window Close button to exit.\nAn installed compatible GPU driver is required for GPU rendering; Linux GUI also requires a working Wayland or X11 session and the system runtime libraries used by this native build.\nLicenses: ModuleEngine is MIT OR Apache-2.0 (LICENSE-MIT, LICENSE-APACHE); bundled third-party notices are in THIRD-PARTY-LICENSES.txt.\n",native_platform(),features.iter().cloned().collect::<Vec<_>>().join(", "))).map_err(|e|e.to_string())?;
    let mut files = BTreeSet::new();
    collect_files(&destination, &destination, &mut files)?;
    let hashes = files
        .into_iter()
        .map(|relative| {
            Ok((
                relative.clone(),
                hash_file(&resolve_relative(&destination, &relative)?)?,
            ))
        })
        .collect::<Result<_, String>>()?;
    let manifest = PlayerManifest {
        schema_version: 2,
        native_features: features.into_iter().collect(),
        sdk_data_api_fingerprint: module_engine_core::SDK_DATA_API_FINGERPRINT.into(),
        engine_version: env!("CARGO_PKG_VERSION").into(),
        project: "project.json".into(),
        files: hashes,
        native_platform: Some(native_platform()),
    };
    fs::write(
        destination.join("player.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    // Read from the actual exported root, with no compile root and sealed GPU artifacts.
    validate_package(&destination)?;
    verify_native_player(&destination)?;
    Ok(destination)
}

#[cfg(test)]
fn renderer_requires_shader_cache(
    document: &GraphDocument,
    backend: &Path,
) -> Result<bool, String> {
    let composition = crate::host::composition_at(backend)?;
    let route = composition.modules.render_route(document)?;
    Ok(composition
        .modules
        .renderer_adapter(&route.renderer.module)
        .ok_or("Missing renderer delivery adapter")?
        .delivery()
        .shader_cache
        .is_some())
}

/// Verify the copied binary itself, including its exact feature fingerprint.
/// Output stays outside the sealed artifact. The child never receives a compiler root.
fn verify_native_player(root: &Path) -> Result<(), String> {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let prefix = std::env::temp_dir().join(format!(
        "module-player-verify-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let output_path = prefix.with_extension("stdout");
    let error_path = prefix.with_extension("stderr");
    struct TemporaryLogs([PathBuf; 2]);
    impl Drop for TemporaryLogs {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = fs::remove_file(path);
            }
        }
    }
    let _temporary_logs = TemporaryLogs([output_path.clone(), error_path.clone()]);
    let mut command = Command::new(root.join(PLAYER_EXECUTABLE));
    command
        .arg("--verify-package")
        .arg(root)
        .current_dir(root)
        .stdout(Stdio::from(
            fs::File::create_new(&output_path).map_err(|e| e.to_string())?,
        ))
        .stderr(Stdio::from(
            fs::File::create_new(&error_path).map_err(|e| e.to_string())?,
        ));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Copied Player launch: {e}"))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if started.elapsed() > Duration::from_secs(40) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Copied Player verification exceeded 40 seconds".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let error = fs::read_to_string(&error_path).unwrap_or_default();
    if !status.success() {
        return Err(format!("Copied Player verification failed: {error}"));
    }
    Ok(())
}

#[derive(Debug)]
struct PreparedFile {
    relative: String,
    source: PathBuf,
    hash: String,
}

fn script_directories(
    game: &module_engine_core::GameProject,
    modules: &module_engine_core::ModuleRegistry,
) -> Result<BTreeSet<String>, String> {
    let mut directories = BTreeMap::<String, String>::new();
    for id in script_ids(game, modules) {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("Game script IDs need letters, digits, underscore or dash".into());
        }
        let folded = id.to_ascii_lowercase();
        if let Some(previous) = directories.insert(folded, id.clone())
            && previous != id
        {
            return Err(format!(
                "Player script directories collide on Windows: '{previous}' and '{id}'"
            ));
        }
    }
    Ok(directories
        .into_keys()
        .map(|id| format!("scripts/{id}"))
        .collect())
}

fn reserved_player_path(relative: &str, scripts: &BTreeSet<String>) -> bool {
    let relative = relative.to_lowercase();
    let first = relative.split('/').next().unwrap_or("");
    if matches!(
        first,
        "player.exe"
            | "player"
            | "player.json"
            | "project.json"
            | "readme.txt"
            | "license-mit"
            | "license-apache"
            | "third-party-licenses.txt"
            | ".module-engine-package.json"
            | ".spirv"
            | module_engine_core::PACKAGE_TEXTURE_DIR
            | ".sdk"
            | ".work"
            | ".tools"
            | ".user"
            | ".git"
            | "target"
    ) {
        return true;
    }
    relative == "scripts"
        || scripts
            .iter()
            .any(|folder| relative == *folder || relative.starts_with(&format!("{folder}/")))
}

/// File identities are resolved before any destination is created. A selected
/// project resource root may differ from the native source/backend package.
fn prepare_files(
    document: &GraphDocument,
    game: &module_engine_core::GameProject,
    asset_root: &Path,
    backend_root: &Path,
) -> Result<BTreeMap<String, PreparedFile>, String> {
    let manifest = AssetManifest::from_value(&document.asset_manifest)?;
    let mut library = ContentLibrary::new(asset_root)?;
    library.set_asset_paths(manifest.asset_paths());
    let composition = crate::host::composition_at(backend_root)?;
    let scripts = script_directories(game, &composition.modules)?;
    let environment_active = composition
        .activity(document)?
        .components
        .contains(module_engine_core::ENVIRONMENT_COMPONENT);
    let mut models = vec![];
    let mut assets = BTreeSet::new();
    for reference in crate::host::component_asset_references(document, backend_root)? {
        assets.insert(manifest.resolve_reference(&reference)?);
    }
    for entity in crate::host::active_game_entities_at(document, backend_root)? {
        if let Some(mesh) = entity.components.get("mesh")
            && let Some(path) = mesh.get("path").and_then(|value| value.as_str())
        {
            library.prepare_model(mesh, &composition.animation)?;
            models.push(path.to_owned());
        }
        assets.extend(
            library.material_dependencies(
                entity.components.get("material"),
                entity
                    .components
                    .get(module_engine_core::MATERIAL_ASSET_COMPONENT),
            )?,
        );
        if environment_active {
            library.validate_environment_component(
                entity
                    .components
                    .get(module_engine_core::ENVIRONMENT_COMPONENT),
            )?;
        }
    }
    assets.extend(library.dependencies(models)?);
    for contribution in composition
        .systems
        .active_game_contributions(&game.execution)
    {
        for request in (contribution.service_requests)(game)? {
            for reference in request.asset_references {
                assets.insert(manifest.resolve_reference(&reference)?);
            }
        }
    }
    manifest.verify(asset_root)?;
    assets.extend(manifest.assets.values().map(|e| e.path.clone()));
    let backend = crate::runtime_delivery::shader_dependencies(document, backend_root)?;
    let mut files = BTreeMap::<String, PreparedFile>::new();
    for (root, paths) in [(asset_root, assets), (backend_root, backend)] {
        for path in paths {
            let relative = module_engine_project::normalize_relative(&path)?;
            if reserved_player_path(&relative, &scripts) {
                return Err(format!(
                    "Player generated/control paths cannot be exported as assets: {relative}"
                ));
            }
            let source = resolve_relative(root, &relative)?;
            let hash = hash_file(&source)?;
            let folded = relative.to_lowercase();
            if let Some(previous) = files.get(&folded) {
                if previous.relative != relative || previous.hash != hash {
                    return Err(format!(
                        "Player asset/backend paths or bytes collide: {} and {relative}",
                        previous.relative
                    ));
                }
                continue;
            }
            files.insert(
                folded,
                PreparedFile {
                    relative,
                    source,
                    hash,
                },
            );
        }
    }
    for path in files.keys() {
        let mut ancestors = path.split('/').collect::<Vec<_>>();
        ancestors.pop();
        while !ancestors.is_empty() {
            let directory = ancestors.join("/");
            if files.contains_key(&directory) {
                return Err(format!(
                    "Player export file conflicts with a directory: {directory}"
                ));
            }
            ancestors.pop();
        }
    }
    Ok(files)
}

pub fn validate_package(root: &Path) -> Result<GraphDocument, String> {
    module_engine_player::package::validate_package_metadata(root)
}
fn collect_files(
    root: &Path,
    directory: &Path,
    result: &mut BTreeSet<String>,
) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            if path.is_symlink() {
                return Err("Export directories must not be symbolic links".into());
            }
            collect_files(root, &path, result)?;
        } else if path.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            resolve_relative(root, &relative)?;
            result.insert(relative);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(1);

    fn backend_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap()
    }
    fn fixture() -> PathBuf {
        // Publication tests need the atomic rename guarantees of their native
        // filesystem. A WSL source checkout can live on DrvFS, which rejects
        // RENAME_NOREPLACE; TMPDIR points these disposable cases at native Linux
        // storage without changing the actual backend or weakening export.
        let root = if cfg!(target_os = "linux") {
            std::env::temp_dir()
        } else {
            backend_root().join(".work")
        };
        let folder = root.join(format!(
            "player-plan-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&folder).unwrap();
        folder
    }
    fn no_resource_document() -> GraphDocument {
        let mut document = crate::game_host::demo_document();
        let game = document.game.as_mut().unwrap();
        game.audio_cues.clear();
        for scene in game.scenes.values_mut() {
            for entity in &mut scene.objects {
                entity.components.remove("mesh");
            }
        }
        document
    }

    #[test]
    fn component_codec_corpus_roundtrips_through_editor_source_files() {
        use crate::engine_profiles::{ProfileKind, migration_candidate};
        use module_engine_core::{ComponentValidationContext, EcsWorld, GameEntity};
        use module_engine_project::{ProjectFileState, externalize_scenes};

        // Compare fresh writes as well as saving over the opened source.
        // Retained raw bytes alone could mask a lossy encoder.
        fn run(label: &str, backend: &Path, folder: &Path, initial: GraphDocument) {
            let incoming = folder.join("incoming");
            let outgoing = folder.join("outgoing");
            fs::create_dir_all(&incoming).unwrap();
            fs::create_dir_all(&outgoing).unwrap();
            let source = incoming.join("project.json");
            let state = ProjectFileState::observe(&source, &initial).unwrap();
            crate::project::save_with_source_state(&source, &initial, &state)
                .unwrap_or_else(|error| panic!("{label}: first save: {error}"));
            let loaded = crate::project::read_with_source_state(&source)
                .unwrap_or_else(|error| panic!("{label}: open: {error}"));
            assert_eq!(initial, loaded.document, "{label}: typed authored data");

            let composition = crate::host::composition_at(backend).unwrap();
            assert!(
                composition
                    .validate_document(&loaded.document)
                    .iter()
                    .all(|diagnostic| diagnostic.severity != module_engine_core::Severity::Error),
                "{label}: full document validation"
            );
            let mut files = vec!["project.json"];
            if let Some(game) = &loaded.document.game {
                let activity = composition.activity(&loaded.document).unwrap();
                let assets =
                    module_engine_core::component_asset_paths(&loaded.document.asset_manifest)
                        .unwrap();
                let validation = ComponentValidationContext {
                    scenes: &game.scenes,
                    modules: &activity.modules,
                    asset_paths: Some(&assets),
                    active_components: Some(&activity.components),
                };
                for id in game.scenes.keys() {
                    let entities = game
                        .resolve_scene_with_context(id, &composition.systems, &validation)
                        .unwrap_or_else(|error| panic!("{label}/{id}: {error}"));
                    let expected = serde_json::to_vec(&entities).unwrap();
                    let mut entities: Vec<GameEntity> = serde_json::from_slice(&expected).unwrap();
                    entities.sort_by_key(|entity| entity.object.id);
                    let rebuilt = EcsWorld::from_entities_with_registry(
                        entities.clone(),
                        composition.systems.components(),
                    )
                    .unwrap()
                    .entities_snapshot();
                    assert_eq!(
                        serde_json::to_vec(&entities).unwrap(),
                        serde_json::to_vec(&rebuilt).unwrap(),
                        "{label}/{id}: resolved values after native ECS round-trip"
                    );
                    if let Some(binding) = game.scene_assets.get(id) {
                        files.push(&binding.path);
                    }
                    println!("R1.3 {label}/{id}: {} objects", rebuilt.len());
                }
            } else {
                println!("R1.3 {label}: graph-only");
            }
            let saved = outgoing.join("project.json");
            let state = ProjectFileState::observe(&saved, &loaded.document).unwrap();
            crate::project::save_with_source_state(&saved, &loaded.document, &state)
                .unwrap_or_else(|error| panic!("{label}: fresh save: {error}"));
            let original: Vec<_> = files
                .iter()
                .map(|file| fs::read(incoming.join(file)).unwrap())
                .collect();
            crate::project::save_with_source_state(&source, &loaded.document, &loaded.files)
                .unwrap_or_else(|error| panic!("{label}: unchanged save: {error}"));
            for (file, first) in files.into_iter().zip(original) {
                assert!(
                    first == fs::read(incoming.join(file)).unwrap(),
                    "{label}/{file}: retained source bytes"
                );
                assert!(
                    first == fs::read(outgoing.join(file)).unwrap(),
                    "{label}/{file}: fresh save bytes"
                );
            }
        }

        let backend = backend_root();
        let folder = fixture();
        println!("R1.3 corpus: {}", folder.display());
        let mut example_count = 0;
        for entry in fs::read_dir(backend.join("crates/editor/tests/fixtures/graphs")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read(&path).unwrap();
            let label = path.file_name().unwrap().to_str().unwrap();
            // A user migration must refuse these graphs without publishing a copy.
            let destination = folder.join("rejected").join(label);
            let rejected =
                crate::workspace_files::migrate_copy(&path, &destination, ProfileKind::Neutral);
            assert!(matches!(rejected, Err(ref e) if e.contains("missing game section")));
            assert!(!destination.exists());
            // These archived inputs predate the current format. Exercise the
            // explicit migration decoder and compare writes of its accepted v4
            // state. The checked-in legacy inputs must keep their original bytes.
            let candidate = migration_candidate(&raw, ProfileKind::Neutral, &backend)
                .unwrap_or_else(|error| panic!("{label}: migration: {error}"));
            run(label, &backend, &folder.join(label), candidate.document);
            assert_eq!(fs::read(&path).unwrap(), raw);
            example_count += 1;
        }
        assert_eq!(
            example_count, 4,
            "account for changes to the archived graph corpus"
        );

        let p0 = backend.join("examples/modular-animation/p0");
        let label = "P0 modular animation";
        let loaded = crate::project::read_with_source_state(&p0.join("project.json")).unwrap();
        let copy = folder.join("p0-unchanged");
        let files: Vec<_> = std::iter::once("project.json")
            .chain(
                loaded
                    .document
                    .game
                    .as_ref()
                    .unwrap()
                    .scene_assets
                    .values()
                    .map(|binding| binding.path.as_str()),
            )
            .collect();
        assert_eq!(files.len(), 2, "account for changes to the split example");
        for file in &files {
            let target = copy.join(file);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(p0.join(file), target).unwrap();
        }
        let path = copy.join("project.json");
        let opened = crate::project::read_with_source_state(&path).unwrap();
        crate::project::save_with_source_state(&path, &opened.document, &opened.files).unwrap();
        for file in files {
            assert_eq!(
                fs::read(copy.join(file)).unwrap(),
                fs::read(p0.join(file)).unwrap(),
                "{label}/{file}: checked-in bytes on unchanged save"
            );
        }
        run(
            label,
            &backend,
            &folder.join("p0-canonical"),
            loaded.document,
        );

        let mut configured_physics = crate::game_templates::demo_document();
        let game = configured_physics.game.as_mut().unwrap();
        let scene = game.scenes.get_mut(&game.entry_scene).unwrap();
        let block = scene
            .objects
            .iter_mut()
            .find(|object| object.components.contains_key("physics.collider"))
            .expect("Two Arenas template has a wall collider");
        block.components.insert(
            "physics.rigid_body".into(),
            serde_json::json!({"kind": "fixed", "Future.Body": {"Exact-Key": null}}),
        );
        block.components.get_mut("physics.collider").unwrap()["Future.Shape"] =
            serde_json::json!({"Nested.Key": [null, 1.0]});

        for (label, document) in [
            ("G1 Crate Garden", crate::game_templates::g1_document()),
            ("G2 exact physics payloads", configured_physics),
            (
                "G2 Two Arenas baseline",
                crate::game_templates::demo_document(),
            ),
        ] {
            let document = externalize_scenes(&document, false).unwrap();
            run(label, &backend, &folder.join(label), document);
        }

        let path = backend.join("game-project.json");
        let raw = fs::read(&path).unwrap();
        let candidate = migration_candidate(&raw, ProfileKind::Arpg, &backend).unwrap();
        run(
            "game-project.json (migrated)",
            &backend,
            &folder.join("game-project-v3"),
            externalize_scenes(&candidate.document, false).unwrap(),
        );
        assert_eq!(fs::read(&path).unwrap(), raw);

        let raw = fs::read(backend.join("game-project-v4.json")).unwrap();
        let old_pin = folder.join("old-sdk-pin.json");
        fs::write(&old_pin, &raw).unwrap();
        let error = crate::project::read(&old_pin).unwrap_err();
        assert!(
            error.contains(module_engine_core::SDK_DATA_API_FINGERPRINT),
            "{error}"
        );
        assert_eq!(fs::read(old_pin).unwrap(), raw);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn legacy_game_audio_uses_the_installed_playback_alias_and_host_asset_resolver() {
        use crate::engine_profiles::{ProfileKind, migration_candidate};
        use module_engine_host_services::{
            AUDIO_SERVICE_ID, HostServiceContext, HostServiceRegistry, WAV_SERVICE_ID,
            install_audio,
        };
        let backend = backend_root();
        let raw = fs::read(backend.join("game-project.json")).unwrap();
        let candidate = migration_candidate(&raw, ProfileKind::Arpg, &backend).unwrap();
        let document = candidate.document;
        let game = document.game.as_ref().unwrap();
        let composition = crate::host::composition_at(&backend).unwrap();
        let requests: Vec<_> = composition
            .systems
            .active_game_contributions(&game.execution)
            .into_iter()
            .flat_map(|contribution| (contribution.service_requests)(game).unwrap())
            .collect();
        let mut request = requests
            .into_iter()
            .find(|request| request.id == WAV_SERVICE_ID)
            .unwrap();
        assert_eq!(request.asset_references.len(), 4);
        assert_eq!(request.config["cues"]["hit"], "assets/audio/hit.wav");

        let assets = AssetManifest::from_value(&document.asset_manifest)
            .unwrap()
            .asset_paths();
        let context = HostServiceContext {
            asset_root: &backend,
            asset_paths: &assets,
            resolve_relative: module_engine_project::resolve_relative,
            retired: std::sync::Arc::default(),
        };
        let mut registry = HostServiceRegistry::new();
        install_audio(&mut registry).unwrap();
        assert_eq!(registry.canonical_id(&request.id), AUDIO_SERVICE_ID);
        let mut audio = registry
            .build(std::slice::from_ref(&request), &context, true)
            .unwrap();
        assert_eq!(audio.diagnostics()[WAV_SERVICE_ID]["cues"], 4);
        // Count the legacy cue event with its endpoint disabled.
        audio.set_enabled(false);
        audio
            .consume(&[module_engine_core::GameEvent::new(
                "Sound",
                serde_json::json!({"cue":"hit"}),
            )])
            .unwrap();
        let diagnostics = &audio.diagnostics()[WAV_SERVICE_ID];
        assert_eq!(diagnostics["played"], 1);
        assert_eq!(diagnostics["active_voices"], 0);

        request.config["cues"]["hit"] = serde_json::json!("../hit.wav");
        let rejected = registry
            .build(&[request], &context, true)
            .err()
            .expect("Audio must use the host's in-project asset validation");
        assert!(rejected.contains("Audio cue 'hit'"));
        assert_eq!(fs::read(backend.join("game-project.json")).unwrap(), raw);
    }

    #[test]
    #[ignore = "explicitly migrates a copy of the checked-in v3 game and compiles its worker"]
    fn existing_game_project_save_load_save_keeps_exact_bytes() {
        module_engine_script::requires_offline_sdk!();
        let source = backend_root().join("game-project.json");
        let before = fs::read(&source).unwrap();
        let folder = fixture();
        let path = folder.join("project.json");
        crate::workspace_files::migrate_copy(
            &source,
            &path,
            crate::engine_profiles::ProfileKind::Arpg,
        )
        .unwrap();
        let loaded = crate::project::read_with_source_state(&path).unwrap();
        let paths: Vec<_> = std::iter::once(path.clone())
            .chain(
                loaded
                    .document
                    .game
                    .as_ref()
                    .unwrap()
                    .scene_assets
                    .values()
                    .map(|binding| folder.join(&binding.path)),
            )
            .collect();
        assert!(paths.len() > 1);
        let save = crate::project::save_with_source_state;
        let accepted = save(&path, &loaded.document, &loaded.files).unwrap();
        let first: Vec<_> = paths.iter().map(|file| fs::read(file).unwrap()).collect();
        let reloaded = crate::project::read_with_source_state(&path).unwrap();
        assert_eq!(reloaded.document, loaded.document);
        save(&path, &reloaded.document, &accepted).unwrap();
        for (file, expected) in paths.iter().zip(first) {
            assert_eq!(fs::read(file).unwrap(), expected, "{}", file.display());
        }
        assert_eq!(fs::read(source).unwrap(), before);
        println!("R1.2 existing project: {}", folder.display());
    }

    #[test]
    #[ignore = "builds a native Player and Rust worker from the Full checkout"]
    fn stable_ids_survive_authored_save_player_export_and_rust_ipc() {
        module_engine_script::requires_offline_sdk!();
        use module_engine_core::{
            AuthoredObject, ExecutionGraph, GameProject, GameState, Prefab, SystemNode,
            SystemResource, SystemStage, Transform, WorldKind, WorldObject, demo_document,
        };
        use module_engine_project::{ProjectFileState, externalize_scenes};
        use serde_json::json;

        const TARGET: u64 = 9_007_199_254_740_993;
        const CHILD: u64 = 9_007_199_254_740_994;
        const PREFAB_COLOR: [u8; 4] = [17, 39, 61, 255];
        const SPIN: &str = "example.spin";
        const UNKNOWN: &str = "example.spin.Other";
        const PAYLOAD: &str = r#"{"Exact-Key":{"0":null,"a.b":18446744073709551615},"list":[0,0.0,-0.0,0.5084457492070562],"speed":4.0}"#;
        let backend = backend_root();
        let folder = fixture();
        println!("R1.2 fixture: {}", folder.display());
        let mut document = demo_document(WorldKind::Ecs);
        document.name = "Stable ID boundaries".into();
        let mut game = GameProject::empty();
        game.prefabs.insert(
            "target".into(),
            Prefab {
                color: PREFAB_COLOR,
                components: BTreeMap::from([(SPIN.into(), serde_json::from_str(PAYLOAD).unwrap())]),
            },
        );
        let mut target = AuthoredObject::new(WorldObject {
            id: TARGET,
            parent: None,
            transform: Transform {
                scale: [-0.0, 1.0, 1.0],
                ..Transform::default()
            },
            color: [255; 4],
        });
        target.prefab = Some("target".into());
        target
            .components
            .insert(UNKNOWN.into(), json!({"opaque":true}));
        let mut child = AuthoredObject::new(WorldObject {
            id: CHILD,
            parent: Some(TARGET),
            transform: Transform::default(),
            color: [255; 4],
        });
        child.references.insert("owner".into(), TARGET);
        game.scenes.get_mut("empty").unwrap().objects = vec![child, target];
        game.execution = ExecutionGraph {
            resources: [
                ("world", "GameWorld"),
                ("input", "GameInput"),
                ("events", "GameEvents"),
            ]
            .into_iter()
            .map(|(name, data_type)| SystemResource {
                name: name.into(),
                data_type: data_type.into(),
                external: true,
                initial: json!(null),
            })
            .collect(),
            stages: vec![SystemStage {
                name: "Update".into(),
                nodes: vec![SystemNode {
                    id: "stable-id-probe".into(),
                    module: "custom.rust.update".into(),
                    params: json!({"source_id":"stable-id-probe","components":[SPIN]}),
                    bindings: ["world", "input", "events"]
                        .into_iter()
                        .map(|name| (name.into(), name.into()))
                        .collect(),
                    after: vec![],
                }],
            }],
        };
        document.game = Some(game);
        document.custom_sources.insert(
            "stable-id-probe".into(),
            format!(
                r#"fn update(ctx: &mut ScriptContext) {{
    let child = ctx.object({CHILD}).unwrap();
    let parent = child.parent.unwrap();
    let owner = ctx.reference(child.id, "owner").unwrap();
    assert_eq!(parent, {TARGET});
    assert_eq!(owner, parent);
    assert_eq!(ctx.object(owner).unwrap().color, {PREFAB_COLOR:?});
    assert_eq!(ctx.object(owner).unwrap().transform.scale[0].to_bits(), (-0.0_f32).to_bits());
    let exact = ctx.component_property(owner, "{SPIN}", "Exact-Key").unwrap();
    assert!(exact["0"].is_null());
    assert_eq!(exact["a.b"].as_u64(), Some(u64::MAX));
    assert!(exact.get("a").is_none());
    let list = ctx.component_property(owner, "{SPIN}", "list").unwrap();
    assert!(list[0].is_u64());
    assert!(list[1].is_f64());
    assert_eq!(list[2].as_f64().unwrap().to_bits(), (-0.0_f64).to_bits());
    assert_eq!(list[3].as_f64().unwrap().to_bits(), 0.5084457492070562_f64.to_bits());
    assert_eq!(ctx.component_property(owner, "{SPIN}", "axis").unwrap().as_str(), Some("y"));
    assert!(ctx.component_property(owner, "{SPIN}", "axis.missing").is_none());
    assert!(ctx.component_property(owner, "{UNKNOWN}", "opaque").is_none());
    ctx.set_position(owner, [2.0, 0.0, 0.0]);
}}"#
            ),
        );
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            &backend,
        )
        .unwrap();
        let document = externalize_scenes(&document, false).unwrap();
        let game = document.game.as_ref().unwrap();
        let scene_path = &game.scene_assets["empty"].path;
        let first = folder.join("first");
        let second = folder.join("second");
        for root in [&first, &second] {
            fs::create_dir(root).unwrap();
        }
        let source = first.join("project.json");
        let initial = ProjectFileState::observe(&source, &document).unwrap();
        crate::project::save_with_source_state(&source, &document, &initial).unwrap();
        let loaded = crate::project::read_with_source_state(&source).unwrap();
        assert_eq!(loaded.document, document);
        let game = loaded.document.game.as_ref().unwrap();
        let resolved = game.resolve_scene(&game.entry_scene).unwrap();
        assert_eq!(resolved[0].object.parent, Some(TARGET));
        assert_eq!(resolved[0].references["owner"], TARGET);
        assert_eq!(resolved[1].object.id, TARGET);
        assert_eq!(resolved[1].object.color, PREFAB_COLOR);
        let saved = second.join("project.json");
        let initial = ProjectFileState::observe(&saved, &loaded.document).unwrap();
        let second_accepted =
            crate::project::save_with_source_state(&saved, &loaded.document, &initial).unwrap();
        let project_bytes = fs::read(&source).unwrap();
        let scene_bytes = fs::read(first.join(scene_path)).unwrap();
        assert_eq!(project_bytes, fs::read(&saved).unwrap());
        assert_eq!(scene_bytes, fs::read(second.join(scene_path)).unwrap());
        let raw_project: serde_json::Value = serde_json::from_slice(&project_bytes).unwrap();
        let raw_scene: serde_json::Value = serde_json::from_slice(&scene_bytes).unwrap();
        assert_eq!(
            serde_json::to_string(&raw_project["game"]["prefabs"]["target"]["components"][SPIN])
                .unwrap(),
            PAYLOAD,
        );
        assert_eq!(
            raw_scene["scene"]["objects"][1]["object"]["id"].as_u64(),
            Some(TARGET)
        );
        assert_eq!(
            raw_scene["scene"]["objects"][1]["components"][UNKNOWN],
            json!({"opaque":true})
        );
        assert!(
            raw_scene["scene"]["objects"][1]["overrides"]
                .as_object()
                .unwrap()
                .is_empty()
        );

        let mut invalid = loaded.document.clone();
        invalid
            .game
            .as_mut()
            .unwrap()
            .prefabs
            .get_mut("target")
            .unwrap()
            .components
            .get_mut(SPIN)
            .unwrap()["speed"] = serde_json::Value::Null;
        let rejected = folder.join("rejected.json");
        let initial = ProjectFileState::observe(&rejected, &invalid).unwrap();
        let error =
            crate::project::save_with_source_state(&rejected, &invalid, &initial).unwrap_err();
        assert!(error.contains("example.spin.speed"), "{error}");
        assert!(!rejected.exists());

        let exported = export(
            &loaded.document,
            &first,
            &backend,
            &backend,
            &folder.join("player"),
        )
        .unwrap();
        let help = fs::read_to_string(exported.join("README.txt")).unwrap();
        assert!(help.contains("Gameplay and window shortcuts are defined by the selected game"));
        assert!(!help.contains("Escape closes"));
        assert!(!help.contains("R restarts"));
        let result = std::process::Command::new(exported.join(PLAYER_EXECUTABLE))
            .arg("--headless-check")
            .arg(&exported)
            .current_dir(&exported)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::write(folder.join("player-headless.json"), &result.stdout).unwrap();
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["source_compilation"], false);
        let state: GameState = serde_json::from_value(report["state"].clone()).unwrap();
        assert_eq!(state.tick, 3);
        assert_eq!(state.world.object(CHILD).unwrap().parent, Some(TARGET));
        assert_eq!(state.world.references(CHILD).unwrap()["owner"], TARGET);
        let target = state.world.object(TARGET).unwrap();
        assert_eq!(target.id, TARGET);
        assert_eq!(target.color, PREFAB_COLOR);
        assert_eq!(target.transform.translation, [2., 0., 0.]);
        assert_eq!(target.transform.scale[0].to_bits(), (-0.0_f32).to_bits());
        let saved_state = serde_json::to_vec(&state).unwrap();
        let loaded_state: GameState = serde_json::from_slice(&saved_state).unwrap();
        assert_eq!(saved_state, serde_json::to_vec(&loaded_state).unwrap());

        // Each changed file differs only in the sign bit of one number. The
        // writer must publish it even though ordinary float equality matches.
        let mut edited = loaded.document.clone();
        let game = edited.game.as_mut().unwrap();
        game.scenes.get_mut("empty").unwrap().objects[1]
            .object
            .transform
            .scale[0] = 0.0;
        game.prefabs
            .get_mut("target")
            .unwrap()
            .components
            .get_mut(SPIN)
            .unwrap()["list"][2] = json!(0.0);
        crate::project::save_with_source_state(&saved, &edited, &second_accepted).unwrap();
        assert_ne!(fs::read(&saved).unwrap(), project_bytes);
        assert_ne!(fs::read(second.join(scene_path)).unwrap(), scene_bytes);
        let reloaded = crate::project::read(&saved).unwrap();
        let game = reloaded.game.as_ref().unwrap();
        let native_zero = game.scenes["empty"].objects[1].object.transform.scale[0];
        let schema_zero = game.prefabs["target"].components[SPIN]["list"][2]
            .as_f64()
            .unwrap();
        assert_eq!(native_zero.to_bits(), 0.0_f32.to_bits());
        assert_eq!(schema_zero.to_bits(), 0.0_f64.to_bits());
        assert_eq!(fs::read(source).unwrap(), project_bytes);
        assert_eq!(fs::read(first.join(scene_path)).unwrap(), scene_bytes);
    }

    fn bind_include_source(document: &mut GraphDocument, source: &str) {
        let graph = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        let aa = graph.nodes.iter_mut().find(|node| node.id == "aa").unwrap();
        aa.module = "gpu.custom".into();
        aa.params = serde_json::json!({"source_id":"include-contract","manifest":module_engine_vulkan::builtin_manifest("gpu.fxaa").unwrap()});
        document
            .shader_sources
            .insert("include-contract".into(), source.into());
        crate::engine_profiles::finish_template(
            document,
            crate::engine_profiles::ProfileKind::Arpg,
            &backend_root(),
        )
        .unwrap();
    }

    #[test]
    fn project_open_preserves_and_rejects_an_earlier_custom_sdk_pin() {
        use crate::distribution::{
            DistributionProfile, ProjectEngineBinding, detect, project_binding_path,
        };
        use module_engine_core::canonical_contract_hash;

        let backend = backend_root();
        let mut document = crate::game_templates::demo_document();
        let full = detect(
            &backend.join("sdk-pin-source.json"),
            &document,
            Some(DistributionProfile::Full),
        )
        .unwrap();
        assert!(full.can_author_engine());
        let binding = ProjectEngineBinding::from_distribution(&full).unwrap();
        let folder = fixture();
        let path = folder.join("project.json");
        let binding_path = project_binding_path(&path).unwrap();
        fs::write(&binding_path, serde_json::to_vec(&binding).unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(
            crate::project::read(&path).unwrap().engine_lock,
            document.engine_lock
        );

        let composition = crate::host::composition_at(&backend).unwrap();
        assert!(
            composition
                .required_contracts(&document)
                .unwrap()
                .requires_sdk
        );
        let lock = document.engine_lock.as_mut().unwrap();
        lock.sdk.as_mut().unwrap().data_api_fingerprint = "module-engine-data-api/v3".into();
        // Build an integrity-valid fixture like the previous SDK would save.
        let mut payload = serde_json::to_value(&*lock).unwrap();
        payload.as_object_mut().unwrap().remove("lock_fingerprint");
        payload["module_versions"] = serde_json::to_value(&document.module_versions).unwrap();
        lock.lock_fingerprint = canonical_contract_hash(&payload).unwrap();
        lock.validate_integrity(&document.module_versions).unwrap();
        let prior = serde_json::to_vec_pretty(&document).unwrap();
        fs::write(&path, &prior).unwrap();
        let error = crate::project::read(&path).unwrap_err();
        assert!(
            error.contains("SDK requires exact data/API identity 'module-engine-data-api/v4'"),
            "{error}"
        );
        assert_eq!(fs::read(&path).unwrap(), prior);
        fs::remove_file(binding_path).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[cfg(feature = "rapier-physics")]
    #[test]
    fn runtime_delivery_selects_rapier_only_for_the_scheduled_physics_step() {
        use module_engine_core::{
            AuthoredObject, SystemNode, SystemResource, SystemStage, Transform, WorldObject,
        };
        use serde_json::{Value, json};
        const COLLIDER: &str = "physics.collider";
        const MODULE_ID: &str = "physics.rapier";

        let backend = backend_root();
        let mut document = crate::runtime_delivery::tests::software_with_inactive_vulkan();
        let game = document.game.as_mut().unwrap();
        let scene = game.scenes.get_mut(&game.entry_scene).unwrap();
        scene.objects.push(AuthoredObject {
            object: WorldObject {
                id: 7,
                parent: None,
                transform: Transform::default(),
                color: [230, 180, 60, 255],
            },
            name: Default::default(),
            prefab: None,
            components: [(COLLIDER.into(), json!({"kind":"ball","opaque":null}))].into(),
            overrides: Default::default(),
            references: Default::default(),
        });
        let project_path = backend.join("r61-physics-fixture.json");
        let full = crate::distribution::DistributionProfile::Full;
        let archived = serde_json::to_vec(&document).unwrap();
        let inactive_policy =
            crate::distribution::detect(&project_path, &document, Some(full)).unwrap();
        assert!(
            inactive_policy.can_author_engine(),
            "{:?}",
            inactive_policy.source_status
        );
        let inactive = crate::runtime_delivery::prepare(&document, &backend).unwrap();
        assert!(
            !selected_features(&inactive, &backend)
                .unwrap()
                .contains("rapier-physics")
        );
        assert_eq!(serde_json::to_vec(&document).unwrap(), archived);

        let execution = &mut document.game.as_mut().unwrap().execution;
        execution.resources = [("world", "GameWorld"), ("events", "GameEvents")]
            .into_iter()
            .map(|(name, data_type)| SystemResource {
                name: name.into(),
                data_type: data_type.into(),
                external: true,
                initial: Value::Null,
            })
            .collect();
        execution.stages.push(SystemStage {
            name: "Physics".into(),
            nodes: vec![SystemNode {
                id: "physics".into(),
                module: MODULE_ID.into(),
                params: Value::Null,
                bindings: [
                    ("world".into(), "world".into()),
                    ("events".into(), "events".into()),
                ]
                .into(),
                after: vec![],
            }],
        });
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            &backend,
        )
        .unwrap();
        let policy = crate::distribution::detect(&project_path, &document, Some(full)).unwrap();
        assert!(policy.can_author_engine(), "{:?}", policy.source_status);
        let active = crate::runtime_delivery::prepare(&document, &backend).unwrap();
        assert!(
            selected_features(&active, &backend)
                .unwrap()
                .contains("rapier-physics")
        );
        assert_eq!(
            active.game.as_ref().unwrap().scenes["empty"].objects[0].components[COLLIDER]["kind"],
            "ball"
        );
    }

    #[test]
    fn runtime_delivery_plans_only_retained_shader_files_and_precompiles_only_selected_vulkan() {
        let backend = backend_root();
        let mut authored = crate::runtime_delivery::tests::software_with_inactive_vulkan();
        let prepared = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
        assert!(
            prepare_files(
                &prepared,
                prepared.game.as_ref().unwrap(),
                &backend,
                &backend
            )
            .unwrap()
            .is_empty()
        );
        assert!(!renderer_requires_shader_cache(&prepared, &backend).unwrap());
        assert!(
            !selected_features(&prepared, &backend)
                .unwrap()
                .contains("vulkan")
        );

        // An explicitly available backend is a real contract/build dependency,
        // but it is not the currently selected renderer's executable graph.
        authored
            .engine
            .enabled_modules
            .insert("render.vulkan".into());
        crate::engine_profiles::finish_template(
            &mut authored,
            crate::engine_profiles::ProfileKind::Neutral,
            &backend,
        )
        .unwrap();
        let before = serde_json::to_vec(&authored).unwrap();
        let prepared = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
        assert!(
            selected_features(&prepared, &backend)
                .unwrap()
                .contains("vulkan")
        );
        assert!(!renderer_requires_shader_cache(&prepared, &backend).unwrap());
        assert!(
            prepare_files(
                &prepared,
                prepared.game.as_ref().unwrap(),
                &backend,
                &backend
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(serde_json::to_vec(&authored).unwrap(), before);

        let actual = crate::host::gpu_document(
            module_engine_core::WorldKind::Ecs,
            module_engine_vulkan::RenderPath::Forward,
        );
        assert!(renderer_requires_shader_cache(&actual, &backend).unwrap());
    }

    #[test]
    fn runtime_delivery_keeps_team_asset_library_and_player_prunes_unused_assets() {
        let backend = backend_root();
        let guard = module_engine_script::TestArtifactGuard::new(
            &std::env::temp_dir(),
            "runtime-asset-policy",
        )
        .unwrap();
        fs::write(
            guard.path().join("unused.txt"),
            b"available to Team authors",
        )
        .unwrap();
        let mut manifest = AssetManifest::default();
        manifest
            .register("library", "unused.txt", guard.path())
            .unwrap();
        let mut authored = crate::runtime_delivery::tests::software_with_inactive_vulkan();
        authored.asset_manifest = serde_json::to_value(&manifest).unwrap();
        let before = serde_json::to_vec(&authored).unwrap();
        let team = crate::runtime_delivery::prepare(
            &module_engine_core::prepare_team_document(&authored),
            &backend,
        )
        .unwrap();
        assert_eq!(
            AssetManifest::from_value(&team.asset_manifest).unwrap(),
            manifest
        );
        let mut player = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
        select_player_assets(&mut player, &backend).unwrap();
        assert!(
            AssetManifest::from_value(&player.asset_manifest)
                .unwrap()
                .assets
                .is_empty()
        );
        assert_eq!(player.root, team.root);
        assert_eq!(player.shader_sources, team.shader_sources);
        assert_eq!(player.engine_profile, team.engine_profile);
        assert_eq!(player.engine_lock, team.engine_lock);
        assert_eq!(serde_json::to_vec(&authored).unwrap(), before);
    }

    #[test]
    fn native_build_cache_keeps_windows_path_and_isolates_unix_hosts() {
        let backend = Path::new("backend");
        let cache = native_cache_root(backend, "player-native-target");
        #[cfg(windows)]
        assert_eq!(cache, backend.join(".work/player-native-target"));
        #[cfg(unix)]
        assert_eq!(
            cache,
            backend
                .join(".work/player-native-target")
                .join(native_platform())
        );
    }

    #[test]
    #[ignore = "native Cargo product acceptance: run explicitly with restored tools and no competing builds"]
    fn native_player_target_modes_use_actual_artifacts() {
        const CASE: &str = "MODULE_ENGINE_P4_TARGET_CASE";
        const NAME: &str = "game_package::tests::native_player_target_modes_use_actual_artifacts";
        let compiler = ScriptCompiler::new(backend_root(), std::env::temp_dir());
        let rustc = compiler
            .rustc_binary
            .as_deref()
            .unwrap_or_else(|| Path::new("rustc"));
        let version = native_player_command(&compiler, rustc, &backend_root())
            .arg("-vV")
            .output()
            .unwrap();
        assert!(version.status.success());
        let host = module_engine_script::cargo_build::native_host(&String::from_utf8_lossy(
            &version.stdout,
        ))
        .unwrap();
        let Ok(mode) = std::env::var(CASE) else {
            for mode in ["default", "environment", "configuration", "foreign"] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        NAME,
                        "--ignored",
                        "--nocapture",
                        "--test-threads=1",
                    ])
                    .env(CASE, mode)
                    .env_remove("CARGO_BUILD_TARGET");
                match mode {
                    "environment" => {
                        child.env("CARGO_BUILD_TARGET", &host);
                    }
                    "foreign" => {
                        child.env("CARGO_BUILD_TARGET", "wasm32-unknown-unknown");
                    }
                    _ => {}
                }
                let output = child.output().unwrap();
                println!("{}", String::from_utf8_lossy(&output.stdout));
                eprintln!("{}", String::from_utf8_lossy(&output.stderr));
                assert!(
                    output.status.success(),
                    "native Player target case {mode} failed"
                );
                assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            }
            return;
        };
        let guard =
            module_engine_script::TestArtifactGuard::new(&std::env::temp_dir(), "p4-native")
                .unwrap();
        let root = guard.path();
        fs::create_dir_all(root.join("crates/player/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/player\"]\nresolver=\"3\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"module-engine-player\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        fs::write(root.join("crates/player/Cargo.toml"), "[package]\nname=\"module-engine-player\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[features]\nui=[]\n").unwrap();
        fs::write(
            root.join("crates/player/build.rs"),
            include_str!("../../player/build.rs"),
        )
        .unwrap();
        let source = root.join("crates/player/src/main.rs");
        fs::write(&source, "fn main(){println!(\"product-one\");}\n").unwrap();
        if mode == "configuration" {
            fs::create_dir(root.join(".cargo")).unwrap();
            fs::write(
                root.join(".cargo/config.toml"),
                format!("[build]\ntarget={host:?}\n"),
            )
            .unwrap();
        }
        let target = root.join("t");
        let stale = target
            .join("release")
            .join(module_engine_player::package::CARGO_PLAYER_EXECUTABLE);
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        let poison = b"stale default output must not be selected or executed";
        if mode != "default" {
            fs::write(&stale, poison).unwrap();
        }
        let features = BTreeSet::from(["ui".into()]);
        let build = || {
            build_native_player_product(
                &compiler,
                root,
                &target,
                &features,
                &root.join("build.log"),
            )
        };
        if mode == "foreign" {
            let error = build().unwrap_err();
            assert!(
                error.contains("target") || error.contains("build failed"),
                "{error}"
            );
            assert_eq!(fs::read(&stale).unwrap(), poison);
            return;
        }
        let first = build().unwrap();
        let expected = if mode == "default" {
            target.clone()
        } else {
            target.join(&host)
        }
        .join("release")
        .join(module_engine_player::package::CARGO_PLAYER_EXECUTABLE);
        assert_eq!(first, expected.canonicalize().unwrap());
        assert_eq!(
            std::process::Command::new(&first).output().unwrap().stdout,
            b"product-one\n"
        );
        fs::write(
            &source,
            "fn main(){println!(\"product-two-from-warm-native-target\");}\n",
        )
        .unwrap();
        let second = build().unwrap();
        assert_eq!(second, expected.canonicalize().unwrap());
        assert_eq!(
            std::process::Command::new(&second).output().unwrap().stdout,
            b"product-two-from-warm-native-target\n"
        );
        let second_hash = hash_file(&second).unwrap();
        let cargo = compiler
            .cargo_binary
            .as_deref()
            .unwrap_or_else(|| Path::new("cargo"));
        let unchanged = native_player_command(&compiler, cargo, root)
            .args([
                "build",
                "--offline",
                "--locked",
                "--release",
                "--message-format=json",
                "-p",
                "module-engine-player",
                "--bin",
                "module-engine-player",
                "--no-default-features",
                "--features",
                "ui",
                "--target-dir",
            ])
            .arg(&target)
            .output()
            .unwrap();
        assert!(unchanged.status.success());
        let messages: Vec<serde_json::Value> = String::from_utf8_lossy(&unchanged.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert!(messages.iter().any(|message| {
            message["reason"] == "compiler-artifact"
                && message["target"]["name"] == "module-engine-player"
                && message["profile"]["test"] == false
                && message["fresh"] == true
                && message["executable"]
                    .as_str()
                    .is_some_and(|path| Path::new(path).canonicalize().unwrap() == second)
        }));
        let fresh = build().unwrap();
        assert_eq!(fresh, second);
        assert_eq!(hash_file(&fresh).unwrap(), second_hash);
        assert_eq!(
            std::process::Command::new(&fresh).output().unwrap().stdout,
            b"product-two-from-warm-native-target\n"
        );
        if mode != "default" {
            assert_eq!(fs::read(&stale).unwrap(), poison);
        }
        println!(
            "Player {mode}: cold/warm/unchanged Cargo products (actual fresh=true) validated at {}",
            second.display()
        );
    }

    #[test]
    #[ignore = "native Cargo snapshot acceptance: run explicitly with restored tools and no competing builds"]
    fn concurrent_native_player_variants_keep_immutable_snapshots() {
        let compiler = ScriptCompiler::new(backend_root(), std::env::temp_dir());
        let guard =
            module_engine_script::TestArtifactGuard::new(&std::env::temp_dir(), "p4-snapshots")
                .unwrap();
        let root = guard.path();
        fs::create_dir_all(root.join("crates/player/src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/player\"]\nresolver=\"3\"\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"module-engine-player\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        fs::write(root.join("crates/player/Cargo.toml"), "[package]\nname=\"module-engine-player\"\nversion=\"0.0.0\"\nedition=\"2024\"\n[features]\nui=[]\nalternate=[]\n").unwrap();
        fs::write(
            root.join("crates/player/build.rs"),
            include_str!("../../player/build.rs"),
        )
        .unwrap();
        fs::write(root.join("crates/player/src/main.rs"), "fn main(){println!(\"{}\",if cfg!(feature=\"alternate\"){\"alternate\"}else{\"plain\"});}\n").unwrap();
        let build_root = root.join("snapshots");
        let target = root.join("t");
        let lease = native_player_build_lease(&build_root).unwrap();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let build_root = &build_root;
            scope.spawn(move || {
                entered_tx.send(()).unwrap();
                let _contender = native_player_build_lease(build_root).unwrap();
                acquired_tx.send(()).unwrap();
            });
            entered_rx.recv().unwrap();
            // No Cargo work precedes this acquisition: this directly tests the lease.
            assert!(matches!(
                acquired_rx.recv_timeout(std::time::Duration::from_millis(100)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            drop(lease);
            acquired_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
        });
        let lease = native_player_build_lease(&build_root).unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (finished_tx, finished_rx) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            for alternate in [false, true] {
                let started = started_tx.clone();
                let finished = finished_tx.clone();
                let compiler = &compiler;
                let target = &target;
                let build_root = &build_root;
                scope.spawn(move || {
                    let mut features = BTreeSet::from(["ui".into()]);
                    let key = if alternate {
                        features.insert("alternate".into());
                        "alternate"
                    } else {
                        "plain"
                    };
                    started.send(()).unwrap();
                    let snapshot = build_native_player_snapshot(
                        compiler, root, target, &features, build_root, key,
                    )
                    .unwrap();
                    finished.send((key, snapshot)).unwrap();
                });
            }
            started_rx.recv().unwrap();
            started_rx.recv().unwrap();
            // Both requests have entered while another export owns the lease.
            assert!(matches!(
                finished_rx.recv_timeout(std::time::Duration::from_millis(100)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            drop(lease);
        });
        let products: Vec<_> = finished_rx.try_iter().collect();
        assert_eq!(products.len(), 2);
        assert_ne!(products[0].1, products[1].1);
        for (key, snapshot) in products {
            assert!(snapshot.starts_with(build_root.join(key)));
            assert_eq!(
                std::process::Command::new(snapshot)
                    .output()
                    .unwrap()
                    .stdout,
                format!("{key}\n").as_bytes()
            );
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn unsupported_requested_audio_rejects_export_without_mutating_the_project() {
        let backend = backend_root();
        let document = crate::game_host::demo_document();
        let before = serde_json::to_vec(&document).unwrap();
        assert!(
            selected_features(&document, &backend)
                .unwrap()
                .contains("audio")
        );
        let folder = fixture();
        let destination = folder.join("unsupported audio export");
        let error = export(&document, &backend, &backend, &backend, &destination).unwrap_err();
        assert!(
            error.contains("audio.wav") && error.contains("Explicitly remove"),
            "{error}"
        );
        assert!(!destination.exists());
        assert_eq!(serde_json::to_vec(&document).unwrap(), before);
        assert!(!fs::read_dir(&folder).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".module-engine-game-export-")
        }));
    }

    #[test]
    fn player_failed_compilation_leaves_destination_retryable() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let backend = backend_root();
        let folder = fixture();
        let assets = folder.join("resources");
        fs::create_dir_all(assets.join("assets/data")).unwrap();
        fs::write(
            assets.join("assets/data/project.txt"),
            b"selected project data",
        )
        .unwrap();
        let mut document = no_resource_document();
        let mut manifest = AssetManifest::default();
        manifest
            .register("project-data", "assets/data/project.txt", &assets)
            .unwrap();
        document.asset_manifest = serde_json::to_value(manifest).unwrap();
        let mut invalid = document.clone();
        invalid.custom_sources.insert(
            "game-controller".into(),
            "fn update(ctx: &mut ScriptContext) { let broken = ; }".into(),
        );
        let destination = folder.join("player");
        fs::create_dir(&destination).unwrap();
        let error = export(&invalid, &assets, &backend, &backend, &destination).unwrap_err();
        assert!(
            error.contains("error") || error.contains("compil"),
            "{error}"
        );
        assert!(destination.is_dir());
        assert!(fs::read_dir(&destination).unwrap().next().is_none());
        assert!(!fs::read_dir(&folder).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".module-engine-game-export-")
        }));
        assert_eq!(
            fs::read(assets.join("assets/data/project.txt")).unwrap(),
            b"selected project data"
        );

        let exported = export(&document, &assets, &backend, &backend, &destination).unwrap();
        assert_eq!(exported, destination.canonicalize().unwrap());
        validate_package(&exported).unwrap();
        assert!(
            exported
                .join(format!(
                    "scripts/game-controller/worker{}",
                    std::env::consts::EXE_SUFFIX
                ))
                .is_file()
        );
        assert_eq!(
            fs::read(exported.join("assets/data/project.txt")).unwrap(),
            b"selected project data"
        );
    }

    #[test]
    fn player_publication_never_replaces_a_racing_destination() {
        let folder = fixture();
        let stage = folder.join("stage");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("new.txt"), "new package").unwrap();
        for filename in ["racing-file", "racing-directory"] {
            let destination = folder.join(filename);
            if filename.ends_with("directory") {
                fs::create_dir(&destination).unwrap();
                fs::write(destination.join("existing.txt"), "other writer").unwrap();
            } else {
                fs::write(&destination, "other writer").unwrap();
            }
            assert!(publish_new_directory(&stage, &destination).is_err());
            assert_eq!(
                fs::read_to_string(stage.join("new.txt")).unwrap(),
                "new package"
            );
            let existing = if destination.is_dir() {
                destination.join("existing.txt")
            } else {
                destination
            };
            assert_eq!(fs::read_to_string(existing).unwrap(), "other writer");
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            let empty_racer = folder.join("racing-empty-directory");
            fs::create_dir(&empty_racer).unwrap();
            assert!(publish_new_directory(&stage, &empty_racer).is_err());
            assert!(fs::read_dir(&empty_racer).unwrap().next().is_none());
            assert!(stage.join("new.txt").is_file());
        }
        let destination = folder.join("ready");
        publish_new_directory(&stage, &destination).unwrap();
        assert!(!stage.exists());
        assert_eq!(
            fs::read_to_string(destination.join("new.txt")).unwrap(),
            "new package"
        );
    }
    #[test]
    fn player_plan_resolves_model_texture_audio_ids_to_owned_physical_paths() {
        let backend = backend_root();
        let folder = fixture();
        let assets = folder.join("resources");
        fs::create_dir_all(assets.join("assets/renamed")).unwrap();
        let glb = include_bytes!("../../../assets/models/demo_crystal.glb");
        fs::write(assets.join("assets/renamed/model.glb"), glb).unwrap();
        let jsonlen = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&glb[20..20 + jsonlen]).unwrap();
        let binary = &glb[20 + jsonlen + 8..];
        let view = &json["bufferViews"][json["images"][0]["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let length = view["byteLength"].as_u64().unwrap() as usize;
        fs::write(
            assets.join("assets/renamed/image.png"),
            &binary[offset..offset + length],
        )
        .unwrap();
        fs::copy(
            backend.join("assets/audio/attack.wav"),
            assets.join("assets/renamed/attack.wav"),
        )
        .unwrap();
        let mut index = AssetManifest::default();
        for (id, path) in [
            ("model-id", "model.glb"),
            ("texture-id", "image.png"),
            ("audio-id", "attack.wav"),
        ] {
            index
                .register(id, &format!("assets/renamed/{path}"), &assets)
                .unwrap();
        }
        let mut doc = no_resource_document();
        bind_include_source(&mut doc, "#include \"forward.hlsl\"\n");
        doc.asset_manifest = serde_json::to_value(index).unwrap();
        let game = doc.game.as_mut().unwrap();
        let components = &mut game.scenes.get_mut("arena").unwrap().objects[0].components;
        components.insert(
            "mesh".into(),
            serde_json::json!({"path":"asset://model-id"}),
        );
        components.insert(
            "material".into(),
            serde_json::json!({"base_color_texture":"asset://texture-id"}),
        );
        game.audio_cues
            .insert("attack".into(), "asset://audio-id".into());
        let assets = assets.canonicalize().unwrap();
        let plan = prepare_files(&doc, doc.game.as_ref().unwrap(), &assets, &backend).unwrap();
        for filename in ["model.glb", "image.png", "attack.wav"] {
            assert!(
                plan[&format!("assets/renamed/{filename}")]
                    .source
                    .starts_with(&assets)
            );
        }
        assert!(plan.keys().all(|p| !p.contains("asset://")));
        assert!(plan["assets/gpu/forward.hlsl"].source.starts_with(&backend));
        doc.game
            .as_mut()
            .unwrap()
            .audio_cues
            .insert("attack".into(), "asset://missing".into());
        assert!(
            prepare_files(&doc, doc.game.as_ref().unwrap(), &assets, &backend)
                .unwrap_err()
                .contains("Unknown asset ID")
        );
    }

    #[test]
    fn selected_player_assets_keep_transitive_manifest_dependencies_without_custom() {
        let backend = backend_root();
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &backend.join(".work/test-temp"),
            "player-dependency-closure",
        )
        .unwrap();
        let resources = artifacts.path();
        fs::create_dir_all(resources.join("assets/models")).unwrap();
        fs::create_dir_all(resources.join("assets/data")).unwrap();
        fs::copy(
            backend.join("assets/models/demo_crystal.glb"),
            resources.join("assets/models/demo_crystal.glb"),
        )
        .unwrap();
        for name in ["buffer.bin", "metadata.json", "unused.bin"] {
            fs::write(resources.join("assets/data").join(name), name.as_bytes()).unwrap();
        }
        let mut manifest = AssetManifest::default();
        for (id, path) in [
            ("model", "assets/models/demo_crystal.glb"),
            ("model-alias", "assets/models/demo_crystal.glb"),
            ("buffer", "assets/data/buffer.bin"),
            ("metadata", "assets/data/metadata.json"),
            ("unused", "assets/data/unused.bin"),
        ] {
            manifest.register(id, path, resources).unwrap();
        }
        manifest.assets.get_mut("model").unwrap().dependencies = vec!["buffer".into()];
        manifest.assets.get_mut("buffer").unwrap().dependencies = vec!["metadata".into()];
        // Legal manifest cycles are bounded by visited IDs, not traversal depth.
        manifest.assets.get_mut("metadata").unwrap().dependencies = vec!["buffer".into()];
        manifest.verify(resources).unwrap();
        for reference in ["asset://model", "assets/models/demo_crystal.glb"] {
            let mut authored = crate::game_host::puzzle_document();
            let game = authored.game.as_mut().unwrap();
            assert!(script_ids(game, &crate::host::registry().unwrap()).is_empty());
            game.scenes.get_mut("board").unwrap().objects[0]
                .components
                .insert("mesh".into(), serde_json::json!({"path":reference}));
            authored.asset_manifest = serde_json::to_value(&manifest).unwrap();
            let mut prepared = authored.clone();
            select_player_assets(&mut prepared, &backend).unwrap();
            let selected = AssetManifest::from_value(&prepared.asset_manifest).unwrap();
            assert_eq!(
                selected
                    .assets
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["buffer", "metadata", "model", "model-alias"]
            );
            selected.verify(resources).unwrap();
            let plan = prepare_files(
                &prepared,
                prepared.game.as_ref().unwrap(),
                resources,
                &backend,
            )
            .unwrap();
            for path in [
                "assets/models/demo_crystal.glb",
                "assets/data/buffer.bin",
                "assets/data/metadata.json",
            ] {
                assert!(
                    plan.contains_key(path),
                    "missing exported dependency {path}"
                );
            }
            assert!(!plan.contains_key("assets/data/unused.bin"));
            assert_eq!(prepared.game, authored.game);
            assert!(
                AssetManifest::from_value(&authored.asset_manifest)
                    .unwrap()
                    .assets
                    .contains_key("unused")
            );
        }
    }

    #[test]
    fn v053_standard_controller_without_audio_request_has_no_audio_assets_or_feature() {
        let backend = backend_root();
        let mut authored = crate::game_templates::demo_document();
        let mut assets = AssetManifest::default();
        let cue_paths = authored
            .game
            .as_ref()
            .unwrap()
            .audio_cues
            .values()
            .cloned()
            .collect::<BTreeSet<_>>();
        assert_eq!(cue_paths.len(), 4, "Use the actual stock audio project");
        for (index, path) in cue_paths.iter().enumerate() {
            assets
                .register(format!("cue-{index}"), path, &backend)
                .unwrap();
        }
        assets
            .register("model", "assets/models/demo_crystal.glb", &backend)
            .unwrap();
        authored.asset_manifest = serde_json::to_value(assets).unwrap();
        authored.legacy_archive.insert(
            "v053-opaque".into(),
            serde_json::json!({"null":null,"values":[{},1.0],"asset":"asset://archived"}),
        );
        let game = authored.game.as_mut().unwrap();
        let removed = game
            .execution
            .stages
            .iter()
            .flat_map(|stage| &stage.nodes)
            .filter(|node| node.module == "game.audio")
            .map(|node| node.id.clone())
            .collect::<BTreeSet<_>>();
        assert_eq!(removed.len(), 1);
        crate::game_ui::remove_execution_nodes(&mut game.execution, &removed);
        assert_eq!(
            authored.custom_sources.len(),
            1,
            "The unchanged generated controller remains active"
        );
        let original = serde_json::to_vec(&authored).unwrap();
        let mut runtime = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
        select_player_assets(&mut runtime, &backend).unwrap();
        let features = selected_features(&runtime, &backend).unwrap();
        assert!(!features.contains("audio"));
        assert!(runtime.game.as_ref().unwrap().audio_cues.is_empty());
        assert_eq!(runtime.legacy_archive, authored.legacy_archive);
        assert_eq!(serde_json::to_vec(&authored).unwrap(), original);
        let selected = AssetManifest::from_value(&runtime.asset_manifest).unwrap();
        let retained_cues = selected
            .assets
            .values()
            .filter(|entry| cue_paths.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::json!({"native_features":features,"retained_cues":retained_cues,"custom_sources":runtime.custom_sources.keys().collect::<Vec<_>>() })
        );
        assert!(
            retained_cues.is_empty(),
            "No audio request and the unchanged asset-free stock controller must not retain its former cues: {retained_cues:?}"
        );
        let plan =
            prepare_files(&runtime, runtime.game.as_ref().unwrap(), &backend, &backend).unwrap();
        assert!(
            plan.values()
                .all(|file| !cue_paths.contains(&file.relative))
        );
        assert!(plan.contains_key("assets/models/demo_crystal.glb"));
    }

    fn v053_audio_fixture(silent: bool) -> GraphDocument {
        let backend = backend_root();
        let mut document = crate::game_templates::demo_document();
        let mut assets = AssetManifest::default();
        for (index, path) in document
            .game
            .as_ref()
            .unwrap()
            .audio_cues
            .values()
            .enumerate()
        {
            assets
                .register(format!("cue-{index}"), path, &backend)
                .unwrap();
        }
        assets
            .register("model", "assets/models/demo_crystal.glb", &backend)
            .unwrap();
        document.asset_manifest = serde_json::to_value(assets).unwrap();
        document.properties.inactive.global.insert(
            "v053.opaque".into(),
            serde_json::json!({"nested":[null,{},1.0],"reference":"asset://archived"}),
        );
        if silent {
            let game = document.game.as_mut().unwrap();
            let ids = game
                .execution
                .stages
                .iter()
                .flat_map(|stage| &stage.nodes)
                .filter(|node| node.module == "game.audio")
                .map(|node| node.id.clone())
                .collect();
            crate::game_ui::remove_execution_nodes(&mut game.execution, &ids);
        }
        document
    }

    #[test]
    fn v053_changed_or_unknown_and_root_readers_keep_the_complete_declared_library() {
        let backend = backend_root();
        for case in ["changed-byte", "unknown-code", "root-reader"] {
            let mut authored = v053_audio_fixture(true);
            match case {
                "changed-byte" => authored
                    .custom_sources
                    .values_mut()
                    .next()
                    .unwrap()
                    .push(' '),
                "unknown-code" => {
                    *authored.custom_sources.values_mut().next().unwrap() =
                        "fn update(_ctx: &mut ScriptContext) {}\n".into()
                }
                _ => {
                    let root =
                        module_engine_core::demo_document(module_engine_core::WorldKind::Ecs);
                    authored.root.nodes.extend(
                        root.root
                            .nodes
                            .into_iter()
                            .filter(|node| matches!(node.id.as_str(), "clock" | "base" | "speed")),
                    );
                    authored
                        .root
                        .edges
                        .extend(root.root.edges.into_iter().filter(|edge| {
                            matches!(edge.from_node.as_str(), "clock" | "base" | "speed")
                        }));
                    authored.custom_sources.extend(root.custom_sources);
                }
            }
            let original = serde_json::to_vec(&authored).unwrap();
            let mut runtime = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
            select_player_assets(&mut runtime, &backend).unwrap();
            assert_eq!(runtime.asset_manifest, authored.asset_manifest, "{case}");
            assert!(
                !selected_features(&runtime, &backend)
                    .unwrap()
                    .contains("audio")
            );
            assert_eq!(serde_json::to_vec(&authored).unwrap(), original);
            let files = prepare_files(&runtime, runtime.game.as_ref().unwrap(), &backend, &backend)
                .unwrap();
            assert_eq!(
                files
                    .values()
                    .filter(|file| file.relative.ends_with(".wav"))
                    .count(),
                4,
                "{case}"
            );
        }
    }

    #[test]
    fn v053_live_audio_and_explicit_dependencies_are_preserved() {
        let backend = backend_root();
        let mut active =
            crate::runtime_delivery::prepare(&v053_audio_fixture(false), &backend).unwrap();
        let active_cues = active.game.as_ref().unwrap().audio_cues.clone();
        select_player_assets(&mut active, &backend).unwrap();
        assert!(
            selected_features(&active, &backend)
                .unwrap()
                .contains("audio")
        );
        assert_eq!(active.game.as_ref().unwrap().audio_cues, active_cues);
        let plan =
            prepare_files(&active, active.game.as_ref().unwrap(), &backend, &backend).unwrap();
        for path in active_cues.values() {
            assert!(plan.contains_key(path));
        }
        let mut silent = v053_audio_fixture(true);
        let mut assets = AssetManifest::from_value(&silent.asset_manifest).unwrap();
        assets
            .assets
            .get_mut("model")
            .unwrap()
            .dependencies
            .push("cue-0".into());
        let required = assets.assets["cue-0"].path.clone();
        silent.asset_manifest = serde_json::to_value(assets).unwrap();
        let mut runtime = crate::runtime_delivery::prepare(&silent, &backend).unwrap();
        select_player_assets(&mut runtime, &backend).unwrap();
        let plan =
            prepare_files(&runtime, runtime.game.as_ref().unwrap(), &backend, &backend).unwrap();
        assert!(
            plan.contains_key(&required),
            "A WAV used as declared data is not unneeded audio"
        );
        assert_eq!(
            plan.values()
                .filter(|file| file.relative.ends_with(".wav"))
                .count(),
            1
        );
        assert!(
            !selected_features(&runtime, &backend)
                .unwrap()
                .contains("audio")
        );
    }

    #[test]
    fn v053_team_and_no_custom_projections_use_the_same_resource_contract() {
        let backend = backend_root();
        let authored = v053_audio_fixture(true);
        let before = serde_json::to_vec(&authored).unwrap();
        for no_custom in [false, true] {
            let mut source = module_engine_core::prepare_team_document(&authored);
            if no_custom {
                let game = source.game.as_mut().unwrap();
                let ids = game
                    .execution
                    .stages
                    .iter()
                    .flat_map(|stage| &stage.nodes)
                    .filter(|node| node.module == "custom.rust.update")
                    .map(|node| node.id.clone())
                    .collect();
                crate::game_ui::remove_execution_nodes(&mut game.execution, &ids);
            }
            let mut runtime = crate::runtime_delivery::prepare(&source, &backend).unwrap();
            select_player_assets(&mut runtime, &backend).unwrap();
            assert!(
                !selected_features(&runtime, &backend)
                    .unwrap()
                    .contains("audio")
            );
            assert!(
                AssetManifest::from_value(&runtime.asset_manifest)
                    .unwrap()
                    .assets
                    .values()
                    .all(|entry| !entry.path.ends_with(".wav"))
            );
            assert_eq!(runtime.engine_profile, source.engine_profile);
            assert_eq!(runtime.engine_lock, source.engine_lock);
            assert_eq!(runtime.module_versions, source.module_versions);
        }
        assert_eq!(serde_json::to_vec(&authored).unwrap(), before);
    }

    #[test]
    fn v053_known_custom_keeps_author_data_and_dependencies_with_cue_aliases() {
        let backend = backend_root();
        for active in [false, true] {
            for asset_ids in [false, true] {
                let folder = fixture();
                let resources = folder.join("resources");
                let mut authored = v053_audio_fixture(!active);
                let mut manifest = AssetManifest::from_value(&authored.asset_manifest).unwrap();
                for entry in manifest.assets.values() {
                    let destination = resources.join(&entry.path);
                    fs::create_dir_all(destination.parent().unwrap()).unwrap();
                    fs::copy(backend.join(&entry.path), destination).unwrap();
                }
                fs::create_dir_all(resources.join("assets/data")).unwrap();
                fs::write(
                    resources.join("assets/data/project.txt"),
                    b"selected project data",
                )
                .unwrap();
                fs::write(
                    resources.join("assets/data/library.wav"),
                    b"ordinary authored data, not a cue",
                )
                .unwrap();
                manifest
                    .register("project-data", "assets/data/project.txt", &resources)
                    .unwrap();
                manifest
                    .register("other-wav", "assets/data/library.wav", &resources)
                    .unwrap();
                let required = manifest.assets["cue-0"].path.clone();
                manifest
                    .register("cue-alias", &required, &resources)
                    .unwrap();
                manifest
                    .assets
                    .get_mut("project-data")
                    .unwrap()
                    .dependencies
                    .push("cue-alias".into());
                if asset_ids {
                    for cue in authored.game.as_mut().unwrap().audio_cues.values_mut() {
                        let id = manifest
                            .assets
                            .iter()
                            .find(|(_, entry)| entry.path == *cue)
                            .unwrap()
                            .0;
                        *cue = format!("asset://{id}");
                    }
                }
                authored.asset_manifest = serde_json::to_value(manifest).unwrap();
                let before = serde_json::to_vec(&authored).unwrap();
                let mut runtime = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
                prepare_player_assets(&mut runtime, &resources, &backend).unwrap();
                let retained = AssetManifest::from_value(&runtime.asset_manifest).unwrap();
                assert!(retained.assets.contains_key("project-data"));
                assert!(retained.assets.contains_key("other-wav"));
                assert!(retained.assets.contains_key("cue-alias"));
                let plan = prepare_files(
                    &runtime,
                    runtime.game.as_ref().unwrap(),
                    &resources,
                    &backend,
                )
                .unwrap();
                assert_eq!(
                    fs::read(&plan["assets/data/project.txt"].source).unwrap(),
                    b"selected project data"
                );
                assert!(plan.contains_key("assets/data/library.wav"));
                assert!(plan.contains_key(&required));
                let cue_files = plan
                    .keys()
                    .filter(|path| path.starts_with("assets/audio/"))
                    .count();
                assert_eq!(cue_files, if active { 4 } else { 1 });
                assert_eq!(
                    selected_features(&runtime, &backend)
                        .unwrap()
                        .contains("audio"),
                    active
                );
                assert_eq!(serde_json::to_vec(&authored).unwrap(), before);
            }
        }
    }

    #[test]
    fn v053_no_scheduled_custom_keeps_the_existing_unused_missing_asset_policy() {
        let backend = backend_root();
        let authored = crate::runtime_delivery::tests::software_with_inactive_vulkan();
        let mut runtime = crate::runtime_delivery::prepare(&authored, &backend).unwrap();
        let composition = crate::host::composition_at(&backend).unwrap();
        assert!(script_ids(runtime.game.as_ref().unwrap(), &composition.modules).is_empty());
        assert!(
            !runtime.custom_sources.is_empty(),
            "Retained root scalar is not a game worker"
        );
        runtime.asset_manifest = serde_json::json!({"schema_version":1,"assets":{
            "unused":{"path":"v053-missing-unused.dat","sha256":"0".repeat(64),"dependencies":[]}
        }});
        let before = runtime.clone();
        prepare_player_assets(&mut runtime, &backend, &backend).unwrap();
        assert!(
            AssetManifest::from_value(&runtime.asset_manifest)
                .unwrap()
                .assets
                .is_empty()
        );
        assert_eq!(runtime.custom_sources, before.custom_sources);
        assert_eq!(runtime.root, before.root);
        assert_eq!(runtime.engine_lock, before.engine_lock);
    }

    #[test]
    fn v053_owner_proven_pruning_rejects_a_backend_case_alias_before_compilation() {
        let backend = backend_root();
        let folder = fixture();
        let resources = folder.join("resources");
        let relative = "ASSETS/gpu/FORWARD.hlsl";
        fs::create_dir_all(resources.join("ASSETS/gpu")).unwrap();
        fs::write(
            resources.join(relative),
            "different selected-project shader",
        )
        .unwrap();
        let mut document = no_resource_document();
        let mut manifest = AssetManifest::default();
        manifest.register("conflict", relative, &resources).unwrap();
        document.asset_manifest = serde_json::to_value(manifest).unwrap();
        bind_include_source(&mut document, "#include \"forward.hlsl\"\n");
        let before = serde_json::to_vec(&document).unwrap();
        let destination = folder.join("player");
        let error = export(&document, &resources, &backend, &backend, &destination).unwrap_err();
        assert!(error.contains("collide"), "{error}");
        assert!(!destination.exists());
        assert_eq!(serde_json::to_vec(&document).unwrap(), before);
        assert_eq!(
            fs::read_to_string(resources.join(relative)).unwrap(),
            "different selected-project shader"
        );
    }

    #[test]
    fn generated_player_paths_are_rejected_before_creating_destination() {
        let backend = backend_root();
        for path in [
            "Player.EXE",
            "Player",
            "assets/../project.json",
            "player.json",
            "README.txt",
            "LICENSE-MIT",
            "third-party-licenses.TXT",
            ".spirv/cache.spv",
            "scripts/game-controller/worker.exe",
            ".module-engine-package.json",
        ] {
            let folder = fixture();
            let assets = folder.join("resources");
            fs::create_dir_all(&assets).unwrap();
            let normalized = module_engine_project::normalize_relative(path).unwrap();
            let source = assets.join(&normalized);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, "must not be overwritten").unwrap();
            let mut manifest = AssetManifest::default();
            manifest.register("reserved", path, &assets).unwrap();
            let mut document = no_resource_document();
            document.asset_manifest = serde_json::to_value(manifest).unwrap();
            let destination = folder.join("player");
            let error = export(&document, &assets, &backend, &backend, &destination).unwrap_err();
            assert!(error.contains("generated/control paths"), "{path}: {error}");
            assert!(
                !destination.exists(),
                "Reserved path must fail before destination creation"
            );
            assert_eq!(
                fs::read_to_string(&source).unwrap(),
                "must not be overwritten"
            );
        }
    }

    #[test]
    fn selected_project_resources_and_backend_sources_keep_distinct_roots() {
        let backend = backend_root();
        let folder = fixture();
        let resources = folder.join("resources");
        fs::create_dir_all(resources.join("assets/models")).unwrap();
        fs::create_dir_all(resources.join("assets/data")).unwrap();
        fs::copy(
            backend.join("assets/models/demo_crystal.glb"),
            resources.join("assets/models/demo_crystal.glb"),
        )
        .unwrap();
        fs::write(
            resources.join("assets/data/only-here.txt"),
            "owned by selected project",
        )
        .unwrap();
        let mut document = crate::game_host::demo_document();
        document.game.as_mut().unwrap().audio_cues.clear();
        bind_include_source(&mut document, "#include \"forward.hlsl\"\n");
        let mut manifest = AssetManifest::default();
        manifest
            .register("local", "assets/data/only-here.txt", &resources)
            .unwrap();
        document.asset_manifest = serde_json::to_value(manifest).unwrap();
        let resources = resources.canonicalize().unwrap();
        let plan = prepare_files(
            &document,
            document.game.as_ref().unwrap(),
            &resources,
            &backend,
        )
        .unwrap();
        assert!(
            plan["assets/models/demo_crystal.glb"]
                .source
                .starts_with(&resources)
        );
        assert!(
            plan["assets/data/only-here.txt"]
                .source
                .starts_with(&resources)
        );
        assert_eq!(
            fs::read_to_string(&plan["assets/data/only-here.txt"].source).unwrap(),
            "owned by selected project"
        );
        assert!(plan["assets/gpu/forward.hlsl"].source.starts_with(&backend));
        assert!(
            !resources.join("assets/gpu").exists(),
            "GPU source must not be taken from the resource root"
        );
    }

    #[test]
    fn case_aliases_and_conflicting_backend_bytes_fail_preflight() {
        let backend = backend_root();
        let folder = fixture();
        let resources = folder.join("resources");
        fs::create_dir_all(resources.join("assets/Case")).unwrap();
        fs::create_dir_all(resources.join("assets/case")).unwrap();
        fs::write(resources.join("assets/Case/file.txt"), "same").unwrap();
        fs::write(resources.join("assets/case/FILE.txt"), "same").unwrap();
        let mut manifest = AssetManifest::default();
        manifest
            .register("first", "assets/Case/file.txt", &resources)
            .unwrap();
        manifest
            .register("second", "assets/case/FILE.txt", &resources)
            .unwrap();
        let mut document = no_resource_document();
        document.asset_manifest = serde_json::to_value(manifest).unwrap();
        let destination = folder.join("case-player");
        assert!(
            export(&document, &resources, &backend, &backend, &destination)
                .unwrap_err()
                .contains("collide")
        );
        assert!(!destination.exists());

        fs::create_dir_all(resources.join("assets/gpu")).unwrap();
        fs::write(
            resources.join("assets/gpu/forward.hlsl"),
            "different selected-project shader",
        )
        .unwrap();
        let mut manifest = AssetManifest::default();
        manifest
            .register("conflict", "assets/gpu/forward.hlsl", &resources)
            .unwrap();
        document.asset_manifest = serde_json::to_value(manifest).unwrap();
        bind_include_source(&mut document, "#include \"forward.hlsl\"\n");
        let destination = folder.join("backend-player");
        assert!(
            export(&document, &resources, &backend, &backend, &destination)
                .unwrap_err()
                .contains("collide")
        );
        assert!(!destination.exists());
    }
}
