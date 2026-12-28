use std::{
    fs,
    path::{Path, PathBuf},
};

fn main() {
    let result = run();
    let cleanup = module_engine_host::game_worker::finish_after_ui();
    #[cfg(feature = "ui")]
    let gpu_cleanup = module_engine_player::gpu_presentation::finish_gpu_retirements()
        .map(|_| ())
        .map_err(|error| error.to_string());
    #[cfg(not(feature = "ui"))]
    let gpu_cleanup = Ok(());
    if let Err(error) = result.and(cleanup).and(gpu_cleanup) {
        eprintln!("ModuleEngine Player: {error}");
        std::process::exit(1);
    }
}
fn own_root() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|error| error.to_string())?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Player executable has no package folder".into())
}
fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let state_root = take_state_root(&mut args)?;
    let async_saves = take_async_saves(&mut args)?;
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            let executable = module_engine_player::package::PLAYER_EXECUTABLE;
            println!(
                "ModuleEngine standalone Player\n  ./{executable} [--state-root <profile-folder>] [--async-saves]\n  ./{executable} --verify-package <package-root> [output-folder]\n  ./{executable} --headless-check <package-root> [output-folder]\n  ./{executable} --benchmark <output-folder> [--state-root <profile-folder>] [--async-saves]\n  ./{executable} --benchmark-preset <output-folder> [--state-root <profile-folder>] [--async-saves]\n  ./{executable} --persistence-check --state-root <isolated-profile-folder> [--async-saves] (G1 diagnostic)\n  ./{executable} --settings-check <absolute-output-folder> --state-root <profile-folder> [--choose <setting-id> <option-id>] [--deny-save]"
            );
            Ok(())
        }
        Some("--verify-package" | "--headless-check") => {
            if state_root.is_some() {
                return Err("--state-root applies to interactive play and --benchmark only".into());
            }
            let root = Path::new(args.get(1).ok_or("Provide the Player package root")?);
            let output = args.get(2).map(Path::new);
            let report = module_engine_player::package::verify_package(
                root,
                output,
                args[0] == "--headless-check",
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?
            );
            Ok(())
        }
        Some(command @ ("--benchmark" | "--benchmark-preset")) => {
            let output = Path::new(args.get(1).ok_or("Provide a benchmark output folder")?);
            fs::create_dir_all(output).map_err(|error| error.to_string())?;
            benchmark(
                &own_root()?,
                output,
                state_root.as_deref(),
                command == "--benchmark-preset",
                async_saves,
            )
        }
        #[cfg(feature = "g1")]
        Some("--persistence-check") if args.len() == 1 => {
            module_engine_player::persistence_check::run_with_mode(
                &own_root()?,
                state_root
                    .as_deref()
                    .ok_or("Persistence diagnostic requires --state-root")?,
                async_saves,
            )
        }
        Some("--settings-check") => settings_check(&own_root()?, &args[1..], state_root.as_deref()),
        None => play(&own_root()?, state_root.as_deref(), async_saves),
        _ => Err("Unknown Player option; use --help".into()),
    }
}
#[cfg(feature = "ui")]
fn settings_check(root: &Path, args: &[String], state_root: Option<&Path>) -> Result<(), String> {
    let output = Path::new(
        args.first()
            .ok_or("Provide an absolute settings evidence directory")?,
    );
    let mut choice = None;
    let mut deny_save = false;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--choose" if choice.is_none() => {
                choice = Some((
                    args.get(index + 1).ok_or("Provide a setting ID")?.as_str(),
                    args.get(index + 2).ok_or("Provide an option ID")?.as_str(),
                ));
                index += 3;
            }
            "--deny-save" if !deny_save => {
                deny_save = true;
                index += 1;
            }
            _ => return Err("Unknown or duplicate settings diagnostic argument".into()),
        }
    }
    if deny_save && choice.is_none() {
        return Err("--deny-save requires --choose".into());
    }
    let report =
        module_engine_player::settings_check::run(root, output, state_root, choice, deny_save)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
#[cfg(not(feature = "ui"))]
fn settings_check(_: &Path, _: &[String], _: Option<&Path>) -> Result<(), String> {
    Err("Settings menu diagnostics require the ui feature".into())
}
fn take_async_saves(args: &mut Vec<String>) -> Result<bool, String> {
    let count = args
        .iter()
        .filter(|arg| arg.as_str() == "--async-saves")
        .count();
    if count > 1 {
        return Err("--async-saves may be supplied once".into());
    }
    args.retain(|arg| arg != "--async-saves");
    if count == 1
        && args.first().is_some_and(|arg| {
            !matches!(
                arg.as_str(),
                "--benchmark" | "--benchmark-preset" | "--persistence-check" | "--help" | "-h"
            )
        })
    {
        return Err(
            "--async-saves applies to interactive play, benchmarks and --persistence-check only"
                .into(),
        );
    }
    Ok(count == 1)
}

fn take_state_root(args: &mut Vec<String>) -> Result<Option<PathBuf>, String> {
    let mut selected = None;
    while let Some(index) = args.iter().position(|arg| arg == "--state-root") {
        if selected.is_some() {
            return Err("Provide --state-root only once".into());
        }
        let path = args
            .get(index + 1)
            .filter(|path| !path.is_empty() && !path.starts_with("--"))
            .ok_or("Provide a profile folder after --state-root")?;
        selected = Some(PathBuf::from(path));
        args.drain(index..=index + 1);
    }
    Ok(selected)
}
#[cfg(feature = "ui")]
fn play(root: &Path, state_root: Option<&Path>, async_saves: bool) -> Result<(), String> {
    let host = module_engine_player::ui::prepare_host(|| {
        module_engine_player::package::build_package_host_with_state_root(
            root, false, true, state_root,
        )
        .and_then(|host| {
            if async_saves {
                host.with_async_saves()
            } else {
                Ok(host)
            }
        })
    })?;
    module_engine_player::run_host(host)
}
#[cfg(not(feature = "ui"))]
fn play(_: &Path, _: Option<&Path>, _: bool) -> Result<(), String> {
    Err("This Player was built without UI; use --headless-check or --verify-package".into())
}
#[cfg(feature = "ui")]
fn benchmark(
    root: &Path,
    output: &Path,
    state_root: Option<&Path>,
    preset: bool,
    async_saves: bool,
) -> Result<(), String> {
    let trace_setting = std::env::var_os("MODULE_ENGINE_BENCHMARK_SAVE_TRACE");
    let trace_setting = trace_setting
        .as_deref()
        .map(|value| value.to_str().ok_or("Save trace setting must be UTF-8"))
        .transpose()?;
    let replay_present =
        std::env::var_os("MODULE_ENGINE_BENCHMARK_REPLAY").is_some_and(|path| !path.is_empty());
    let save_trace = save_trace_policy(preset, replay_present, trace_setting)?;
    let host = module_engine_player::ui::prepare_host(|| {
        module_engine_player::package::build_package_host_with_state_root(
            root, false, true, state_root,
        )
        .and_then(|mut host| {
            if async_saves {
                host = host.with_async_saves()?;
            }
            if save_trace {
                host.set_persistence_tracing(true);
            }
            Ok(host)
        })
    })?;
    module_engine_player::ui::run_benchmark_with_pacing(host, output, preset)
}

#[cfg(any(feature = "ui", test))]
fn save_trace_policy(
    preset: bool,
    replay_present: bool,
    setting: Option<&str>,
) -> Result<bool, String> {
    match setting {
        None | Some("0") => Ok(false),
        Some("1") if preset && replay_present => Ok(true),
        Some("1") => Err(
            "Save phase tracing requires --benchmark-preset and MODULE_ENGINE_BENCHMARK_REPLAY"
                .into(),
        ),
        Some(_) => Err("MODULE_ENGINE_BENCHMARK_SAVE_TRACE must be 0 or 1".into()),
    }
}
#[cfg(not(feature = "ui"))]
fn benchmark(_: &Path, _: &Path, _: Option<&Path>, _: bool, _: bool) -> Result<(), String> {
    Err("Native window benchmark requires the ui feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_saves_is_explicit_and_restricted_to_gameplay_paths() {
        let mut args = vec![
            "--benchmark-preset".into(),
            "output".into(),
            "--async-saves".into(),
        ];
        assert!(take_async_saves(&mut args).unwrap());
        assert_eq!(args, ["--benchmark-preset", "output"]);
        assert!(!take_async_saves(&mut args).unwrap());
        assert!(
            take_async_saves(&mut vec!["--async-saves".into(), "--async-saves".into()]).is_err()
        );
        assert!(
            take_async_saves(&mut vec!["--verify-package".into(), "--async-saves".into()]).is_err()
        );
        assert!(
            take_async_saves(&mut vec!["--settings-check".into(), "--async-saves".into()]).is_err()
        );
        assert!(
            take_async_saves(&mut vec![
                "--persistence-check".into(),
                "--async-saves".into()
            ])
            .unwrap()
        );
    }

    #[test]
    fn save_trace_requires_a_preset_replay_and_explicit_opt_in() {
        assert!(!save_trace_policy(true, true, None).unwrap());
        assert!(!save_trace_policy(true, true, Some("0")).unwrap());
        assert!(save_trace_policy(true, true, Some("1")).unwrap());
        assert!(save_trace_policy(false, true, Some("1")).is_err());
        assert!(save_trace_policy(true, false, Some("1")).is_err());
        assert!(save_trace_policy(true, true, Some("yes")).is_err());
    }

    #[test]
    fn explicit_profile_location_is_extracted_without_consuming_command_arguments() {
        let mut args = [
            "--benchmark",
            "measurements",
            "--state-root",
            "profiles with spaces",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            take_state_root(&mut args).unwrap(),
            Some(PathBuf::from("profiles with spaces"))
        );
        assert_eq!(args, ["--benchmark", "measurements"]);
        assert_eq!(take_state_root(&mut args).unwrap(), None);
    }

    #[test]
    fn missing_or_ambiguous_profile_roots_are_rejected() {
        for values in [
            vec!["--state-root"],
            vec!["--state-root", "--benchmark"],
            vec!["--state-root", "a", "--state-root", "b"],
        ] {
            assert!(take_state_root(&mut values.into_iter().map(String::from).collect()).is_err());
        }
    }
}
