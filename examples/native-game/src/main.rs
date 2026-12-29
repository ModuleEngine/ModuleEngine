//! Own application entry point; no child Player or Editor process.
mod policy;
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
enum Mode {
    Play,
    Check,
    Benchmark(PathBuf),
    Help,
}
struct Options {
    content: PathBuf,
    explicit_content: bool,
    state: Option<PathBuf>,
    mode: Mode,
    allow_editor: bool,
    async_saves: bool,
}
fn options(
    args: impl IntoIterator<Item = String>,
    default_content: PathBuf,
) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mut result = Options {
        content: default_content,
        explicit_content: false,
        state: None,
        mode: Mode::Play,
        allow_editor: false,
        async_saves: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--allow-editor" if !result.allow_editor => result.allow_editor = true,
            "--async-saves" if !result.async_saves => result.async_saves = true,
            "--content-root" if !result.explicit_content => {
                result.content = PathBuf::from(args.next().ok_or("Missing content root")?);
                result.explicit_content = true;
            }
            "--state-root" if result.state.is_none() => {
                result.state = Some(PathBuf::from(args.next().ok_or("Missing state root")?))
            }
            "--check-content" if result.mode == Mode::Play => result.mode = Mode::Check,
            "--benchmark-preset" if result.mode == Mode::Play => {
                result.mode = Mode::Benchmark(PathBuf::from(
                    args.next().ok_or("Missing benchmark output")?,
                ))
            }
            "--help" | "-h" if result.mode == Mode::Play => result.mode = Mode::Help,
            _ => return Err(format!("Unknown, duplicate or incompatible option: {arg}")),
        }
    }
    if !result.content.is_absolute() || result.state.as_ref().is_some_and(|p| !p.is_absolute()) {
        return Err("Content and state roots must be absolute".into());
    }
    if let Mode::Benchmark(p) = &result.mode
        && !p.is_absolute()
    {
        return Err("Benchmark output must be absolute".into());
    }
    if matches!(result.mode, Mode::Play | Mode::Benchmark(_)) && result.state.is_none() {
        return Err("Explicit --state-root is required for this example".into());
    }
    if result.allow_editor && !matches!(result.mode, Mode::Play | Mode::Benchmark(_)) {
        return Err("--allow-editor is available only for Play or benchmark-preset".into());
    }
    if result.async_saves && !matches!(result.mode, Mode::Play | Mode::Benchmark(_)) {
        return Err("--async-saves is available only for Play or benchmark-preset".into());
    }
    Ok(result)
}
fn run() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = exe.parent().ok_or("No executable directory")?;
    // Keep the development layout. A packaged game has a single executable
    // covered by player.json in the same folder as its content.
    let content = root.join("content");
    let adjacent = root.join("player.json");
    let flat = !content.exists() && adjacent.is_file();
    let default = if flat { root.to_path_buf() } else { content };
    let options = options(std::env::args().skip(1), default)?;
    if options.mode == Mode::Help {
        println!(
            "Native Garden: linked native Crate Garden game\n  NativeGarden --state-root <absolute private profile> [--content-root <absolute sealed G1 package>] [--allow-editor] [--async-saves]\n  NativeGarden --check-content [--content-root <absolute sealed G1 package>]\n  NativeGarden --benchmark-preset <absolute output> --state-root <absolute private profile> [--content-root <absolute sealed G1 package>] [--allow-editor] [--async-saves]\n  --async-saves opts into ordered background progress saves.\n  --allow-editor prints a private local Editor connection ticket; do not share it."
        );
        return Ok(());
    }
    let content = options
        .content
        .canonicalize()
        .map_err(|e| format!("Content: {e}"))?;
    if flat && !options.explicit_content {
        // A loose executable next to another game's export must not silently
        // take ownership of it. The normal loader still checks every hash.
        let marker: module_engine_player::package::PlayerManifest = serde_json::from_slice(
            &std::fs::read(&adjacent).map_err(|e| format!("Application inventory: {e}"))?,
        )
        .map_err(|e| format!("Application inventory: {e}"))?;
        let game = format!("NativeGarden{}", std::env::consts::EXE_SUFFIX);
        let name = exe.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !(name == game || cfg!(windows) && name.eq_ignore_ascii_case(&game))
            || !marker.files.contains_key(&game)
            || marker
                .files
                .contains_key(module_engine_player::package::PLAYER_EXECUTABLE)
        {
            return Err("Adjacent package must pin Native Garden as its only application".into());
        }
    }
    if options.mode == Mode::Check {
        let document = module_engine_player::package::validate_package(&content)?;
        policy::accept(&document)?;
        println!(
            "{}",
            serde_json::json!({"valid":true,"game":"Crate Garden","rules":module_engine_g1::RULES.module,"native_features":module_engine_player::compiled_features()})
        );
        return Ok(());
    }
    let state = options.state.as_deref().expect("validated state");
    policy::outside_content(&content, state)?;
    if let Mode::Benchmark(output) = &options.mode {
        policy::outside_content(&content, output)?;
        policy::disjoint(state, output)?;
    }
    let mut host = module_engine_player::ui::prepare_host(|| {
        let host = module_engine_player::package::build_checked_package_host(
            &content,
            false,
            true,
            Some(state),
            policy::accept,
        )?;
        if options.async_saves {
            host.with_async_saves()
        } else {
            Ok(host)
        }
    })?;
    // Defensive check of the prepared native contribution, no change to the game.
    if host.presentation_id() != Some("g1.presentation") || !host.slots.is_empty() {
        return Err("Prepared host is not native Crate Garden".into());
    }
    if options.allow_editor {
        let (port, ticket) = module_engine_host::native_link::serve()?;
        host.attach_native_editor(port)?;
        // Explicit consent only. This secret is never copied into a benchmark
        // report, authored document or profile by the application.
        eprintln!("Native Editor private ticket: {ticket}");
    }
    match options.mode {
        Mode::Play => module_engine_player::run_host(host),
        Mode::Benchmark(output) => {
            module_engine_player::ui::run_benchmark_with_pacing(host, output.as_path(), true)
        }
        _ => unreachable!("handled before Host"),
    }
}
fn main() {
    let result = run();
    let workers = module_engine_host::game_worker::finish_after_ui();
    let gpu = module_engine_player::gpu_presentation::finish_gpu_retirements()
        .map(|_| ())
        .map_err(|e| e.to_string());
    if let Err(error) = result.and(workers).and(gpu) {
        eprintln!("Native Garden: {error}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cli_requires_isolated_profile_and_unambiguous_mode() {
        let root = std::env::temp_dir().join("native-game-content");
        assert!(options(Vec::<String>::new(), root.clone()).is_err());
        assert!(matches!(
            options(["--check-content".into()], root.clone())
                .unwrap()
                .mode,
            Mode::Check
        ));
        assert!(
            options(
                [
                    "--check-content".into(),
                    "--benchmark-preset".into(),
                    root.to_string_lossy().into()
                ],
                root
            )
            .is_err()
        );
    }

    #[test]
    fn selecting_background_saves_does_not_grant_editor_access() {
        let root = std::env::temp_dir().join("native-game-content");
        let state = std::env::temp_dir().join("native-game-private");
        let base = vec![
            "--state-root".to_owned(),
            state.to_string_lossy().into_owned(),
        ];
        for (flags, editor, asynchronous) in [
            (vec![], false, false),
            (vec!["--async-saves"], false, true),
            (vec!["--allow-editor"], true, false),
            (vec!["--async-saves", "--allow-editor"], true, true),
        ] {
            let mut args = base.clone();
            args.extend(flags.into_iter().map(String::from));
            let selected = options(args, root.clone()).unwrap();
            assert_eq!(
                (selected.allow_editor, selected.async_saves),
                (editor, asynchronous)
            );
        }
        let mut duplicate = base;
        duplicate.extend(["--async-saves".to_owned(), "--async-saves".to_owned()]);
        assert!(options(duplicate, root.clone()).is_err());
        assert!(options(["--check-content".into(), "--async-saves".into()], root).is_err());
    }

    #[test]
    fn editor_permission_is_explicit_and_only_for_a_running_game() {
        let root = std::env::temp_dir().join("native-game-content");
        assert!(
            !options(["--check-content".into()], root.clone())
                .unwrap()
                .allow_editor
        );
        assert!(
            options(
                ["--check-content".into(), "--allow-editor".into()],
                root.clone()
            )
            .is_err()
        );
        let profile = std::env::temp_dir().join("native-game-private");
        let enabled = options(
            [
                "--state-root".into(),
                profile.to_string_lossy().into(),
                "--allow-editor".into(),
            ],
            root.clone(),
        )
        .unwrap();
        assert!(enabled.allow_editor);
        assert!(
            options(
                [
                    "--state-root".into(),
                    profile.to_string_lossy().into(),
                    "--allow-editor".into(),
                    "--allow-editor".into()
                ],
                root
            )
            .is_err()
        );
    }
}
