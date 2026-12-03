use crate::{ScriptCompiler, ScriptError, cargo_target_argument};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const PACKAGE: &str = "module_engine_export_worker";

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

pub(crate) fn configure(
    command: &mut Command,
    compiler: &ScriptCompiler,
    host: &str,
    sdk: &Path,
    workspace: &Path,
    target: &Path,
) {
    let mut flags = inherited_flags(host);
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
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_PROFILE_DEV_CODEGEN_UNITS", "1")
        .env("CARGO_BUILD_BUILD_DIR", cargo_target_argument(target));
}

fn inherited_flags(host: &str) -> Vec<OsString> {
    // Cargo's encoded variant preserves flags containing spaces.
    if let Some(flags) = env::var_os("CARGO_ENCODED_RUSTFLAGS") {
        return vec![flags];
    }
    let target = host.to_ascii_uppercase().replace('-', "_");
    env::var("RUSTFLAGS")
        .or_else(|_| env::var(format!("CARGO_TARGET_{target}_RUSTFLAGS")))
        .or_else(|_| env::var("CARGO_BUILD_RUSTFLAGS"))
        .unwrap_or_default()
        .split_whitespace()
        .map(OsString::from)
        .collect()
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
