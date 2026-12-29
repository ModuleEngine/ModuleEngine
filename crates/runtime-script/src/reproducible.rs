use crate::{ScriptCompiler, ScriptError, cargo_target_argument};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const PACKAGE: &str = "module_engine_export_worker";
pub const SDK_CORE_ROLE_SOURCE: &str = "crates/engine-core/builtin_contracts.rs";

/// Carry the selected workspace's package and dependency declarations into a Core SDK.
pub fn sdk_workspace_manifest(root_manifest: &str) -> Result<String, &'static str> {
    let (_, declarations) = root_manifest
        .split_once("[workspace.package]")
        .ok_or("SDK source workspace metadata missing")?;
    Ok(format!(
        "[workspace]\nmembers=[\"crates/engine-core\"]\nresolver=\"3\"\n\n[workspace.package]{declarations}"
    ))
}

pub(crate) fn stage_sdk(root: &Path, workspace: &Path) -> Result<(), ScriptError> {
    let sdk = workspace.join("sdk");
    let relative_core = "crates/engine-core";
    let source = root.join(relative_core);
    let destination = sdk.join(relative_core);
    let setup = |error: io::Error| ScriptError::Setup(format!("Stage Custom export SDK: {error}"));
    let manifest = fs::read_to_string(root.join("Cargo.toml")).map_err(setup)?;
    let manifest =
        sdk_workspace_manifest(&manifest).map_err(|error| ScriptError::Setup(error.to_owned()))?;

    // Cargo hashes the identity of local packages relative to the worker workspace.
    // Give the selected Core a constant relative location in each private build.
    copy_sources(&source.join("src"), &destination.join("src")).map_err(setup)?;
    fs::copy(source.join("Cargo.toml"), destination.join("Cargo.toml")).map_err(setup)?;
    // This declared root module is absent from Core SDKs published before roles.
    let role_source = root.join(SDK_CORE_ROLE_SOURCE);
    match fs::symlink_metadata(&role_source) {
        Ok(metadata) if metadata.is_file() => {
            fs::copy(&role_source, sdk.join(SDK_CORE_ROLE_SOURCE)).map_err(setup)?;
        }
        Ok(_) => {
            return Err(ScriptError::Setup(format!(
                "Unsupported SDK source entry {}",
                role_source.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(setup(error)),
    }
    fs::write(sdk.join("Cargo.toml"), manifest).map_err(setup)?;
    Ok(())
}

fn copy_sources(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_sources(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Unsupported SDK source entry {}", entry.path().display()),
            ));
        }
    }
    Ok(())
}

/// Let Cargo apply its normal configuration and target precedence from the
/// existing worker cwd. Build scripts receive the effective flags as an
/// encoded string, including flags from target tables and the global config.
pub(crate) fn prepare_flag_probe(
    command: &mut Command,
    target: &Path,
) -> Result<PathBuf, ScriptError> {
    let probe = target.join("flag-probe");
    let manifest = probe.join("Cargo.toml");
    let probe_target = cargo_target_argument(&probe.join("target"));
    let setup =
        |error: io::Error| ScriptError::Setup(format!("Prepare Cargo flag selection: {error}"));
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

impl ScriptCompiler {
    /// Preserve Cargo's effective flag selection and remap compiler source paths
    /// for a Player distribution. Both commands must have the same Cargo, current
    /// directory, environment and implicit target. No settings escape the child.
    pub fn configure_player_paths(
        &self,
        build: &mut Command,
        mut probe: Command,
        target: &Path,
    ) -> Result<(), ScriptError> {
        let backend = build.get_current_dir().ok_or_else(|| {
            ScriptError::Setup("Expected the Player backend as Cargo working directory".into())
        })?;
        let scratch =
            crate::cleanup::OwnedTarget::create(target, "flags").map_err(ScriptError::Setup)?;
        let selected = prepare_flag_probe(&mut probe, &scratch.directory)?;
        let result = crate::run_bounded(
            probe,
            vec![],
            self.compile_timeout,
            &std::sync::atomic::AtomicBool::new(false),
            None,
        )?;
        if !result.success {
            return Err(ScriptError::Compile(format!(
                "Player target flags could not be resolved: {}{}",
                result.stderr, result.stdout
            )));
        }
        let configured = fs::read_to_string(selected)
            .map_err(|error| ScriptError::Setup(format!("Read Player Cargo flags: {error}")))?;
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
                    return Err(ScriptError::Setup(
                        "Player source path contains the Cargo flag separator".into(),
                    ));
                }
            }
        }
        build.env("CARGO_ENCODED_RUSTFLAGS", flags.join(OsStr::new("\x1f")));
        Ok(())
    }
}

pub(crate) fn configure(
    command: &mut Command,
    compiler: &ScriptCompiler,
    host: &str,
    sdk: &Path,
    workspace: &Path,
    target: &Path,
    configured: &str,
) {
    let mut flags = Vec::new();
    if !configured.is_empty() {
        flags.push(OsString::from(configured));
    }
    flags.extend(["-Ccodegen-units=1", "-Cdebuginfo=0", "-Cstrip=debuginfo"].map(OsString::from));
    if host.ends_with("-msvc") {
        flags.extend(["-Clink-arg=/Brepro", "-Clink-arg=/DEBUG:NONE"].map(OsString::from));
    }

    let home = env::home_dir();
    let cargo_home = compiler
        .cargo_home
        .clone()
        .or_else(|| home.as_ref().map(|path| path.join(".cargo")));
    let rustup_home = compiler
        .rustup_home
        .clone()
        .or_else(|| env::var_os("RUSTUP_HOME").map(PathBuf::from))
        .or_else(|| home.as_ref().map(|path| path.join(".rustup")));
    for (path, logical) in [
        (Some(env::temp_dir()), "/module-engine/temp"),
        (cargo_home, "/module-engine/cargo"),
        (rustup_home, "/module-engine/rustup"),
        (Some(sdk.to_path_buf()), "/module-engine/sdk"),
        (Some(workspace.to_path_buf()), "/module-engine/worker"),
        (Some(target.to_path_buf()), "/module-engine/target"),
    ] {
        if let Some(path) = path {
            remap(&mut flags, &workspace.join(path), logical);
        }
    }

    command
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join(OsStr::new("\x1f")))
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_PROFILE_DEV_CODEGEN_UNITS", "1")
        .env("CARGO_BUILD_BUILD_DIR", cargo_target_argument(target));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_sdk_preserves_crate_root_rust_modules() {
        let fixture = crate::TestArtifactGuard::new(&env::temp_dir(), "export-sdk-root").unwrap();
        let root = fixture.path().join("source");
        let core = root.join("crates/engine-core");
        let worker = fixture.path().join("worker");
        fs::create_dir_all(core.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace.package]\nversion=\"0.4.0\"\n",
        )
        .unwrap();
        fs::write(
            core.join("Cargo.toml"),
            "[package]\nname=\"module-engine-core\"\n",
        )
        .unwrap();
        fs::write(
            core.join("src/lib.rs"),
            "#[path = \"../builtin_contracts.rs\"]\nmod builtin_contracts;",
        )
        .unwrap();
        fs::write(
            core.join("builtin_contracts.rs"),
            "pub const VERSION: u32 = 1;",
        )
        .unwrap();
        fs::write(core.join("build.rs"), "unlisted build script").unwrap();
        stage_sdk(&root, &worker).unwrap();

        let staged = worker.join("sdk/crates/engine-core");
        for relative in ["Cargo.toml", "src/lib.rs", "builtin_contracts.rs"] {
            assert_eq!(
                fs::read(core.join(relative)).unwrap(),
                fs::read(staged.join(relative)).unwrap()
            );
        }
        assert!(!staged.join("build.rs").exists());

        // A source workspace from before the new declaration still stages.
        fs::remove_file(core.join("builtin_contracts.rs")).unwrap();
        fs::write(core.join("src/lib.rs"), "").unwrap();
        stage_sdk(&root, &fixture.path().join("legacy-worker")).unwrap();
    }
}
