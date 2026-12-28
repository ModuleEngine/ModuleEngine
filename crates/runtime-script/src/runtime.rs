//! Installed runtime for scheduled source-backed systems.
use crate::{CompiledProgramStore, CompiledScript, ScriptCompiler, ScriptKind};
use module_engine_core::{
    CapabilityOwner, ContractRef, ModuleManifest, RUST_STATIC_ABI, ResourceAccess,
    SystemDescriptor, SystemPort, SystemRegistry,
};
use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};

pub const SCRIPT_RUNTIME_CONTRACT: &str = "script.runtime@1";

pub enum ScriptInput<'a> {
    Authored {
        sdk: &'a Path,
        source: &'a str,
        programs: Option<&'a Arc<CompiledProgramStore>>,
        cancelled: &'a AtomicBool,
    },
    Packaged {
        manifest: &'a Path,
        asset_root: &'a Path,
    },
    Export {
        sdk: &'a Path,
        source: &'a str,
    },
}

/// Prepares the shared worker protocol. Sessions still own their worker
/// instances and commit/reject ticks through the same protocol.
pub trait ScriptRuntime: Send + Sync {
    fn prepare(&self, input: ScriptInput<'_>) -> Result<CompiledScript, String>;
}

#[derive(Clone, Default)]
pub struct ScriptRuntimeRegistry {
    provider: Option<Arc<dyn ScriptRuntime>>,
}

impl ScriptRuntimeRegistry {
    pub fn register(
        &mut self,
        manifest: &ModuleManifest,
        provider: impl ScriptRuntime + 'static,
    ) -> Result<(), String> {
        manifest.validate()?;
        let contract: ContractRef = SCRIPT_RUNTIME_CONTRACT
            .parse()
            .expect("script runtime contract");
        contract.require("Scheduled Script Runtime", &manifest.provides)?;
        let abi: ContractRef = RUST_STATIC_ABI.parse().expect("native ABI constant");
        abi.require(
            "Scheduled Script Runtime ABI",
            std::slice::from_ref(&manifest.abi),
        )?;
        if self.provider.is_some() {
            return Err(format!("A provider for {contract} is already installed"));
        }
        self.provider = Some(Arc::new(provider));
        Ok(())
    }

    pub fn resolve(&self) -> Result<&dyn ScriptRuntime, String> {
        self.provider
            .as_deref()
            .ok_or_else(|| format!("No installed provider for {SCRIPT_RUNTIME_CONTRACT}"))
    }
}

struct RustRuntime;

impl ScriptRuntime for RustRuntime {
    fn prepare(&self, input: ScriptInput<'_>) -> Result<CompiledScript, String> {
        match input {
            ScriptInput::Authored {
                sdk,
                source,
                programs,
                cancelled,
            } => {
                let mut compiler = ScriptCompiler::new(sdk.into(), sdk.join(".work/game-scripts"));
                if let Some(programs) = programs {
                    compiler = compiler.with_program_store(programs.clone());
                }
                compiler.compile_kind_cancellable(source, ScriptKind::Update, cancelled)
            }
            ScriptInput::Packaged {
                manifest,
                asset_root,
            } => CompiledScript::load_precompiled(manifest, asset_root),
            ScriptInput::Export { sdk, source } => {
                ScriptCompiler::new(sdk.into(), sdk.join(".work/game-export-scripts"))
                    .compile_for_export(source, ScriptKind::Update)
            }
        }
        .map_err(|error| error.to_string())
    }
}

// A separate provider keeps the packaged dispatch table free of compiler
// and export entry points. A flag on RustRuntime would retain both branches.
struct PackagedRustRuntime;

impl ScriptRuntime for PackagedRustRuntime {
    fn prepare(&self, input: ScriptInput<'_>) -> Result<CompiledScript, String> {
        let ScriptInput::Packaged {
            manifest,
            asset_root,
        } = input
        else {
            return Err("The packaged Rust runtime accepts only precompiled workers".into());
        };
        CompiledScript::load_precompiled(manifest, asset_root).map_err(|error| error.to_string())
    }
}

pub fn install_packaged_rust_runtime(registry: &mut ScriptRuntimeRegistry) -> Result<(), String> {
    install_provider(registry, PackagedRustRuntime)
}

pub fn install_rust_runtime(registry: &mut ScriptRuntimeRegistry) -> Result<(), String> {
    install_provider(registry, RustRuntime)
}

fn install_provider(
    registry: &mut ScriptRuntimeRegistry,
    provider: impl ScriptRuntime + 'static,
) -> Result<(), String> {
    let mut manifest = ModuleManifest::native(
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        CapabilityOwner::Engine,
    );
    manifest.provides.push(SCRIPT_RUNTIME_CONTRACT.parse()?);
    registry.register(&manifest, provider)
}

pub fn install_rust_system(registry: &mut SystemRegistry) -> Result<(), String> {
    registry.register(
        SystemDescriptor {
            id: "custom.rust.update".into(),
            state_schema: "owned-rust-state-v1".into(),
            components: vec![],
            requires: vec![],
            ports: vec![
                SystemPort {
                    name: "world".into(),
                    data_type: "GameWorld".into(),
                    access: ResourceAccess::ReadWrite,
                },
                SystemPort {
                    name: "input".into(),
                    data_type: "GameInput".into(),
                    access: ResourceAccess::Read,
                },
                SystemPort {
                    name: "events".into(),
                    data_type: "GameEvents".into(),
                    access: ResourceAccess::ReadWrite,
                },
            ],
        },
        |_| Err("Rust Custom requires a host-bound compiled instance".into()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeRuntime;

    impl ScriptRuntime for FakeRuntime {
        fn prepare(&self, _: ScriptInput<'_>) -> Result<CompiledScript, String> {
            Err("selected fixture runtime".into())
        }
    }

    #[test]
    fn accepts_the_declared_contract_and_abi_without_using_the_provider_name() {
        let mut registry = ScriptRuntimeRegistry::default();
        assert_eq!(
            registry.resolve().err().unwrap(),
            "No installed provider for script.runtime@1"
        );
        let mut manifest = ModuleManifest::native("fixture.script", "9.2", CapabilityOwner::Engine);
        manifest.provides.push("script.runtime@2".parse().unwrap());
        assert_eq!(
            registry.register(&manifest, FakeRuntime).unwrap_err(),
            "Input 'Scheduled Script Runtime' expects script.runtime@1, provider offers script.runtime@2",
        );
        manifest.provides[0] = SCRIPT_RUNTIME_CONTRACT.parse().unwrap();
        manifest.abi = "rust-static@2".parse().unwrap();
        assert_eq!(
            registry.register(&manifest, FakeRuntime).unwrap_err(),
            "Input 'Scheduled Script Runtime ABI' expects rust-static@1, provider offers rust-static@2",
        );
        manifest.abi = RUST_STATIC_ABI.parse().unwrap();
        registry.register(&manifest, FakeRuntime).unwrap();
        assert!(install_rust_runtime(&mut registry).is_err());
        assert_eq!(
            registry
                .resolve()
                .unwrap()
                .prepare(ScriptInput::Export {
                    sdk: Path::new("."),
                    source: ""
                })
                .err()
                .unwrap(),
            "selected fixture runtime",
        );
    }
}
