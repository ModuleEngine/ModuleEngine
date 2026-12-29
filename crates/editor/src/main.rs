//! Native ModuleEngine editor and deterministic command-line verification.

mod activity;
#[cfg(all(feature = "verification", feature = "arpg"))]
mod animation_bench;
mod app;
mod app_icon;
mod assets_ui;
#[cfg(feature = "verification")]
mod async_game_editor;
mod authoring;
#[cfg(feature = "bench")]
mod bench;
mod canvas;
mod component_inspector;
mod distribution;
#[cfg(feature = "verification")]
mod engine_profile_verification;
mod engine_profiles;
#[cfg(all(feature = "verification", feature = "g1"))]
mod g1_verification;
mod game_host;
mod game_package;
mod game_templates;
mod game_ui;
#[cfg(all(feature = "verification", feature = "arpg"))]
mod game_verification;
mod game_worker;
#[cfg(all(feature = "verification", feature = "arpg"))]
mod game_worker_verification;
mod host;
#[cfg(feature = "mf-hot-path-probe")]
mod hot_path_bench;
mod layout;
mod material_asset_ui;
mod material_preview;
mod native_dialogs;
mod native_game_panel;
mod player;
#[cfg(feature = "verification")]
mod player_settings_verification;
#[cfg(feature = "verification")]
mod post_effect_verification;
mod project;
#[cfg(all(feature = "verification", feature = "puzzle"))]
mod puzzle_verification;
#[cfg(feature = "verification")]
mod render_settings_verification;
mod runtime_delivery;
#[cfg(any(test, feature = "verification"))]
mod scalar;
#[cfg(feature = "verification")]
mod scene_assets_verification;
mod scene_tools;
mod scene_view_ui;
#[cfg(test)]
mod schedule_replay;
#[cfg(feature = "verification")]
mod settings_verification;
#[cfg(test)]
mod source_modules;
mod team_custom_consent;
#[cfg(feature = "verification")]
mod ui_capture;
#[cfg(feature = "verification")]
mod verification;
mod workspace_files;

use module_engine_core::Frame;
#[cfg(test)]
use module_engine_core::ModuleRegistry;
#[cfg(feature = "verification")]
use module_engine_core::{ControlCommand, ScriptMode};
#[cfg(any(test, feature = "verification"))]
use module_engine_core::{GraphDocument, Runtime, ScriptContext, WorldKind, demo_document};
#[cfg(feature = "verification")]
use module_engine_script::{CompiledScript, ScriptCompiler, ScriptKind};
#[cfg(feature = "verification")]
use std::collections::{BTreeMap, BTreeSet};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A serialized verify process owns all the retired workers and GPU jobs here.
/// Drop this after the test's fixtures and before its validation guard.
#[cfg(test)]
struct FinishSerialRenderTest;

#[cfg(test)]
impl Drop for FinishSerialRenderTest {
    fn drop(&mut self) {
        if std::env::var_os("MODULE_ENGINE_VERIFY_SERIAL").as_deref() == Some("1".as_ref()) {
            let workers = game_worker::finish_after_ui();
            let gpu = module_engine_player::gpu_presentation::finish_gpu_retirements();
            if !std::thread::panicking() {
                workers.expect("retire test Game workers and preparation");
                gpu.expect("retire test GPU owners");
            }
        }
    }
}

// Linux nextest runs each libtest case in a separate process. Even a graph-only
// Editor fixture can start a Mesa preview. Join after *all* locals on the named
// test thread have dropped, including any other Editor or Game worker it owns.
#[cfg(all(test, target_os = "linux"))]
fn register_isolated_editor_teardown() {
    thread_local! {
        static FINISH: FinishSerialRenderTest = const { FinishSerialRenderTest };
    }
    if std::env::var("NEXTEST_EXECUTION_MODE").as_deref() == Ok("process-per-test")
        && let Ok(case) = std::env::var("NEXTEST_TEST_NAME")
        && std::thread::current().name() == Some(case.as_str())
    {
        FINISH.with(|_| {});
    }
}

#[cfg(test)]
macro_rules! requires_editor_vulkan {
    () => {
        module_engine_vulkan::requires_capabilities!(Vulkan, Dxc);
        let _finish_render_test = $crate::FinishSerialRenderTest;
    };
}
#[cfg(test)]
pub(crate) use requires_editor_vulkan;

fn main() {
    let result = run();
    // The native window is already closed. Finish detached Game owners here
    // so their persistent Custom children are destroyed before process exit.
    let cleanup = game_worker::finish_after_ui();
    // All producers are stopped before joining GUI-owned GPU retirements.
    let gpu_cleanup = module_engine_player::gpu_presentation::finish_gpu_retirements()
        .map(|_| ())
        .map_err(|error| error.to_string());
    let validation = if std::env::args().any(|arg| {
        (cfg!(feature = "bench") && arg == "--bench-scene")
            || (cfg!(feature = "verification") && arg == "--legacy-verify-check")
            || (cfg!(feature = "mf-hot-path-probe") && arg == "--animation-load")
    }) {
        let errors = module_engine_vulkan::validation_error_count();
        if errors == 0 {
            Ok(())
        } else {
            Err(format!("Vulkan validation reported {errors} errors"))
        }
    } else {
        Ok(())
    };
    if let Err(error) = result.and(cleanup).and(gpu_cleanup).and(validation) {
        eprintln!("ModuleEngine: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let (args, requested_profile) = parse_profile(std::env::args().skip(1).collect())?;
    if args
        .first()
        .is_some_and(|arg| arg == "--verify-native-panel")
    {
        #[cfg(not(feature = "verification"))]
        return Err(
            "--verify-native-panel requires an Editor built with --features verification".into(),
        );
        #[cfg(feature = "verification")]
        {
            if args.len() != 1 || requested_profile.is_some() {
                return Err("--verify-native-panel only accepts input on a private pipe".into());
            }
            return native_game_panel::verification::run();
        }
    }
    #[cfg(not(feature = "verification"))]
    if args.first().is_some_and(|arg| arg == "--async-game-editor") {
        return Err("Async Game Editor prototype requires verification feature".into());
    }
    #[cfg(feature = "verification")]
    if args.first().is_some_and(|arg| arg == "--async-game-editor") {
        if args.len() != 2 || requested_profile.is_some() {
            return Err("Usage: Editor --async-game-editor <absolute isolated config.json>".into());
        }
        return async_game_editor::run(Path::new(&args[1]));
    }
    let player_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|p| p.join("player.json").is_file());
    if player_root.is_some()
        && args.first().is_some_and(|arg| {
            !matches!(
                arg.as_str(),
                "--play" | "--game-check" | "--player-benchmark" | "--help" | "-h"
            )
        })
    {
        return Err(
            "This is a standalone Player package. Editor/Engine commands are unavailable.".into(),
        );
    }
    #[cfg(not(feature = "verification"))]
    if let Some(command) = args.first().filter(|arg| {
        matches!(
            arg.as_str(),
            "--legacy-verify-check"
                | "--engine-profile-check"
                | "--puzzle-check"
                | "--g1-check"
                | "--game-worker-check"
                | "--editor-benchmark"
                | "--editor-authoring-benchmark"
                | "--scene-assets-check"
                | "--material-check"
                | "--material-applied-check"
                | "--animation-bench"
                | "--animation-contract-check"
                | "--post-effect-baseline"
                | "--post-effect-check"
                | "--player-benchmark"
                | "--game-check"
                | "--editor-ui-check"
                | "--render-settings-check"
                | "--new-settings-sample"
                | "--settings-check"
                | "--integration-check"
                | "--self-check"
        )
    }) {
        return Err(format!(
            "{command} requires an Editor built with --features verification"
        ));
    }
    #[cfg(not(feature = "mf-hot-path-probe"))]
    if args.first().is_some_and(|arg| arg == "--animation-load") {
        return Err(
            "--animation-load requires an Editor built with --features mf-hot-path-probe".into(),
        );
    }
    #[cfg(feature = "verification")]
    let mut args = args;
    #[cfg(feature = "verification")]
    if args
        .first()
        .is_some_and(|arg| arg == "--legacy-verify-check")
    {
        args.remove(0);
        let command = args.first().map(String::as_str).unwrap_or_default();
        if !matches!(
            command,
            "--integration-check"
                | "--settings-check"
                | "--game-check"
                | "--editor-ui-check"
                | "--scene-assets-check"
                | "--game-worker-check"
        ) {
            return Err(format!("Unsupported legacy verification check {command:?}"));
        }
        use module_engine_vulkan::verification::{Capability, unavailable};
        let missing = unavailable(&[Capability::Vulkan, Capability::Dxc])?;
        if !missing.is_empty() {
            println!("Skipped {command}: {}", missing.join(" | "));
            return Ok(());
        }
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("ModuleEngine {}", env!("CARGO_PKG_VERSION"));
        println!(
            "  module-engine-editor [project.json] [--profile full|team]\n  module-engine-editor --new <template> [project.json]\n  module-engine-editor --play game-project.json\n  module-engine-editor --export-game game-project.json folder\n  module-engine-editor --check project.json\n  module-engine-editor --render project.json output.png\n  module-engine-editor --allow-team-custom-rust project.json\n  module-engine-editor --export project.json folder\n  module-engine-editor --export-team project.json folder\n  module-engine-editor --migrate-copy source.json new-project.json <engine-profile>"
        );
        println!("  module-engine-editor {}", component_inspector::USAGE);
        let templates = module_engine_editor_composition::authoring()
            .templates()
            .map(|template| template.id);
        let installed = std::iter::once(module_engine_editor_composition::ProjectTemplate::Empty.0)
            .chain(templates)
            .collect::<Vec<_>>();
        println!("  Installed templates: {}", installed.join(", "));
        let profiles = engine_profiles::ProfileKind::installed();
        println!(
            "  Installed Engine profiles: {}",
            profiles
                .iter()
                .map(|profile| profile.source_feature().unwrap_or("neutral"))
                .collect::<Vec<_>>()
                .join(", ")
        );
        #[cfg(feature = "verification")]
        println!(
            "  module-engine-editor --self-check [output-folder]\n  module-engine-editor --integration-check [output-folder]\n  module-engine-editor --settings-check [output-folder]\n  module-engine-editor --editor-ui-check game-project.json output-folder\n  module-engine-editor --scene-assets-check game-project.json output-folder\n  module-engine-editor --game-worker-check game-project.json output-folder\n  module-engine-editor --game-check game-project.json [output-folder]\n  module-engine-editor --editor-benchmark game-project.json output-folder\n  module-engine-editor --player-benchmark game-project.json [output-folder]\n  module-engine-editor --render-settings-check output-folder\n  module-engine-editor --new-settings-sample output-folder\n  module-engine-editor --engine-profile-check project.json output-folder\n  module-engine-editor --g1-check crate-garden/project.json output-folder\n  module-engine-editor --puzzle-check puzzle-project.json output-folder"
        );
        println!(
            "\nMouse: drag nodes; output pin -> compatible input pin; double click compound.\n3D: drag to orbit; wheel to zoom. See README.md and README.ru.md for documentation.\nScene: hold RMB + WASD to fly, Q/E down/up, mouse to look, RMB+wheel speed, G/R/S tools, MMB orbit, Shift+MMB pan, wheel zoom, F frame, Escape cancel."
        );
        return Ok(());
    }
    #[cfg(feature = "verification")]
    if matches!(
        args.first().map(String::as_str),
        Some("--self-check" | "--integration-check" | "--settings-check")
    ) && project::source_root().ends_with(".sdk")
    {
        return Err("Built-in source fixtures require a Full source checkout. Use --check <project.json> to verify a Team project with its saved Custom Rust permission.".into());
    }
    use module_engine_editor_composition::ProjectTemplate;
    let command = args.first().map(String::as_str);
    let template = match command {
        Some("--new-game" | "--game-check" | "--game-worker-check") => {
            Some(ProjectTemplate::TwoArenas)
        }
        Some("--new-puzzle" | "--puzzle-check") => Some(ProjectTemplate::Puzzle),
        Some("--new-g1" | "--g1-check") => Some(ProjectTemplate::G1),
        _ => None,
    };
    if let Some(required) = template
        && !required.installed()
    {
        return Err(format!(
            "Project template {} is absent from this Editor composition",
            required.0
        ));
    }
    match args.first().map(String::as_str) {
        Some("--inspect-component") => {
            if requested_profile.is_some() {
                return Err(component_inspector::USAGE.into());
            }
            return component_inspector::run(&args[1..]);
        }
        Some("--allow-team-custom-rust") => {
            let [_, path] = args.as_slice() else {
                return Err("Usage: --allow-team-custom-rust <project.json>".into());
            };
            let path = Path::new(path);
            let document = project::open(path)?;
            let mut distribution = distribution::detect(path, &document, requested_profile)?;
            distribution.record_custom_consent(team_custom_consent::Choice::Allow)?;
            println!("Custom Rust compilation allowed for {}", path.display());
            return Ok(());
        }
        #[cfg(feature = "bench")]
        Some("--bench-scene") => {
            if requested_profile.is_some() || args.len() != 3 {
                return Err(bench::usage());
            }
            return bench::run(&args[1], Path::new(&args[2]));
        }
        Some("--new") => {
            let (id, destination) = match args.as_slice() {
                [_, id] => (id.as_str(), Path::new("project.json")),
                [_, id, path] => (id.as_str(), Path::new(path)),
                _ => return Err("Usage: --new <template> [project.json]".into()),
            };
            let template = ProjectTemplate::resolve(id)?;
            let profile = engine_profiles::ProfileKind::for_template(template)?;
            // Resolve permissions from the real destination and installation.
            // A build-time source directory is not a package anchor.
            let full_required =
                "Creating a template from the CLI requires a checked Full installation";
            if requested_profile == Some(distribution::DistributionProfile::Team) {
                return Err(full_required.into());
            }
            let seed = module_engine_core::demo_document(module_engine_core::WorldKind::Ecs);
            let distribution = distribution::detect(destination, &seed, requested_profile)
                .map_err(|error| format!("{full_required}: {error}"))?;
            if !distribution.can_author_engine() {
                return Err(full_required.into());
            }
            let backend = &distribution.package_root;
            let current = engine_profiles::neutral_starter(backend)?;
            let source = backend.join("new-project-template.json");
            let saved = workspace_files::new_project_file_with_choice(
                &source,
                destination,
                &current,
                &distribution,
                template,
                engine_profiles::EngineChoice::Selected(profile),
            )?;
            println!("Authored project: {}", saved.path.display());
            return Ok(());
        }
        Some("--inspect-build-composition") => {
            let composition = host::composition_at(&project::source_root())?;
            let services = module_engine_player::service_registry()?;
            let templates: Vec<_> = module_engine_editor_composition::authoring()
                .templates()
                .map(|template| template.id)
                .collect();
            println!(
                "{}",
                serde_json::json!({
                    "vulkan": composition.modules.renderer_adapter("render.vulkan").is_some(),
                    "audio": services.contains(module_engine_host_services::AUDIO_SERVICE_ID),
                    "persistence": services.provider(module_engine_host_services::PREFERENCES_STORAGE_SLOT)
                        == Some(module_engine_host_services::PERSISTENCE_SERVICE_ID),
                    "aabb_physics": composition.systems.descriptor("physics.aabb").is_some(),
                    "physics": composition.systems.descriptors().any(|system| system.id == "physics.rapier"),
                    "animation": composition.animation.solvers().map(|solver| solver.id).collect::<Vec<_>>(),
                    "texture-bake": cfg!(feature = "texture-bake"),
                    "templates": templates,
                })
            );
            return Ok(());
        }
        Some("--inspect-installed-contracts") => {
            let output = Path::new(
                args.get(1)
                    .ok_or("Provide contract inventory JSON destination")?,
            );
            fs::write(
                output,
                serde_json::to_vec_pretty(&engine_profiles::inspected_contracts(
                    &project::source_root(),
                )?)
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
        Some("--migrate-copy") => {
            let source = Path::new(args.get(1).ok_or("Provide legacy source JSON")?);
            let destination = Path::new(args.get(2).ok_or("Provide a different destination JSON")?);
            let kind = engine_profiles::ProfileKind::parse(
                args.get(3)
                    .ok_or("Explicitly select an installed Engine profile")?,
            )?;
            let (saved, report) = workspace_files::migrate_copy(source, destination, kind)?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"path":saved.path,"migration":report})
                )
                .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--engine-profile-check") => {
            let source = Path::new(args.get(1).ok_or("Provide the legacy author project")?);
            let output = Path::new(args.get(2).ok_or("Provide a new evidence directory")?);
            println!(
                "{}",
                serde_json::to_string_pretty(&engine_profile_verification::run(source, output)?)
                    .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(all(feature = "verification", feature = "puzzle"))]
        Some("--puzzle-check") => {
            let source = Path::new(args.get(1).ok_or("Provide puzzle project JSON")?);
            let folder = Path::new(args.get(2).ok_or("Provide separate verification folder")?);
            println!(
                "{}",
                serde_json::to_string_pretty(&puzzle_verification::run(source, folder)?)
                    .map_err(|error| error.to_string())?
            );
            return Ok(());
        }
        Some("--new-puzzle") => {
            let path = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("puzzle-project.json"));
            let document = module_engine_project::externalize_scenes(
                &game_templates::puzzle_document(),
                false,
            )?;
            project::save(&path, &document)?;
            println!("Authored puzzle project: {}", path.display());
            return Ok(());
        }
        Some("--new-g1") => {
            let path = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("crate-garden/project.json"));
            let current = game_templates::g1_document();
            let source = project::source_root().join("g1-template.json");
            let distribution = distribution::detect(&source, &current, requested_profile)?;
            let saved = workspace_files::new_project_file_with_choice(
                &source,
                &path,
                &current,
                &distribution,
                workspace_files::ProjectTemplate::G1,
                engine_profiles::EngineChoice::Selected(engine_profiles::ProfileKind::G1),
            )?;
            println!("Authored Crate Garden project: {}", saved.path.display());
            return Ok(());
        }
        #[cfg(all(feature = "verification", feature = "g1"))]
        Some("--g1-check") => {
            let source = Path::new(args.get(1).ok_or("Provide Crate Garden project JSON")?);
            let folder = Path::new(
                args.get(2)
                    .ok_or("Provide a separate verification folder")?,
            );
            println!(
                "{}",
                serde_json::to_string_pretty(&g1_verification::run(source, folder)?)
                    .map_err(|error| error.to_string())?
            );
            return Ok(());
        }
        #[cfg(all(feature = "verification", feature = "arpg"))]
        Some("--game-worker-check") => {
            let source = Path::new(args.get(1).ok_or("Provide source project JSON")?);
            let output = Path::new(args.get(2).ok_or("Provide separate verification folder")?);
            println!(
                "{}",
                serde_json::to_string_pretty(&game_worker_verification::run(source, output)?)
                    .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--editor-authoring-benchmark") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a source project JSON")?);
            let output = PathBuf::from(args.get(2).ok_or("Provide a new benchmark report path")?);
            let document = project::open(&path)?;
            let package = distribution::detect(&path, &document, requested_profile)?;
            package.validate_document(&document)?;
            return app::performance::run_authoring(document, path, package, &output);
        }
        #[cfg(feature = "verification")]
        Some("--editor-benchmark") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a source project JSON")?);
            let folder = PathBuf::from(args.get(2).ok_or("Provide a separate benchmark folder")?);
            let document = project::open(&path)?;
            let package = distribution::detect(&path, &document, requested_profile)?;
            package.validate_document(&document)?;
            if !package.can_author_engine() {
                return Err(
                    "Editor graph benchmark requires Full with complete source files".into(),
                );
            }
            return app::performance::run(document, path, package, &folder);
        }
        #[cfg(feature = "verification")]
        Some("--scene-assets-check") => {
            let source = Path::new(args.get(1).ok_or("Provide project JSON")?);
            let output = Path::new(args.get(2).ok_or("Provide separate verification folder")?);
            println!(
                "{}",
                serde_json::to_string_pretty(&scene_assets_verification::run(source, output)?)
                    .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--material-check") => {
            let project = Path::new(args.get(1).ok_or("Provide a Full source project JSON")?);
            let fixtures = Path::new(
                args.get(2)
                    .ok_or("Provide the pinned Khronos sample directory")?,
            );
            let output = Path::new(
                args.get(3)
                    .ok_or("Provide a new material evidence folder")?,
            );
            let report =
                app::editor_workflow::material_verification::run(project, fixtures, output)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--material-applied-check") => {
            let project = Path::new(args.get(1).ok_or("Provide the saved project")?);
            let baseline = Path::new(args.get(2).ok_or("Provide the baseline Game capture")?);
            let output = Path::new(args.get(3).ok_or("Provide a new evidence directory")?);
            let report = app::editor_workflow::material_verification::run_applied(
                project, baseline, output,
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
            );
            return Ok(());
        }
        #[cfg(all(feature = "verification", feature = "arpg"))]
        Some("--animation-bench") => {
            let output = Path::new(args.get(1).ok_or("Provide a new evidence folder")?);
            return animation_bench::run(output);
        }
        #[cfg(feature = "mf-hot-path-probe")]
        Some("--mf-hot-path-probe") => {
            let output = Path::new(args.get(1).ok_or("Provide a new evidence folder")?);
            let workload = args.get(2).ok_or("Provide a workload")?;
            let mode = args.get(3).ok_or("Provide a probe mode")?;
            return hot_path_bench::run(output, workload, mode);
        }
        #[cfg(feature = "mf-hot-path-probe")]
        Some("--animation-load") => {
            let output = Path::new(args.get(1).ok_or("Provide a new evidence folder")?);
            let count = args.get(2).ok_or("Provide an animated enemy count")?;
            let mode = args.get(3).ok_or("Provide offscreen, window or micro")?;
            return animation_bench::run_load(output, count, mode);
        }
        #[cfg(feature = "verification")]
        Some("--animation-contract-check") => {
            let source = Path::new(args.get(1).ok_or("Provide the P0 project JSON")?);
            let output = Path::new(args.get(2).ok_or("Provide a new evidence folder")?);
            return app::animation_verification::run(source, output);
        }
        #[cfg(feature = "verification")]
        Some("--post-effect-baseline") => {
            let source = Path::new(args.get(1).ok_or("Provide a Full source project JSON")?);
            let output = Path::new(args.get(2).ok_or("Provide a new evidence folder")?);
            return post_effect_verification::baseline(source, output);
        }
        #[cfg(feature = "verification")]
        Some("--post-effect-check") => {
            let source = Path::new(
                args.get(1)
                    .ok_or("Provide the legacy reference project JSON")?,
            );
            let output = Path::new(
                args.get(2)
                    .ok_or("Provide a new milestone evidence folder")?,
            );
            return app::post_effect_packages::verification::run(source, output);
        }
        #[cfg(feature = "verification")]
        Some("--player-benchmark") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a game project JSON")?);
            let folder = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("outputs/native-player-verification"));
            let root = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let (document, compile) = if root.join("player.json").is_file() {
                (game_package::validate_package(root)?, None)
            } else {
                let document = project::open(&path)?;
                let package = distribution::detect(&path, &document, requested_profile)?;
                package.validate_document(&document)?;
                (document, Some(package.compile_root()?))
            };
            let kind = game_host::world_kind(&document)?;
            return player::run_benchmark(document, root, compile.as_deref(), kind, &folder);
        }
        #[cfg(all(feature = "verification", feature = "arpg"))]
        Some("--game-check") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a game project JSON")?);
            let folder = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("outputs/game-verification"));
            let root = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let (document, compile) = if root.join("player.json").is_file() {
                (game_package::validate_package(root)?, None)
            } else {
                let document = project::open(&path)?;
                let package = distribution::detect(&path, &document, requested_profile)?;
                package.validate_document(&document)?;
                (document, Some(package.compile_root()?))
            };
            let report = game_verification::run(&document, root, compile.as_deref(), &folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        Some("--new-game") => {
            let path = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("game-project.json"));
            let document =
                module_engine_project::externalize_scenes(&game_host::demo_document(), false)?;
            project::save(&path, &document)?;
            println!("Authored game project: {}", path.display());
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--editor-ui-check") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a source project JSON")?);
            let folder = PathBuf::from(args.get(2).ok_or("Provide a verification folder")?);
            let report = app::editor_workflow::verify_workflow(&path, &folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        Some("--play") => {
            let path = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("game-project.json"));
            let root = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let (document, compile) = if root.join("player.json").is_file() {
                (game_package::validate_package(root)?, None)
            } else {
                let document = project::open(&path)?;
                let package = distribution::detect(&path, &document, requested_profile)?;
                package.validate_document(&document)?;
                (document, Some(package.compile_root()?))
            };
            let kind = game_host::world_kind(&document)?;
            return player::run(document, root, compile.as_deref(), kind);
        }
        Some("--export-game") => {
            let path = PathBuf::from(args.get(1).ok_or("Provide a game project JSON")?);
            let destination =
                PathBuf::from(args.get(2).ok_or("Provide an empty export directory")?);
            let document = project::open(&path)?;
            let package = distribution::detect(&path, &document, requested_profile)?;
            package.validate_document(&document)?;
            let output = game_package::export(
                &document,
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
                &package.package_root,
                &package.compile_root()?,
                &destination,
            )?;
            println!(
                "Standalone Player: {}",
                output
                    .join(module_engine_player::package::PLAYER_EXECUTABLE)
                    .display()
            );
            return Ok(());
        }
        Some("--seal-source-project") => {
            let root = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or(std::env::current_dir().map_err(|e| e.to_string())?);
            let path = root.join("project.json");
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            // Sealing inventories the installation; old inline installation
            // descriptors remain untouched. Opening a project is still strict.
            let document = if value.get("scene_storage_version").is_some()
                || value
                    .get("schema_version")
                    .and_then(serde_json::Value::as_u64)
                    == Some(module_engine_core::SCHEMA_VERSION as u64)
            {
                module_engine_project::read_project_source(&path)?.document
            } else {
                serde_json::from_value(value).map_err(|e| e.to_string())?
            };
            distribution::write_full_manifest(&root, &document)?;
            println!("Complete source inventory recorded: {}", root.display());
            return Ok(());
        }
        Some("--capabilities") => {
            let path = args.get(1).ok_or("Specify a project file")?;
            let document = project::open(Path::new(path))?;
            let package = distribution::detect(Path::new(path), &document, requested_profile)?;
            let root = package
                .compile_root()
                .map(|p| p.to_string_lossy().into_owned());
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "version":env!("CARGO_PKG_VERSION"),"profile":package.profile,
                    "engine_available":package.can_author_engine(),
                    "package_root":package.package_root,"source_root":package.source_status.root,
                    "modified_sources":package.source_status.modified,
                    "source_diagnostics":package.source_status.diagnostics,
                    "diagnostics":package.diagnostics,"custom_compile_root":root,
                }))
                .map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--render-settings-check") => {
            let folder = Path::new(
                args.get(1)
                    .ok_or("Provide a new render settings output folder")?,
            );
            let report = render_settings_verification::run(folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--new-settings-sample") => {
            let folder = Path::new(args.get(1).ok_or("Provide a new settings sample folder")?);
            let report = player_settings_verification::create(folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--settings-check") => {
            let folder = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("outputs/settings-verification"));
            let report = settings_verification::run(&folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--integration-check") => {
            let folder = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("outputs/integration"));
            let report = verification::integration_self_check(&folder)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            return Ok(());
        }
        #[cfg(feature = "verification")]
        Some("--self-check") => {
            return self_check(
                args.get(1)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("outputs/verification")),
            );
        }
        Some("--check") => {
            let path = args.get(1).ok_or("Specify a project file")?;
            let document = project::open(Path::new(path))?;
            let distribution = distribution::detect(Path::new(path), &document, requested_profile)?;
            distribution.validate_document(&document)?;
            let kind = game_host::world_kind(&document)?;
            let asset_root = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            crate::game_host::new(
                document,
                asset_root,
                Some(&distribution.compile_root()?),
                kind,
            )?;
            println!("Valid authored game and executable module graph");
            return Ok(());
        }
        Some("--render") => {
            let path = args.get(1).ok_or("Specify a project file")?;
            let out = args.get(2).ok_or("Specify an output PNG")?;
            reject_same_render_path(Path::new(path), Path::new(out))?;
            let document = project::open(Path::new(path))?;
            let distribution = distribution::detect(Path::new(path), &document, requested_profile)?;
            distribution.validate_document(&document)?;
            let kind = game_host::world_kind(&document)?;
            let mut host = crate::game_host::new(
                document,
                Path::new(path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
                Some(&distribution.compile_root()?),
                kind,
            )?;
            host.set_services_enabled(false);
            for _ in 0..90 {
                host.step(1. / 60., &module_engine_core::GameInput::default())?;
            }
            write_png(Path::new(out), &host.render(960, 640)?)?;
            println!("Rendered authored game: {out}");
            return Ok(());
        }
        Some("--export") => {
            let path = args.get(1).ok_or("Specify a project file")?;
            let destination = args.get(2).ok_or("Specify an export folder")?;
            let document = project::open(Path::new(path))?;
            let distribution = distribution::detect(Path::new(path), &document, requested_profile)?;
            distribution.validate_document(&document)?;
            if !distribution.can_author_engine() {
                return Err("Exporting the full engine requires the Full profile and a complete set of compatible sources.".into());
            }
            let asset_root = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let exported = project::export_with_package_root(
                Path::new(destination),
                &document,
                asset_root,
                &distribution.package_root,
            )?;
            println!("Exported source project: {}", exported.display());
            return Ok(());
        }
        Some("--export-team") => {
            let path = args.get(1).ok_or("Specify a project file")?;
            let destination = args.get(2).ok_or("Specify a Team distribution folder")?;
            let document = project::open(Path::new(path))?;
            let package = distribution::detect(Path::new(path), &document, requested_profile)?;
            package.validate_document(&document)?;
            if !package.can_author_engine() {
                return Err(
                    "Creating a Team distribution requires Full and a complete set of compatible sources."
                        .into(),
                );
            }
            let asset_root = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let exported = project::export_team_with_package_root(
                Path::new(destination),
                &document,
                asset_root,
                &executable,
                &package.package_root,
            )?;
            println!("Exported Team package: {}", exported.display());
            return Ok(());
        }
        _ => {}
    }
    if args.is_empty()
        && let Ok(executable) = std::env::current_exe()
        && let Some(root) = executable.parent()
        && root.join("player.json").is_file()
    {
        let document = game_package::validate_package(root)?;
        let kind = game_host::world_kind(&document)?;
        return player::run(document, root, None, kind);
    }
    let path = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(default_project_path);
    // A new, unsaved project starts with an authored scene too.
    let mut document = if path.exists() {
        project::open(&path)?
    } else {
        let mut empty = engine_profiles::neutral_starter(&project::source_root())?;
        empty.game = Some(module_engine_core::GameProject::empty());
        empty
    };
    let distribution = distribution::detect(&path, &document, requested_profile)?;
    distribution.validate_document(&document)?;
    if distribution.profile == distribution::DistributionProfile::Full {
        let registry = host::registry_at(&distribution.package_root)?;
        host::ensure_authoring_configuration_with_registry(&mut document, &registry);
    }
    #[cfg(feature = "verification")]
    let diagnostic_personal_root = ui_capture::diagnostic_personal_root()?;
    #[cfg(feature = "verification")]
    let capture_geometry = ui_capture::capture_geometry()?;
    #[cfg(not(feature = "verification"))]
    let diagnostic_personal_root = None;
    #[cfg(not(feature = "verification"))]
    let initial_size = [1580., 940.];
    #[cfg(feature = "verification")]
    let initial_size = capture_geometry.map_or([1580., 940.], |g| g.size);
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("ModuleEngine / Engine Constructor")
        .with_icon(app_icon::icon())
        .with_inner_size(initial_size)
        .with_min_inner_size([320.0, 240.0])
        .with_clamp_size_to_monitor_size(true);
    #[cfg(feature = "verification")]
    let viewport = if capture_geometry.is_some()
        && std::env::var_os("MODULE_ENGINE_CAPTURE_MATERIAL").is_some()
    {
        viewport.with_active(false)
    } else {
        viewport
    };
    let open_custom = std::env::var_os("MODULE_ENGINE_SHOW_CUSTOM").is_some();
    module_engine_native_ui::run(
        distribution.package_root.clone(),
        viewport,
        move |ctx, window, bridge| {
            module_engine_player::ui::window_graphics(window, &bridge);
            app::configure_style(ctx);
            #[cfg(feature = "verification")]
            if let Some(geometry) = capture_geometry {
                ctx.set_zoom_factor(geometry.zoom);
                ctx.data_mut(|d| {
                    d.insert_temp(eframe::egui::Id::new("diagnostic-geometry"), geometry)
                });
            }
            let mut editor = app::Editor::new_native_with_diagnostic_personal_root(
                document,
                path,
                distribution,
                diagnostic_personal_root,
                Some(std::sync::Arc::new(
                    module_engine_player::gpu_presentation::GpuPresentationBridge::window(bridge),
                )),
            );
            if open_custom {
                editor.show_custom();
            }
            #[cfg(feature = "verification")]
            if let Ok(view) = std::env::var("MODULE_ENGINE_CAPTURE_VIEW") {
                editor.show_verification_view(&view)?;
            }
            Ok(Box::new(editor))
        },
    )
}

fn parse_profile(
    mut args: Vec<String>,
) -> Result<(Vec<String>, Option<distribution::DistributionProfile>), String> {
    let mut profile = None;
    while let Some(index) = args.iter().position(|arg| arg == "--profile") {
        if profile.is_some() {
            return Err("Profile was specified more than once.".into());
        }
        profile = Some(match args.get(index + 1).map(String::as_str) {
            Some("full") => distribution::DistributionProfile::Full,
            Some("team") => distribution::DistributionProfile::Team,
            _ => return Err("Specify full or team after --profile.".into()),
        });
        args.drain(index..=index + 1);
    }
    Ok((args, profile))
}

fn default_project_path() -> PathBuf {
    let executable = std::env::current_exe().ok();
    let direct = executable.as_ref().and_then(|path| path.parent());
    if let Some(root) = direct
        && root.join(distribution::MANIFEST_NAME).is_file()
        && root.join("project.json").is_file()
    {
        return if root.join("game-project-v4.json").is_file() {
            root.join("game-project-v4.json")
        } else if root.join("game-project.json").is_file() {
            root.join("game-project.json")
        } else {
            root.join("project.json")
        };
    }
    let current = PathBuf::from("project.json");
    if current.is_file() {
        return if Path::new("game-project-v4.json").is_file() {
            PathBuf::from("game-project-v4.json")
        } else if Path::new("game-project.json").is_file() {
            PathBuf::from("game-project.json")
        } else {
            current
        };
    }
    if let Some(root) = direct.and_then(Path::parent)
        && root.join(distribution::MANIFEST_NAME).is_file()
        && root.join("project.json").is_file()
    {
        return if root.join("game-project-v4.json").is_file() {
            root.join("game-project-v4.json")
        } else if root.join("game-project.json").is_file() {
            root.join("game-project.json")
        } else {
            root.join("project.json")
        };
    }
    current
}

#[cfg(feature = "verification")]
fn advance(document: &GraphDocument, runtime: &mut Runtime, frames: usize) -> Result<(), String> {
    advance_at(
        document,
        runtime,
        frames,
        &project::source_root(),
        &project::source_root(),
    )
}

#[cfg(feature = "verification")]
fn advance_at(
    document: &GraphDocument,
    runtime: &mut Runtime,
    frames: usize,
    compile_root: &Path,
    asset_root: &Path,
) -> Result<(), String> {
    let source = runtime.world_speed_source();
    let scripts = prepare_scripts_at(document, runtime, compile_root, asset_root)?;
    for frame in 0..frames {
        let time = frame as f64 / 60.0;
        runtime.begin_frame();
        runtime.apply_project_settings(time)?;
        let speed = scalar::world_speed_compiled(
            document,
            runtime.module_registry(),
            source.as_deref(),
            time,
            &|id, time, base| compiled_speed(&scripts, id, time, base, document),
        )?;
        let mut commands = vec![];
        let mut pending_ticks = vec![];
        for source in runtime.command_sources() {
            let script = scripts
                .get(&source.source_id)
                .ok_or("Missing compiled update")?;
            let mut context = script_context(runtime, time, 1.0 / 60.0, source.world)?;
            context.asset_paths =
                module_engine_project::AssetManifest::from_value(&document.asset_manifest)?
                    .asset_paths();
            let tick = script
                .tick(&context, std::time::Duration::from_millis(150))
                .map_err(|e| e.to_string())?;
            commands.extend(
                tick.commands
                    .iter()
                    .filter(|c| match c {
                        ControlCommand::World(_) => source.world,
                        ControlCommand::Render(_) => source.render,
                    })
                    .cloned(),
            );
            pending_ticks.push((script, tick));
        }
        if let Err(error) = runtime.apply_project_controls(&commands) {
            for (script, tick) in pending_ticks {
                let _ = script.reject_tick(&tick);
            }
            return Err(error.into());
        }
        for (script, tick) in &pending_ticks {
            script.validate_tick(tick).map_err(|e| e.to_string())?;
        }
        for (script, tick) in pending_ticks {
            script.commit_tick(&tick).map_err(|e| e.to_string())?;
        }
        runtime.step(1.0 / 60.0, speed);
    }
    Ok(())
}

#[cfg(any(test, feature = "verification"))]
fn script_context(
    runtime: &Runtime,
    time: f64,
    dt: f64,
    world_connected: bool,
) -> Result<ScriptContext, String> {
    let mut context = match runtime.objects() {
        Ok(objects) => ScriptContext::new(time, dt, objects),
        Err(_) if !world_connected => ScriptContext::without_world_queries(time, dt),
        Err(error) => return Err(format!("Custom world query failed: {error}")),
    };
    runtime.fill_script_context(&mut context);
    Ok(context)
}

#[cfg(feature = "verification")]
fn compiled_speed(
    scripts: &BTreeMap<String, CompiledScript>,
    id: &str,
    time: f64,
    base: f64,
    document: &GraphDocument,
) -> Option<Result<f64, String>> {
    scripts.get(id).map(|script| {
        let mut context = ScriptContext::new(time, 0., vec![]);
        context.base = base;
        context.asset_paths =
            module_engine_project::AssetManifest::from_value(&document.asset_manifest)?
                .asset_paths();
        script
            .tick(&context, std::time::Duration::from_millis(150))
            .map_err(|e| e.to_string())?
            .speed
            .ok_or_else(|| "Compiled scalar returned no value".into())
    })
}

#[cfg(feature = "verification")]
fn prepare_scripts_at(
    document: &GraphDocument,
    runtime: &Runtime,
    compile_root: &Path,
    asset_root: &Path,
) -> Result<BTreeMap<String, CompiledScript>, String> {
    let compiler = ScriptCompiler::new(
        compile_root.to_path_buf(),
        compile_root.join(".work/scripts"),
    );
    let mut requested = BTreeMap::new();
    for source in runtime.command_sources() {
        requested.insert(source.source_id, ScriptKind::Update);
    }
    let mut seen = BTreeSet::new();
    let mut pending = runtime.world_speed_source().into_iter().collect::<Vec<_>>();
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(node) = document.root.nodes.iter().find(|n| n.id == id) {
            if runtime.module_registry().script_mode(&node.module) == Some(ScriptMode::Scalar)
                && let Some(key) = node
                    .params
                    .get("source_id")
                    .and_then(serde_json::Value::as_str)
            {
                requested.insert(key.into(), ScriptKind::Speed);
            }
            pending.extend(
                document
                    .root
                    .edges
                    .iter()
                    .filter(|e| e.to_node == id)
                    .map(|e| e.from_node.clone()),
            );
        }
    }
    requested
        .into_iter()
        .map(|(id, kind)| {
            let source = document
                .custom_sources
                .get(&id)
                .ok_or_else(|| format!("Missing Rust source '{id}'"))?;
            Ok((
                id,
                compiler
                    .compile_kind(source, kind)
                    .and_then(|script| script.with_asset_root(asset_root))
                    .map_err(|e| e.to_string())?,
            ))
        })
        .collect()
}

fn write_png(path: &Path, frame: &Frame) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(file),
        frame.width as u32,
        frame.height as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(&frame.rgba)
        .map_err(|e| e.to_string())
}

fn reject_same_render_path(input: &Path, output: &Path) -> Result<(), String> {
    if output.exists()
        && input.canonicalize().map_err(|e| e.to_string())?
            == output.canonicalize().map_err(|e| e.to_string())?
    {
        return Err("The output PNG must not overwrite the source graph file.".into());
    }
    Ok(())
}

#[cfg(feature = "verification")]
fn self_check(folder: PathBuf) -> Result<(), String> {
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let root = project::source_root();
    let objects = self_check_document(WorldKind::Objects)?;
    let ecs = self_check_document(WorldKind::Ecs)?;
    let registry = host::registry_at(&root)?;
    let worlds = [&objects, &ecs].map(|document| {
        registry
            .render_route(document)
            .map(|route| route.world.module.clone())
            .map_err(|error| error.to_string())
    });
    let [objects_id, ecs_id] = worlds;
    let worlds = [objects_id?, ecs_id?];
    let mut a = game_host::new(objects.clone(), &root, None, WorldKind::Objects)?;
    let mut b = game_host::new(ecs.clone(), &root, None, WorldKind::Ecs)?;
    for (host, kind) in [(&mut a, WorldKind::Objects), (&mut b, WorldKind::Ecs)] {
        if host.session.world_kind() != kind {
            return Err(format!("Software3D parity did not select {kind:?}"));
        }
        host.set_services_enabled(false);
        for step in 1..=120 {
            host.session
                .apply_commands(&[module_engine_core::WorldCommand::SetPosition {
                    id: 1,
                    position: [step as f32 / 240., 0., 0.],
                }])?;
            host.step(1.0 / 60.0, &module_engine_core::GameInput::default())?;
        }
        if host.session.state().tick != 120
            || !host
                .session
                .world_objects()
                .iter()
                .any(|object| object.id == 1 && object.transform.translation == [0.5, 0., 0.])
        {
            return Err(format!(
                "Software3D parity requires 120 committed ticks and the final pose on {kind:?}"
            ));
        }
    }
    let snapshots_equal = serde_json::to_value(a.session.snapshot()).map_err(|e| e.to_string())?
        == serde_json::to_value(b.session.snapshot()).map_err(|e| e.to_string())?;
    let frame_a = a.render(960, 640)?;
    let frame_b = b.render(960, 640)?;
    if !snapshots_equal || frame_a.rgba != frame_b.rgba {
        return Err("World implementations differ after equivalent simulation".into());
    }
    if frame_a.stats.shaded_pixels == 0 {
        return Err("3D scene contains no visible rendered geometry".into());
    }
    write_png(&folder.join("objects-3d.png"), &frame_a)?;
    write_png(&folder.join("ecs-3d.png"), &frame_b)?;
    project::save(&folder.join("objects-world.json"), &objects)?;
    project::save(&folder.join("ecs-world.json"), &ecs)?;
    let report = serde_json::json!({"world_snapshots_equal":snapshots_equal,"world_frames_equal":true,
        "steps":120,"dt":1.0/60.0,"rgba_bytes":frame_a.rgba.len(),"geometry_pixels":frame_a.stats.shaded_pixels,
        "worlds":worlds,"source":"GameHost + Software3D"});
    fs::write(
        folder.join("report.json"),
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    println!(
        "Self-check passed: identical 3D snapshots and RGBA frames; {} geometry pixels. Evidence: {}",
        frame_a.stats.shaded_pixels,
        folder.display()
    );
    Ok(())
}

#[cfg(any(test, feature = "verification"))]
fn self_check_document(kind: WorldKind) -> Result<GraphDocument, String> {
    use module_engine_core::{AuthoredObject, GameProject, Transform, WorldObject};
    let mut document = demo_document(kind);
    document
        .root
        .nodes
        .retain(|n| !matches!(n.id.as_str(), "clock" | "base" | "speed"));
    document
        .root
        .edges
        .retain(|e| e.from_node != "speed" && e.to_node != "speed");
    document.custom_sources.clear();
    let mut game = GameProject::empty();
    game.scenes
        .get_mut(&game.entry_scene)
        .ok_or("Missing initial scene")?
        .objects
        .push(AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [230, 180, 60, 255],
        }));
    document.game = Some(game);
    engine_profiles::finish_template(
        &mut document,
        engine_profiles::ProfileKind::Neutral,
        &module_engine_vulkan::resource_root(),
    )?;
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_project_opens_with_an_authored_ecs_scene() {
        // Opening the document validates its profile without compiling Vulkan shaders.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../project.json");
        let document = project::open(&path).unwrap();
        assert_eq!(game_host::world_kind(&document).unwrap(), WorldKind::Ecs);
        let game = document.game.unwrap();
        assert!(!game.scenes[&game.entry_scene].objects.is_empty());
    }

    #[test]
    fn self_check_constructor_publishes_neutral_profile_before_public_persistence() {
        let backend = module_engine_vulkan::resource_root();
        // These canonical locks were captured with the legacy role selection.
        for (kind, lock_fingerprint) in [
            (
                WorldKind::Objects,
                "f2886704dd09f1ec13a298db4a71e4622106ef859c3f0f241b79082375f87f46",
            ),
            (
                WorldKind::Ecs,
                "b395721d68cab28e3f34b57607ff38233ddb1165d6a0ea55ecd65ef4400dcca3",
            ),
        ] {
            let authored = self_check_document(kind).unwrap();
            engine_profiles::validate(&authored, &backend).unwrap();
            project::require_game(&authored).unwrap();
            assert_eq!(game_host::world_kind(&authored).unwrap(), kind);
            // Keep the historical pin regression check independent of the new scene.
            let mut document = demo_document(kind);
            engine_profiles::finish_template(
                &mut document,
                engine_profiles::ProfileKind::Neutral,
                &backend,
            )
            .unwrap();
            engine_profiles::validate(&document, &backend).unwrap();
            assert_eq!(
                document.engine_lock.as_ref().unwrap().profile.id,
                "module-engine.neutral"
            );
            assert!(document.engine_profile.is_some());
            assert_eq!(
                document.engine_lock.as_ref().unwrap().lock_fingerprint,
                lock_fingerprint
            );
            assert_eq!(
                Runtime::from_document(&document, &ModuleRegistry::builtin())
                    .unwrap()
                    .world_kind(),
                kind
            );
        }
    }
    #[test]
    fn render_only_scripts_do_not_require_optional_world_queries() {
        struct OldProvider;
        impl module_engine_core::WorldProvider for OldProvider {
            fn step(&mut self, _: f32, _: f32) {}
            fn snapshot(&self) -> module_engine_core::SceneSnapshot {
                module_engine_core::SceneSnapshot {
                    environment: None,
                    lights: Vec::new(),
                    items: vec![],
                    time: 0.,
                }
            }
        }
        let mut registry = ModuleRegistry::builtin();
        registry
            .register_world(
                module_engine_core::world_descriptor("test.old", "Old", "Render-only provider"),
                |_| Ok(Box::new(OldProvider)),
            )
            .unwrap();
        let mut document = demo_document(WorldKind::Objects);
        document
            .root
            .nodes
            .iter_mut()
            .find(|n| n.id == "world")
            .unwrap()
            .module = "test.old".into();
        crate::project::stamp_module_versions(&mut document, &registry);
        let runtime = Runtime::from_document(&document, &registry).unwrap();
        let context = script_context(&runtime, 1., 0.1, false).unwrap();
        assert!(!context.world_queries_available && context.objects.is_empty());
        assert!(script_context(&runtime, 1., 0.1, true).is_err());
    }
}
