//! P1 research driver. No product policy changes or GUI/game launch.
use module_engine_core::ScriptContext;
use module_engine_script::{
    CompiledProgramStore, CompiledScript, ProgramStoreLimits, ScriptCompiler, ScriptKind,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    assert_eq!(args.len(), 3, "runner SDK_ROOT OWNED_WORK");
    let sdk = PathBuf::from(&args[1]);
    let work = PathBuf::from(&args[2]);
    let mut store = CompiledProgramStore::new(ProgramStoreLimits::default()).unwrap();
    if std::env::var_os("P1_DIAGNOSTICS").is_some() {
        store.enable_reuse_diagnostics();
    }
    let store = Arc::new(store);
    let mut compiler = ScriptCompiler::new(sdk, work.clone()).with_program_store(store.clone());
    compiler.target_dir = Some(work.join("target/custom-workers"));
    let mut prepared: Option<CompiledScript> = None;
    for line in io::stdin().lock().lines() {
        let line = line.unwrap();
        let started = Instant::now();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<Value, String> {
                let request: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                let before = store.stats();
                let prepare = Instant::now();
                let mode = request["mode"].as_str().ok_or("missing mode")?;
                let program = match mode {
                    "strict" | "build" | "prepare_strict" => compiler
                        .compile_kind(
                            request["source"].as_str().ok_or("missing source")?,
                            ScriptKind::Speed,
                        )
                        .map_err(|e| e.to_string())?,
                    "snapshot" | "prepare_snapshot" => CompiledScript::load_precompiled(
                        &PathBuf::from(request["manifest"].as_str().ok_or("missing manifest")?),
                        &PathBuf::from(request["asset_root"].as_str().ok_or("missing asset_root")?),
                    )
                    .map_err(|e| e.to_string())?,
                    "execute_prepared" | "export_prepared" => {
                        prepared.as_ref().cloned().ok_or("no prepared program")?
                    }
                    _ => return Err("unknown mode".into()),
                };
                let program = if let Some(root) = request["asset_root"].as_str() {
                    program
                        .with_asset_root(&PathBuf::from(root))
                        .map_err(|e| e.to_string())?
                } else {
                    program
                };
                let prepare_ms = prepare.elapsed().as_secs_f64() * 1000.;
                if let Some(path) = request["export"].as_str() {
                    program
                        .export_precompiled(&PathBuf::from(path))
                        .map_err(|e| e.to_string())?;
                }
                if mode.starts_with("prepare_") || mode == "export_prepared" {
                    let observation = json!({"prepared":true,"prepare_ms":prepare_ms,
                        "to_control_ms":started.elapsed().as_secs_f64()*1000.,
                        "before":before,"after":store.stats(),"executable":program.executable(),
                        "worker_lock":program.worker_lock()});
                    prepared = Some(program);
                    return Ok(observation);
                }
                // A new instance and OS process for every preparation, including warm hits.
                let instance = program.fork_instance();
                let context =
                    ScriptContext::new(request["time"].as_f64().unwrap_or(1.), 1. / 60., vec![]);
                let invoke = Instant::now();
                let tick = instance
                    .tick(&context, Duration::from_millis(150))
                    .map_err(|e| e.to_string())?;
                let pid = instance.worker_process_id().map_err(|e| e.to_string())?;
                let value = tick.speed;
                instance.commit_tick(&tick).map_err(|e| e.to_string())?;
                let first_result_ms = invoke.elapsed().as_secs_f64() * 1000.;
                instance.stop_worker().map_err(|e| e.to_string())?;
                Ok(
                    json!({"value":value,"pid":pid,"prepare_ms":prepare_ms,"first_result_ms":first_result_ms,
                "to_control_ms":started.elapsed().as_secs_f64()*1000.,"before":before,"after":store.stats(),
                "executable":program.executable(),"worker_lock":program.worker_lock()}),
                )
            },
        ));
        let row = match result {
            Ok(Ok(value)) => json!({"ok":true,"observation":value}),
            Ok(Err(error)) => json!({"ok":false,"error":error}),
            Err(_) => json!({"ok":false,"error":"runner panic"}),
        };
        println!("{row}");
        io::stdout().flush().unwrap();
    }
}
