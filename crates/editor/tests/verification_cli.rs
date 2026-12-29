use std::path::Path;
use std::process::Command;

#[test]
fn self_check_matches_editor_features() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixture =
        module_engine_script::TestArtifactGuard::new(&root.join(".work/test-temp"), "editor-cli")
            .unwrap();
    let report = fixture.path().join("self-check");
    let output = Command::new(env!("CARGO_BIN_EXE_module-engine-editor"))
        .current_dir(&root)
        .arg("--self-check")
        .arg(&report)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if cfg!(feature = "verification") {
        assert!(output.status.success(), "{stderr}");
        let data = std::fs::read(report.join("report.json")).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(data["world_snapshots_equal"].as_bool(), Some(true));
        assert_eq!(data["world_frames_equal"].as_bool(), Some(true));
        for name in ["objects-world.json", "ecs-world.json"] {
            let source = report.join(name);
            let raw = std::fs::read(&source).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            assert!(value["game"].is_object());
            let check = Command::new(env!("CARGO_BIN_EXE_module-engine-editor"))
                .current_dir(&root)
                .arg("--check")
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                check.status.success(),
                "{}",
                String::from_utf8_lossy(&check.stderr)
            );
            assert_eq!(std::fs::read(source).unwrap(), raw);
        }
        assert!(
            data["geometry_pixels"]
                .as_u64()
                .is_some_and(|count| count > 0)
        );
    } else {
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.lines().any(|line| line
                == "ModuleEngine: --self-check requires an Editor built with --features verification"),
            "{stderr}"
        );
        assert!(
            !report.exists(),
            "rejected self-check created an output folder"
        );
    }
}

#[test]
fn native_panel_check_requires_verification_and_a_private_input() {
    let output = Command::new(env!("CARGO_BIN_EXE_module-engine-editor"))
        .arg("--verify-native-panel")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let expected = if cfg!(feature = "verification") {
        "Missing or oversized native panel scenario"
    } else {
        "--verify-native-panel requires an Editor built with --features verification"
    };
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .any(|line| line == format!("ModuleEngine: {expected}"))
    );
}

#[test]
fn graph_only_project_is_rejected_before_render_or_export() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixture = module_engine_script::TestArtifactGuard::new(
        &root.join(".work/test-temp"),
        "graph-only-cli",
    )
    .unwrap();
    let source = fixture.path().join("candidate.json");
    let destination = fixture.path().join("output");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("project.json")).unwrap()).unwrap();
    assert!(
        value
            .as_object_mut()
            .unwrap()
            .remove("game")
            .unwrap()
            .is_object()
    );
    let original = serde_json::to_vec(&value).unwrap();
    std::fs::write(&source, &original).unwrap();
    for flag in [
        "--check",
        "--render",
        "--export",
        "--export-team",
        "--export-game",
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_module-engine-editor"));
        command.current_dir(&root).arg(flag).arg(&source);
        if flag != "--check" {
            command.arg(&destination);
        }
        let result = command.output().unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && error.contains("missing game section"),
            "{flag}: {error}"
        );
        assert!(!destination.exists());
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
}
