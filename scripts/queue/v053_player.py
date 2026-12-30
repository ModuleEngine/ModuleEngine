"""V0.5.3 real sealed audio/no-audio Players and checked Full/Team boundaries.

Run in the one Pueue gpu slot. No system input, sound settings,
performance acceptance, source heuristics or modification of personal projects.
"""
import copy
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess

from v050_practical import _captured, digest, read, require, run, write
from v051_usage import index_fixture

TARGET = "x86_64-pc-windows-msvc"
GIB = 1024 ** 3
TESTS = {
    "module-engine-editor": (5, ["--features", "verification", "--bin", "module-engine-editor"]),
    "module-engine-two-arenas": (1, ["--features", "ui", "--lib"]),
}


def reserve(path, required=2 * GIB):
    free = shutil.disk_usage(path).free
    require(free >= required, f"insufficient-space: {path}: {free} available, {required} needed")
    return free


def inventory(root):
    # Compiler caches are operation data, never part of authored preservation.
    values = {}
    for directory, children, files in os.walk(root):
        children[:] = sorted(child for child in children if child != ".work")
        for name in sorted(files):
            path = Path(directory) / name
            values[path.relative_to(root).as_posix()] = digest(path)
    return values


def sealed(package):
    manifest = read(package / "player.json")
    for name, expected in manifest["files"].items():
        require(digest(package / name) == expected, "Player seal mismatch: " + name)
    return manifest


def deny(args, cwd, env, log, expected, destination=None):
    before = inventory(cwd)
    with log.open("wb") as stream:
        result = subprocess.run(list(map(str, args)), cwd=cwd, env=env,
                                stdout=stream, stderr=subprocess.STDOUT, timeout=180)
    text = log.read_text(encoding="utf-8", errors="replace")
    require(result.returncode != 0 and expected in text, "Missing intended refusal: " + str(log))
    require(inventory(cwd) == before, "A refused operation changed the input package")
    if destination:
        require(not destination.exists() or not any(destination.iterdir()), "Refusal published partial output")
    return {"exit_code": result.returncode, "expected": expected, "log": str(log)}


def no_audio_node(document):
    expected = copy.deepcopy(document)
    stages = expected["game"]["execution"]["stages"]
    removed = {node["id"] for stage in stages for node in stage["nodes"] if node["module"] == "game.audio"}
    require(len(removed) == 1, "Expected one stock audio request node")
    for stage in stages:
        stage["nodes"] = [node for node in stage["nodes"] if node["id"] not in removed]
        for node in stage["nodes"]:
            node["after"] = [prior for prior in node.get("after", []) if prior not in removed]
    return expected, sorted(removed)


def native_controller(document):
    require("custom_sources" not in document
            and "custom_sources" not in document.get("engine_profile", {}).get("blueprint", {}),
            "Unexpected source map in a native project")
    nodes = [n for s in document["game"]["execution"]["stages"] for n in s["nodes"]]
    require(not any(n["module"] == "custom.rust.update" for n in nodes), "Retired execution node")
    feedback = [n for n in nodes if n["id"] == "game-controller"]
    require(len(feedback) == 1 and feedback[0]["module"] == "game.interaction-feedback",
            "Missing native Two Arenas feedback system")
    return feedback[0]


def assert_native_files(package):
    for path in package.rglob("*"):
        relative = path.relative_to(package)
        require(path.suffix.lower() != ".rs" and path.name.lower() not in
                {"worker.exe", "worker", "cargo.toml", "cargo.lock", ".sdk", "script.json"},
                "Script code, build manifest or worker in native delivery: " + str(relative))


def verify_projection(package, source, cue_hashes, audio, logs, env):
    manifest = sealed(package)
    document = read(package / "project.json")
    require(("audio" in manifest["native_features"]) == audio, "Native audio feature differs from actual request")
    assert_native_files(package)
    require(native_controller(document) == native_controller(source), "Native controller changed during export")
    require(document.get("legacy_archive") == source.get("legacy_archive"), "Opaque archive was lost")
    for key in ("engine_profile", "engine_lock", "module_versions"):
        require(document.get(key) == source.get(key), "Inactive pins/profile changed: " + key)
    require(document["game"]["audio_cues"] == (source["game"]["audio_cues"] if audio else {}),
            "Operative cue settings differ from actual request")
    selected = {path for path in manifest["files"] if path in cue_hashes}
    require(selected == (set(cue_hashes) if audio else set()), "Incorrect WAV package closure")
    require({path for path in manifest["files"] if path.lower().endswith(".wav")} == selected,
            "Unexpected WAV outside the four confirmed cues")
    for path in selected:
        require(digest(package / path) == cue_hashes[path], "Cue bytes changed")
    output = logs.parent / (package.name + "-verification")
    run([package / "Player.exe", "--verify-package", package, output], package, env,
        logs / (package.name + "-verify.log"), 180)
    proof = read(output / "player-verification.json")
    require(proof["package_hashes_verified"] and proof["exact_contract_lock_verified"]
            and proof["authored_project_bytes_unchanged"] and not proof["source_compilation"],
            "Native package did not validate/execute")
    # This diagnostic intentionally disables services; native() establishes them.
    require(proof["services_enabled"] is False, "Changed verification semantics")
    sealed(package)
    return {"manifest": manifest, "project_sha256": digest(package / "project.json"),
            "exe_sha256": digest(package / "Player.exe"), "retained_cues": sorted(selected),
            "verification": str(output / "player-verification.json")}


def native(package, output, replay, audio, env):
    output.mkdir()
    local = dict(env, MODULE_ENGINE_GUI_VSYNC="off", MODULE_ENGINE_BENCHMARK_ARM="automatic",
                 MODULE_ENGINE_BENCHMARK_PROFILING="off", MODULE_ENGINE_BENCHMARK_FRAMES="1200",
                 MODULE_ENGINE_BENCHMARK_REPLAY=str(replay), MODULE_ENGINE_DXC=str(output / "unavailable/dxc.exe"))
    local.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    run([package / "Player.exe", "--benchmark-preset", output, "--state-root", output / "profile"],
        package, local, output / "player.log", 150)
    return native_report(package, output, replay, audio)


def native_report(package, output, replay, audio):
    report = read(output / "native-frame-report.json")
    require(report["complete"] and report["measurement_valid"] and report["error_frames"] == 0
            and report["last_error"] is None, "Native Player run incomplete or invalid")
    require(report["effective_present_mode"] == "Immediate" and not report["native_vsync_requested"]
            and report["presentation_pacing"] == "uncapped" and report["preset_output_valid"],
            "Not the ordinary uncapped Immediate Player")
    require("RTX 4080 SUPER" in report["vulkan_device"], "Expected hardware adapter not confirmed")
    require(report["input_mode"] == "recorded fixed-tick gameplay input"
            and report["input_replay"]["sha256"] == digest(replay), "Wrong actual input")
    services = report["service_diagnostics_final"]
    if audio:
        playback = services["audio.wav"]
        require(playback["played"] > 0 and playback["rendered_blocks"] > 0 and not playback["output_error"],
                "Real requested audio endpoint did not play the cue")
    else:
        require(services == {}, "No-audio game started a service")
    sealed(package)
    return {"report": str(output / "native-frame-report.json"), "services": services,
            "simulation_progress": report["simulation_progress"], "present_mode": report["effective_present_mode"],
            "scope": "Service/runtime execution evidence; no performance target or manual UX acceptance"}



def check_settings(report, document):
    # The shared snapshot includes Engine render variants even without an installed menu.
    # Check the real exposure, not an empty snapshot or labels guessed as audio.
    groups = document["engine"]["exposure"]["variants"]
    def graph_nodes(graph):
        for node in graph["nodes"]:
            yield node["id"]
            if node.get("subgraph"):
                yield from graph_nodes(node["subgraph"])
    nodes = set(graph_nodes(document["root"]))
    require(report["package_files_unchanged"] and not report["source_compilation"]
            and report["before"] == report["after"] and set(report["before"]) == set(groups),
            "Settings differ from the actual Engine exposure")
    for setting, group in groups.items():
        observed = report["before"][setting]
        expected = [{"id": key, "label": option["label"]} for key, option in sorted(group["options"].items())]
        require(observed["label"] == group["label"] and observed["options"] == expected
                and observed["selected"] == document["project"]["variants"].get(setting, group["default"]),
                "Render settings/active selection changed: " + setting)
        for option in group["options"].values():
            for command in option["commands"]:
                require(len(command) == 1 and next(iter(command)) in ("SetEnabled", "SetParameter", "SetResource")
                        and next(iter(command.values()))["pass"] in nodes,
                        "Fixture settings must control an actual render pass")
    require(report["menu_before"] == report["menu_after"]
            and all(not panels for panels in report["menu_before"].values()),
            "Stock controller unexpectedly exposes a menu")


def settings_negative_controls(report, document):
    check_settings(report, document)
    setting = copy.deepcopy(report)
    setting["before"]["audio.volume"] = {"label": "Volume", "selected": "on"}
    setting["after"] = copy.deepcopy(setting["before"])
    menu = copy.deepcopy(report)
    menu["menu_before"]["game-controller"] = [{"items": [{"setting": "audio.volume"}]}]
    menu["menu_after"] = copy.deepcopy(menu["menu_before"])
    for bad in (setting, menu):
        try:
            check_settings(bad, document)
        except RuntimeError:
            continue
        raise RuntimeError("Settings/audio negative control was accepted")
    return {"extra_audio_setting_rejected": True, "audio_menu_rejected": True}


def check_team_audio(team, evidence, source):
    document = read(team / "project.json")
    requests = evidence["discovery"]["requests"]
    require(not any(r["id"] in ("audio.wav", "audio.playback") for r in requests)
            and not any(n["module"] == "game.audio" for st in document["game"]["execution"]["stages"] for n in st["nodes"]),
            "Team still requests audio")
    require(document["engine"]["exposure"] == source["engine"]["exposure"]
            and evidence["before"]["document"]["engine"]["exposure"] == document["engine"]["exposure"]
            and not evidence["before"]["can_author_engine"] and not evidence["after"]["can_author_engine"],
            "Team render settings or rights changed")
    require(document["game"]["audio_cues"] == source["game"]["audio_cues"]
            and document["legacy_archive"] == source["legacy_archive"], "Team authoring archive was lost")


def check_team(team, reference, cue_hashes, logs, env, player, prefix, audio):
    team_manifest = read(team / ".module-engine-package.json")
    require(team_manifest["profile"] == "team", "Not an actual Team delivery")
    require("sdk_files" not in team_manifest and "gameplay_source_ids" not in team_manifest,
            "Team contains obsolete script metadata")
    assert_native_files(team)
    for section in ("files", "backend_files"):
        for path, sha in team_manifest[section].items():
            require(digest(team / path) == sha, "Team seal mismatch: " + path)
    team_document = read(team / "project.json")
    require(team_document["game"]["audio_cues"] == reference["game"]["audio_cues"]
            and team_document["asset_manifest"] == reference["asset_manifest"]
            and team_document["legacy_archive"] == reference["legacy_archive"], "Team authoring archive was pruned")
    for path, sha in cue_hashes.items():
        require(digest(team / path) == sha, "Team authoring cue bytes changed")
    refusal = deny([team / "ModuleEngine.exe", "--profile", "full", "--check", team / "project.json"],
                   team, env, logs / (prefix + "-full-denied.log"), "cannot enable Engine with --profile full")
    before = inventory(team)
    run([team / "ModuleEngine.exe", "--export-game", team / "project.json", player],
        team, env, logs / (prefix + "-export-player.log"), 5400)
    proof = verify_projection(player, team_document, cue_hashes, audio, logs, env)
    require(inventory(team) == before, "Team export changed frozen project files")
    return {"full_refusal": refusal, "export": proof}


def main():
    repo = Path.cwd()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("--prepare-only", action="store_true",
                        help="Use New Project and stop after the headless package checks")
    args = parser.parse_args()
    artifacts = args.artifacts.resolve()
    job = artifacts.parents[1].name
    require(job.isdigit(), "Expected queue result ID")
    parent = Path("E:/ModuleEngine-queue/work") / job
    require(Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve() == parent, "Unexpected queue work root")
    work = parent / "v053"
    require(not work.exists() and not artifacts.exists(), "Never overwrite previous verification data")
    initial_space = reserve(parent, 66 * GIB)
    work.mkdir()
    artifacts.mkdir()
    logs = artifacts / "logs"
    logs.mkdir()
    temporary = work / "temp"
    temporary.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), CARGO_INCREMENTAL="0",
               CARGO_PROFILE_RELEASE_DEBUG="0", TEMP=str(temporary), TMP=str(temporary), TMPDIR=str(temporary))
    for key in list(env):
        if key.startswith("MODULE_ENGINE_V05") or key in ("EFRAME_SCREENSHOT_TO", "MODULE_ENGINE_UI_SCREENSHOT_TO",
                "MODULE_ENGINE_RESOURCE_ROOT", "MODULE_ENGINE_CAPTURE_ATTACK", "MODULE_ENGINE_BENCHMARK_REPLAY"):
            env.pop(key)
    write(artifacts / "preflight.json", {"prepare_only": args.prepare_only, "commit": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "source_digest": os.environ.get("MODULE_ENGINE_QUEUE_SOURCE"), "queue_work": str(parent),
        "route": str(Path(__file__).resolve()), "route_sha256": digest(Path(__file__)),
        "initial_free_bytes": initial_space, "minimum_initial_bytes": 66 * GIB,
        "temporary_paths": {k: env[k] for k in ("CARGO_TARGET_DIR", "TEMP", "TMP", "TMPDIR")},
        "stop": "Missing stimulus, wrong request/features, changed source, seal, rights or incomplete native run fails; no retry to green"})
    for package, (count, extra) in TESTS.items():
        reserve(parent)
        log = logs / (package + ".log")
        run(["cargo", "test", "--offline", "--locked", "--release", "--target", TARGET, "-p", package,
             *extra, "v053_", "--", "--nocapture", "--test-threads=1"], repo, env, log, 5400)
        text = log.read_text(encoding="utf-8", errors="replace")
        require(re.search(rf"test result: ok\. {count} passed; 0 failed; 0 ignored;", text),
                f"Missing actual {count} V0.5.3 tests: {package}")
    reserve(parent)
    run(["cargo", "build", "--offline", "--locked", "--release", "--target", TARGET,
         "-p", "module-engine-editor", "--features", "verification"], repo, env, logs / "editor-build.log", 5400)
    full = work / "full"
    full.mkdir()
    archive = work / "source.tar"
    run(["git", "archive", "--format=tar", "--output", archive, "HEAD"], repo, env, logs / "archive.log")
    run(["tar.exe", "-xf", archive, "-C", full], repo, env, logs / "extract.log")
    editor = full / "ModuleEngine.exe"
    shutil.copy2(work / "target" / TARGET / "release/module-engine-editor.exe", editor)
    dxc = Path(env["MODULE_ENGINE_DXC"])
    for name in (dxc.name, "dxcompiler.dll", "dxil.dll"):
        shutil.copy2(dxc.parent / name, full / "tools/dxc" / name)
    run([editor, "--seal-source-project", full], full, env, logs / "seal-full.log")
    active = full / "v053-active.json"
    if args.prepare_only:
        # Use the same authoring path as New Project. Leave the bound
        # template intact and create both comparison inputs beside it.
        seed = full / "v053-template.json"
        run([editor, "--new", "two-arenas", seed], full, env, logs / "template.log")
        binding = read(seed.with_name(seed.name + ".module-engine-project.json"))
        require(binding["profile"] == "full" and Path(binding["package_root"]).samefile(full),
                "Template resolved another installation")
        original = read(seed)
        entries = original["asset_manifest"]["assets"].values()
        require(not any(a["path"].lower().startswith("assets/gpu/") for a in entries),
                "Backend assets leaked into the project index")
    else:
        run([editor, "--new-game", active], full, env, logs / "new-game.log")
        index_fixture(editor, active, artifacts / "index-preparation", env, "full")
        original = read(active)
    archive_value = {"null": None, "opaque": [1.0, {}, {"asset": "asset://archived", "parameter": "unchanged"}]}
    original.setdefault("legacy_archive", {})["v053.opaque"] = archive_value
    original["properties"]["inactive"]["global"]["v053.opaque"] = copy.deepcopy(archive_value)
    write(active, original)
    silent_data, removed = no_audio_node(original)
    silent = full / "v053-silent.json"
    write(silent, silent_data)
    active_feedback = dict(native_controller(original))
    silent_feedback = dict(native_controller(silent_data))
    for node in (active_feedback, silent_feedback):
        node.pop("after", None)
    require(active_feedback == silent_feedback, "Native controller payload must remain identical")
    # Prove that an obsolete authoring payload cannot silently export as a
    # different game. This disposable input contains no executable code.
    obsolete = full / "v053-obsolete.json"
    write(obsolete, dict(silent_data, custom_sources={"retired": "unsupported payload"}))
    denied = work / "denied-player"
    refusal = deny([editor, "--export-game", obsolete, denied], full, env, logs / "obsolete-denied.log",
                   "Unsupported legacy Custom Rust sources", denied)
    cues = original["game"]["audio_cues"]
    require(set(cues) == {"attack", "death", "hit", "victory"}, "Missing ordinary audio stimulus")
    cue_hashes = {path: digest(full / path) for path in cues.values()}
    manifest_paths = {entry["path"]: entry["sha256"] for entry in original["asset_manifest"]["assets"].values()}
    require(len(cue_hashes) == 4 and all(manifest_paths.get(path) == sha for path, sha in cue_hashes.items()),
            "Actual manifest does not contain the four real WAVs")
    before = inventory(full)
    write(artifacts / "inputs.json", {"active": original, "silent": silent_data, "retired_source_refusal": refusal,
          "removed_audio_node": removed, "cue_hashes": cue_hashes, "source_files_before": before,
          "only_silent_difference": "game.audio node and its ordering edges", "archive": archive_value})
    rows = []
    for name, source, audio in (("active", active, True), ("silent", silent, False)):
        reserve(parent)
        package = work / ("player-" + name)
        run([editor, "--export-game", source, package], full, env, logs / (name + "-export.log"), 5400)
        rows.append({"name": name, "package": str(package), **verify_projection(package, read(source), cue_hashes,
                     audio, logs, env)})
        require(inventory(full) == before, "Export changed authored files, sources or inactive data")
    team = work / "team-silent"
    reserve(parent)
    run([editor, "--export-team", silent, team], full, env, logs / "team-export.log", 5400)
    refusals = check_team(team, silent_data, cue_hashes, logs, env, work / "team-player-silent", "team", False)
    if args.prepare_only:
        active_team = work / "team-active"
        reserve(parent)
        run([editor, "--export-team", active, active_team], full, env, logs / "team-active-export.log", 5400)
        active_refusals = check_team(active_team, original, cue_hashes, logs, env, work / "team-player-active", "team-active", True)
        for root, expected in ((team, False), (active_team, True)):
            stages = read(root / "project.json")["game"]["execution"]["stages"]
            requested = any(n["module"] == "game.audio" for stage in stages for n in stage["nodes"])
            require(requested == expected, "Wrong Team audio request")
        require(inventory(full) == before, "Team export changed the source project")
        write(artifacts / "prepared.json", {
            "prepared": True, "editor_sha256": digest(editor), "work": str(work),
            "packages": rows, "source_files_after": before,
            "team": {d.name: inventory(d) for d in (team, active_team)},
            "team_controls": {"silent": refusals, "active": active_refusals},
            "scope": "Headless Full and Team exports. No native windows, service activity or interactive acceptance."})
        return
    # Real Editor windows inspect Full and Team without Play or audio execution.
    windows = []
    for name, app, project, expected in (("active", editor, active, True), ("silent", editor, silent, True),
                                        ("team", team / "ModuleEngine.exe", team / "project.json", False)):
        reserve(parent)
        row = _captured(app, project, artifacts / (name + "-window"), env, case="discovery", expected=expected)
        requests = row["report"]["discovery"]["requests"]
        require(any(request["id"] == "audio.wav" for request in requests) == (name == "active"),
                "Live window does not reflect the actual service requests")
        windows.append({"name": name, **row})
    check_team_audio(team, read(artifacts / "team-window/window.json"), silent_data)
    require(inventory(full) == before, "Window inspection changed authored source files")
    replay = artifacts / "interact-replay.json"
    write(replay, {"version": 1, "entity": 1,
        "segments": [{"ticks": 1, "actions": ["interact"]}, {"ticks": 29}] * 300})
    native_rows = []
    for name in ("active", "silent"):
        reserve(parent)
        package = work / ("player-" + name)
        native_rows.append({"name": name, **native(package, artifacts / (name + "-native"), replay, name == "active", env)})
        settings = artifacts / (name + "-settings")
        run([package / "Player.exe", "--settings-check", settings, "--state-root", settings / "profile"],
            package, env, logs / (name + "-settings.log"), 180)
        report = read(settings / "settings-report.json")
        check_settings(report, read(package / "project.json"))
        settings_negative_controls(report, read(package / "project.json"))
        sealed(package)
    require(inventory(full) == before, "Source data changed during exported Player execution")
    write(artifacts / "receipt.json", {"passed": True, "editor_sha256": digest(editor), "work": str(work),
        "packages": rows, "team_controls": refusals, "windows": windows, "native": native_rows,
        "source_files_after": inventory(full), "remaining_free_bytes": reserve(parent),
        "scope": "Real Full exports and native service execution; Team archive, elevation refusal and native export. No human or performance acceptance. Package verification disables services and is not the service proof."})


if __name__ == "__main__":
    main()
