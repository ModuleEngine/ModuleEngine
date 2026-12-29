//! Execute the actual native rules; this is not a simulated replay observer.
use module_engine_core::{GameInput, GameSession, WorldKind};
use module_engine_g1::{Phase, profile, view};
use serde_json::Value;

#[test]
fn native_inspector_color_is_a_visible_garden_parameter_without_moving_the_pawn() {
    let source = module_engine_g1::project();
    let authored = serde_json::to_vec(&source).unwrap();
    let registry = module_engine_g1::registry();
    let prepared = source.prepare_runtime(&registry).unwrap();
    let mut game = GameSession::new_with_registry(prepared, WorldKind::Ecs, registry).unwrap();
    let before = game.state().world.object(900001).unwrap();
    game.apply_commands(&[module_engine_core::WorldCommand::SetColor {
        id: 900001,
        color: [21, 43, 65, 255],
    }])
    .unwrap();
    let after = game.state().world.object(900001).unwrap();
    assert_eq!(after.transform, before.transform);
    assert_eq!(after.color, [21, 43, 65, 255]);
    let scene = game.presentation_snapshot().unwrap();
    let pawn = scene.items.iter().find(|item| item.id == 900001).unwrap();
    assert_eq!(pawn.color, [21, 43, 65, 255]);
    assert_eq!(serde_json::to_vec(&source).unwrap(), authored);
    assert_eq!(game.state().tick, 0);
}

#[test]
fn first_seed_replay_commits_real_native_movement_victory_and_restart() {
    let tape: Value = serde_json::from_str(include_str!("../first-seed.json")).unwrap();
    assert_eq!(tape["version"], 1);
    assert_eq!(tape["entity"], 900001);
    let source = module_engine_g1::project();
    let registry = module_engine_g1::registry();
    let prepared = source.prepare_runtime(&registry).unwrap();
    let mut game = GameSession::new_with_registry(prepared, WorldKind::Ecs, registry).unwrap();
    let mut tick = 0u64;
    let mut actions = Vec::new();
    let mut expected_phase = Phase::Menu;
    let mut expected_moves = 0;
    let mut expected_position = [0.0, 0.42, 1.0];
    let mut solved = false;
    for segment in tape["segments"].as_array().unwrap() {
        let mut packet = segment.clone();
        let count = packet
            .as_object_mut()
            .unwrap()
            .remove("ticks")
            .unwrap()
            .as_u64()
            .unwrap();
        let input: GameInput = serde_json::from_value(packet).unwrap();
        assert!(count > 0);
        assert!(input.actions.is_empty() || count == 1);
        for _ in 0..count {
            tick += 1;
            if !input.actions.is_empty() {
                let before = view(game.state()).unwrap();
                assert_eq!(before.phase, expected_phase);
                assert_eq!(before.moves, expected_moves);
                assert_eq!(
                    game.state().world.transform(900001).unwrap().translation,
                    expected_position
                );
            }
            assert_eq!(game.step(1.0 / 60.0, &input).unwrap(), 1);
            assert_eq!(game.state().tick, tick);
            if let Some(action) = input.actions.first() {
                actions.push((tick, action.clone()));
                match action.as_str() {
                    "g1.play" | "g1.restart" => {
                        expected_phase = Phase::Playing;
                        expected_moves = 0;
                        expected_position = [0.0, 0.42, 1.0];
                        if action == "g1.restart" {
                            assert!(
                                game.events()
                                    .iter()
                                    .any(|e| e.name == "g1.audio" && e.payload["cue"] == "ui")
                            );
                        }
                    }
                    "g1.north" => {
                        assert_eq!(expected_phase, Phase::Playing);
                        expected_phase = Phase::Victory;
                        expected_moves = 1;
                        expected_position = [0.0, 0.42, 0.0];
                        solved = true;
                        assert!(game.events().iter().any(|e| e.name == "g1.moved"
                            && e.payload["moves"] == 1
                            && e.payload["pushed"] == true
                            && e.payload["solved"] == true));
                        assert!(
                            game.events()
                                .iter()
                                .any(|e| e.name == "g1.audio" && e.payload["cue"] == "win")
                        );
                    }
                    other => panic!("Unexpected action {other}"),
                }
                assert!(game.events().iter().any(|e| e.name == "g1.save"));
            } else if tick > 1 {
                assert!(
                    game.events()
                        .iter()
                        .all(|e| e.name != "g1.moved" && e.name != "g1.save")
                );
            }
            let current = view(game.state()).unwrap();
            assert_eq!(current.phase, expected_phase, "tick {tick}");
            assert_eq!(current.moves, expected_moves, "tick {tick}");
            assert_eq!(
                game.state().world.transform(900001).unwrap().translation,
                expected_position,
                "tick {tick}"
            );
            assert_eq!(
                profile(game.state()).unwrap().campaign.best("level01"),
                solved.then_some(1)
            );
        }
    }
    assert_eq!(tick, 3600);
    assert_eq!(
        actions,
        vec![
            (61, "g1.play".into()),
            (91, "g1.north".into()),
            (121, "g1.restart".into()),
            (151, "g1.north".into()),
            (181, "g1.restart".into()),
            (211, "g1.north".into()),
            (241, "g1.restart".into()),
            (271, "g1.north".into())
        ]
    );
    assert_eq!(expected_phase, Phase::Victory);
    assert_eq!(expected_moves, 1);
}
