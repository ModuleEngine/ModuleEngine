//! Launch only. Preparing game data belongs to the separate developer tool.
use module_engine_core::GameInput;
use module_engine_player::package;
use module_engine_project::hash_file;
use sample_counter_game::{SDK_PIN, composition, counter};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn identity(root: &Path) -> Result<(), String> {
    let expected: Value = serde_json::from_str(SDK_PIN).map_err(|e| e.to_string())?;
    let actual: Value = serde_json::from_slice(
        &fs::read(root.join("application.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if actual != expected {
        return Err("Application project/SDK pin differs from this executable".into());
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = exe
        .parent()
        .ok_or("No executable directory")?
        .join("content");
    let window = args.as_slice() == ["--window"];
    if !args.is_empty() && !window {
        return Err("Usage: sample-counter-game [--window]".into());
    }
    identity(&root)?;
    let host = || {
        package::build_package_host_with_composition(
            &root,
            !window,
            false,
            None,
            composition(&root)?,
            |_| Ok(()),
        )
    };
    if window {
        return module_engine_player::run_host_with_ui(
            module_engine_player::ui::prepare_host(host)?,
            sample_counter_game::presentation(),
        );
    }
    let before = hash_file(&root.join("project.json"))?;
    let mut host = host()?;
    for _ in 0..120 {
        host.step(1. / 60., &GameInput::default())?;
    }
    let states = host.session.system_states();
    if states.get("counter") != Some(&json!({"ticks":120 * counter::STEP})) {
        return Err(format!("External rules did not execute: {states:?}"));
    }
    if hash_file(&root.join("project.json"))? != before {
        return Err("Runtime changed authored project".into());
    }
    println!(
        "{}",
        json!({"sdk":serde_json::from_str::<Value>(SDK_PIN).map_err(|e|e.to_string())?,"states":states,"ticks":host.session.state().tick,"world":host.session.state().world.objects_snapshot(),"module_version":counter::VERSION,"host_started":true})
    );
    Ok(())
}

fn main() {
    let result = run();
    let workers = module_engine_host::game_worker::finish_after_ui();
    let gpu = module_engine_player::gpu_presentation::finish_gpu_retirements()
        .map(|_| ())
        .map_err(|error| error.to_string());
    if let Err(error) = result.and(workers).and(gpu) {
        let identity = serde_json::from_str::<Value>(SDK_PIN).ok();
        let project = identity
            .as_ref()
            .and_then(|pin| pin["project_id"].as_str())
            .unwrap_or("sample-counter-game");
        eprintln!("{project}: {error}");
        std::process::exit(1);
    }
}
