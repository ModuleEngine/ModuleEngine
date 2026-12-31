//! Replay the native Two Arenas controller outside the timed Player process.
use module_engine_core::{GameInput, canonical_contract_hash};
use module_engine_player::{package::build_package_host, write_png};
use serde_json::json;
use std::env;
use std::fs;
use std::path::Path;

fn main() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [package, output, mode] = args.as_slice() else {
        return Err("Usage: stock_controller_replay <package> <output> <native>".into());
    };
    if mode != "native" {
        return Err("Expected native replay mode".into());
    }
    let output = Path::new(output);
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let mut host = build_package_host(Path::new(package), false, false)?;
    let source_sha256 = canonical_contract_hash(&host.accepted_document().game)?;
    let mut rows = Vec::with_capacity(390);
    for tick in 1..=390 {
        let interact = tick % 59 == 0;
        let mut input = GameInput::default();
        if interact {
            input.actions.insert("interact".into());
        }
        if host.step_budget(1. / 60., &input, 1)? != 1 || host.session.state().tick != tick {
            return Err(format!("Expected exactly one committed tick at {tick}"));
        }

        let state = host.session.state();
        let events = host.session.events();
        let controller_state = host
            .session
            .system_states()
            .get("game-controller")
            .cloned()
            .ok_or("Native controller did not activate")?;
        if controller_state["ticks"].as_u64() != Some(tick) {
            return Err(format!("Sealed controller did not advance at tick {tick}"));
        }
        let color = state
            .world
            .object(1)
            .ok_or("Player object 1 is missing")?
            .color;
        if interact
            && (color != [250, 180, 75, 255]
                || !events.iter().any(|event| {
                    event.name == "Sound" && event.payload == json!({"cue":"hit","object":1})
                }))
        {
            return Err(format!(
                "Interact lost its color or sound command at tick {tick}"
            ));
        }
        rows.push(json!({
            "tick": tick,
            "world": canonical_contract_hash(state)?,
            "systems": canonical_contract_hash(&host.session.system_states())?,
            "events": canonical_contract_hash(&events)?,
            "controller_state": controller_state,
            "event_count": events.len(),
            "interact": interact,
            "player_color": color,
        }));
        if matches!(tick, 59 | 390) {
            let frame = host.render(960, 540)?;
            write_png(&output.join(format!("tick-{tick}.png")), &frame)?;
        }
    }
    let result = json!({"authored_game_sha256":source_sha256, "device":host.device, "ticks":rows});
    fs::write(
        output.join("replay.json"),
        serde_json::to_vec_pretty(&result).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}
