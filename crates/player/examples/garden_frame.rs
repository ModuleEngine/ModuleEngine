//! Render one fixed move from a sealed First Seed package on the CI Vulkan device.
//! This example is a consumer of the Player library. It is never put in the package.
use module_engine_core::{GameInput, canonical_contract_hash, project_commands};
use module_engine_g1::{Phase, action_input, view};
use module_engine_player::{package::build_checked_package_host, write_png};
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [package, output] = args.as_slice() else {
        return Err("Expected a First Seed package and a new output directory".into());
    };
    let root = package.canonicalize().map_err(|e| e.to_string())?;
    let parent = output
        .parent()
        .ok_or("Missing output parent")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(&root) || output.file_name().is_none() {
        return Err("Frame evidence must be outside the sealed package".into());
    }

    let mut host = build_checked_package_host(&root, false, false, None, |doc| {
        let garden = doc.game.as_ref().is_some_and(|game| {
            game.execution
                .stages
                .iter()
                .flat_map(|stage| &stage.nodes)
                .any(|node| node.module == "g1.rules")
        });
        if !garden || !doc.custom_sources.is_empty() {
            return Err("Expected the stock Crate Garden fixture".into());
        }
        Ok(())
    })?;
    for input in [
        GameInput::default(),
        action_input("g1.play"),
        action_input("g1.east"),
    ] {
        host.step(1. / 60., &input)?;
    }
    let state = host.session.state();
    let game = view(state)?;
    if state.tick != 3
        || state.scene != "level01"
        || game.current_level != 0
        || game.phase != Phase::Playing
        || game.moves != 1
        || game.warning.is_some()
    {
        return Err("Expected the first move on First Seed".into());
    }
    let commands = project_commands(&host.shared_document(), 0.)?;
    host.set_detailed_stats(true);
    let frame = host.render(960, 540)?;
    if (frame.width, frame.height) != (960, 540)
        || frame.stats.submitted_triangles == 0
        || frame.stats.shaded_pixels == 0
        || !frame
            .rgba
            .chunks_exact(4)
            .any(|p| p[..3] != frame.rgba[..3])
    {
        return Err("Expected visible geometry in the First Seed frame".into());
    }
    let rgb: Vec<u8> = frame
        .rgba
        .chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let receipt = serde_json::json!({
        "geometry": frame.stats,
        "commands": canonical_contract_hash(&commands)?,
        "view": canonical_contract_hash(&game)?,
        "rgb": module_engine_project::hash_bytes(&rgb),
        "rgba": module_engine_project::hash_bytes(&frame.rgba),
    });
    fs::create_dir(output).map_err(|e| e.to_string())?;
    write_png(&output.join("frame.png"), &frame)?;
    fs::write(output.join("frame.json"), receipt.to_string()).map_err(|e| e.to_string())
}
