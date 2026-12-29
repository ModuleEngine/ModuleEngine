use crate::InstallContext;
use module_engine_core::{CompositionContext, ModuleRegistry, SystemRegistry};
use module_engine_host_services::HostServiceRegistry;
use module_engine_script::ScriptRuntimeRegistry;
use std::{collections::BTreeSet, path::Path};

pub fn compiled_features() -> BTreeSet<String> {
    crate::install::COMPILED_NATIVE_FEATURES
        .iter()
        .copied()
        .map(str::to_owned)
        .collect()
}

pub fn composition_at(root: &Path) -> Result<CompositionContext, String> {
    composition_with(root, |_, _| Ok(()))
}

/// Native applications can install additional source contracts in this same
/// catalog before module/schema metadata is synchronized. This does not change
/// document activity or the authored execution order.
pub fn composition_with(
    root: &Path,
    install: impl FnOnce(&mut ModuleRegistry, &mut SystemRegistry) -> Result<(), String>,
) -> Result<CompositionContext, String> {
    let features = compiled_features();
    let (mut modules, mut systems) = catalogs_at(root, &features)?;
    install(&mut modules, &mut systems)?;
    with_animation(modules, systems, &features)
}

/// Assemble a native game's catalog from Core, the compiled packages, and
/// the game's registrations. Unlike the stock player this does not install
/// the spin example or the compatibility Rust update system.
pub fn native_game_with(
    root: &Path,
    install: impl FnOnce(&mut ModuleRegistry, &mut SystemRegistry) -> Result<(), String>,
) -> Result<CompositionContext, String> {
    let features = compiled_features();
    let mut modules =
        modules_for_features(ModuleRegistry::builtin_without_scripts(), root, &features)?;
    let mut systems = native_systems(&features)?;
    install(&mut modules, &mut systems)?;
    with_animation(modules, systems, &features)
}

pub(crate) fn native_systems(features: &BTreeSet<String>) -> Result<SystemRegistry, String> {
    let mut systems = SystemRegistry::builtin();
    InstallContext::Systems(&mut systems).install_selected(features)?;
    Ok(systems)
}

/// Editor metadata checks can model a smaller compiled Player using only the
/// source packages actually available in this binary. This is installation
/// metadata, never a second document activation list.
pub fn composition_for_features(
    root: &Path,
    features: &BTreeSet<String>,
) -> Result<CompositionContext, String> {
    let (modules, systems) = catalogs_at(root, features)?;
    with_animation(modules, systems, features)
}

fn with_animation(
    modules: ModuleRegistry,
    systems: SystemRegistry,
    features: &BTreeSet<String>,
) -> Result<CompositionContext, String> {
    let mut composition = CompositionContext::new(modules, systems)?;
    composition.animation = module_engine_animation_composition::catalog(
        features.contains("animation-gltf"),
        features.contains("animation-solvers"),
    )?
    .into();
    Ok(composition)
}

fn modules_for_features(
    mut modules: ModuleRegistry,
    root: &Path,
    features: &BTreeSet<String>,
) -> Result<ModuleRegistry, String> {
    if !features.is_subset(&compiled_features()) {
        return Err("Player package requests native features absent from this build".into());
    }
    InstallContext::Modules {
        registry: &mut modules,
        resource_root: root,
    }
    .install_selected(features)?;
    Ok(modules)
}

fn catalogs_at(
    root: &Path,
    features: &BTreeSet<String>,
) -> Result<(ModuleRegistry, SystemRegistry), String> {
    let modules = modules_for_features(ModuleRegistry::builtin(), root, features)?;
    let systems = if features == &compiled_features() {
        installed_systems()?.clone()
    } else {
        systems_for_features(features)?
    };
    Ok((modules, systems))
}

/// Shared source catalog. Registering factories performs no asset or GPU setup.
pub(crate) fn installed_systems() -> Result<&'static SystemRegistry, String> {
    static SYSTEMS: std::sync::OnceLock<Result<SystemRegistry, String>> =
        std::sync::OnceLock::new();
    SYSTEMS
        .get_or_init(|| systems_for_features(&compiled_features()))
        .as_ref()
        .map_err(Clone::clone)
}

fn systems_for_features(features: &BTreeSet<String>) -> Result<SystemRegistry, String> {
    let mut systems = SystemRegistry::builtin();
    crate::source_modules::install(&mut systems)?;
    InstallContext::Systems(&mut systems).install_selected(features)?;
    InstallContext::Systems(&mut systems).install_rust_custom()?;
    Ok(systems)
}

/// Editor Play and export accept authored input. Standalone packages use
/// `packaged_script_runtimes` and never install this compiler-capable provider.
pub fn script_runtime_registry() -> Result<ScriptRuntimeRegistry, String> {
    static RUNTIMES: std::sync::OnceLock<Result<ScriptRuntimeRegistry, String>> =
        std::sync::OnceLock::new();
    RUNTIMES
        .get_or_init(|| {
            let mut runtimes = ScriptRuntimeRegistry::default();
            module_engine_script::install_rust_runtime(&mut runtimes)?;
            Ok(runtimes)
        })
        .clone()
}

pub(crate) fn packaged_script_runtimes(
    modules: &ModuleRegistry,
) -> Result<ScriptRuntimeRegistry, String> {
    let mut runtimes = ScriptRuntimeRegistry::default();
    if modules
        .descriptors()
        .iter()
        .any(|module| module.script_mode() == Some(module_engine_core::ScriptMode::Update))
    {
        InstallContext::ScriptRuntimes(&mut runtimes).install_rust_custom()?;
    }
    Ok(runtimes)
}

#[cfg(test)]
#[test]
fn native_catalog_skips_script_contracts_sources_and_worker_provider() {
    let modules = ModuleRegistry::builtin_without_scripts();
    let stock = ModuleRegistry::builtin();
    for id in ["custom.rust", "custom.rust.update"] {
        assert!(stock.descriptor(id).is_some());
        assert!(stock.delivery_source(id).is_some());
        assert!(modules.descriptor(id).is_none());
        assert!(modules.module_version(id).is_none());
        assert!(modules.delivery_source(id).is_none());
        assert!(modules.capability_metadata(id).is_none());
    }
    assert!(
        packaged_script_runtimes(&modules)
            .unwrap()
            .resolve()
            .is_err()
    );
}

#[cfg(test)]
#[test]
fn packaged_registry_rejects_both_compiler_inputs_before_opening_an_sdk() {
    use module_engine_script::ScriptInput;
    let registry = packaged_script_runtimes(&ModuleRegistry::builtin()).unwrap();
    let runtime = registry.resolve().unwrap();
    let sdk = Path::new("Cargo.toml"); // An ordinary file, not an SDK root.
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    for input in [
        ScriptInput::Authored {
            sdk,
            source: "",
            programs: None,
            cancelled: &cancelled,
        },
        ScriptInput::Export { sdk, source: "" },
    ] {
        assert_eq!(
            runtime.prepare(input).unwrap_err(),
            "The packaged Rust runtime accepts only precompiled workers"
        );
    }
}

pub fn service_registry() -> Result<HostServiceRegistry, String> {
    services_with_state_root(None)
}

/// The application selects a writable user-data root. Registering a factory
/// performs no IO; only an explicitly requested service can open that root.
pub fn service_registry_at(state_root: std::path::PathBuf) -> Result<HostServiceRegistry, String> {
    services_with_state_root(Some(&state_root))
}

fn services_with_state_root(state_root: Option<&Path>) -> Result<HostServiceRegistry, String> {
    let mut services = HostServiceRegistry::new();
    InstallContext::Services {
        registry: &mut services,
        state_root,
    }
    .install_selected(&compiled_features())?;
    Ok(services)
}

#[cfg(feature = "persistence")]
pub(crate) fn default_state_root() -> Result<std::path::PathBuf, String> {
    state_root_from_environment(
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("HOME"),
    )
}

#[cfg(feature = "persistence")]
fn state_root_from_environment(
    local: Option<std::ffi::OsString>,
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<std::path::PathBuf, String> {
    // No package/cwd fallback: a tools-free package may be read-only.
    let absolute = |value: Option<std::ffi::OsString>| {
        value
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    if let Some(path) = absolute(local).or_else(|| absolute(xdg)) {
        return Ok(path.join("ModuleEngine").join("profiles"));
    }
    if let Some(path) = absolute(home) {
        return Ok(path.join(".local/share/ModuleEngine/profiles"));
    }
    Err(
        "A writable per-user state root is required; no absolute user-data directory is configured"
            .into(),
    )
}

#[cfg(all(test, feature = "persistence"))]
mod state_root_tests {
    use super::state_root_from_environment;
    use std::{ffi::OsString, path::PathBuf};

    fn absolute(name: &str) -> PathBuf {
        let root = if cfg!(windows) {
            PathBuf::from(r"E:\g1-state-root-test")
        } else {
            PathBuf::from("/g1-state-root-test")
        };
        root.join(name)
    }

    #[test]
    fn default_state_root_preserves_absolute_precedence_and_home_suffix() {
        let local = absolute("local");
        let xdg = absolute("xdg");
        let home = absolute("home");
        assert_eq!(
            state_root_from_environment(
                Some(local.clone().into_os_string()),
                Some(xdg.clone().into_os_string()),
                Some(home.clone().into_os_string()),
            )
            .unwrap(),
            local.join("ModuleEngine/profiles")
        );
        assert_eq!(
            state_root_from_environment(None, Some(xdg.clone().into_os_string()), None).unwrap(),
            xdg.join("ModuleEngine/profiles")
        );
        assert_eq!(
            state_root_from_environment(None, None, Some(home.clone().into_os_string())).unwrap(),
            home.join(".local/share/ModuleEngine/profiles")
        );
    }

    #[test]
    fn default_state_root_skips_empty_relative_and_drive_relative_candidates() {
        let xdg = absolute("xdg");
        let home = absolute("home");
        for invalid in [
            "",
            "relative-data",
            r"E:relative-data",
            r"\rooted-without-drive",
        ] {
            assert_eq!(
                state_root_from_environment(
                    Some(OsString::from(invalid)),
                    Some(xdg.clone().into_os_string()),
                    None,
                )
                .unwrap(),
                xdg.join("ModuleEngine/profiles"),
                "LOCALAPPDATA={invalid:?}"
            );
            assert_eq!(
                state_root_from_environment(
                    Some(OsString::from(invalid)),
                    Some(OsString::from("relative-xdg")),
                    Some(home.clone().into_os_string()),
                )
                .unwrap(),
                home.join(".local/share/ModuleEngine/profiles"),
                "LOCALAPPDATA={invalid:?}, relative XDG_DATA_HOME"
            );
        }
    }

    #[test]
    fn default_state_root_rejects_missing_or_all_invalid_candidates() {
        assert!(state_root_from_environment(None, None, None).is_err());
        assert!(
            state_root_from_environment(
                Some(OsString::new()),
                Some(OsString::from("relative-xdg")),
                Some(OsString::from("relative-home")),
            )
            .is_err()
        );
    }
}
