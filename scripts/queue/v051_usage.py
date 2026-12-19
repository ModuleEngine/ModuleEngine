"""V0.5.1 native read-only usage map: real Full/Team, ARPG/Puzzle."""
import os
import hashlib
import re
from pathlib import Path
import shutil
import subprocess
import sys
import time
from v050_practical import run, read, write, require, digest, _captured
from v050_workflow_followup import clean_fixture


def full_inventory(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in sorted(root.rglob("*")) if p.is_file()}


def verify_operation_files(before, after, root, process_id, started, finished, source_hashes, shader_reference=None):
    removed = sorted(before.keys() - after.keys())
    changed = sorted(k for k in before.keys() & after.keys() if before[k] != after[k])
    added = sorted(after.keys() - before.keys())
    allowed = {"build.log", "Cargo.toml", "module-engine-candidate.json", "failure.txt",
               "src/user_program.rs", "Cargo.lock", "src/main.rs", "source.rs", "build.rs"}
    unexpected = []
    candidates = {}
    shader_copies = []
    for name in added:
        if re.fullmatch(r"\.work/shader-cache/v1-[0-9a-f]{64}\.spv", name) and (shader_reference or {}).get(name) == after[name]:
            shader_copies.append({"path": name, "sha256": after[name], "proof": "Equal key and bytes in pre-process Full control"})
            continue
        match = re.fullmatch(r"(\.work/game-scripts/module_engine_worker_([0-9a-f]+)_([0-9a-f]+)_([0-9a-f]+))/(.+)", name)
        if not match or int(match.group(2), 16) != process_id or match.group(5) not in allowed:
            unexpected.append(name)
        else:
            candidates.setdefault(match.group(1), set()).add(match.group(5))
    ownership = []
    for directory, files in candidates.items():
        marker_path = root / directory / "module-engine-candidate.json"
        marker = read(marker_path) if marker_path.is_file() else {}
        completed = marker.get("completed_unix_nanos", "")
        valid = (files == allowed and marker.get("owner") == "module-engine-script/1"
                 and marker.get("state") == "failed" and str(completed).isdigit()
                 and started <= int(completed) / 1e9 <= finished
                 and after.get(directory + "/source.rs") in source_hashes)
        ownership.append({"directory": directory, "files": sorted(files), "marker": marker,
                          "process_id": process_id, "valid": valid})
        if not valid:
            unexpected.extend(directory + "/" + name for name in files)
    return {"removed": removed, "changed": changed, "added_operation_files": added,
            "candidate_ownership": ownership,
            "shader_control_matches": shader_copies,
            "unexpected_additions": unexpected, "passed": not (removed or changed or unexpected)}


def shader_reference_before(full, source):
    """Only already existing artifacts from the same owned Full shader inputs."""
    inputs = {}
    manifest = read(source / ".module-engine-package.json")
    # Source Full and exported Team assign these inputs to different inventories.
    # Neither inventory overrides the other when both mention the same path.
    for section in ("files", "backend_files"):
        for relative, expected in manifest[section].items():
            if relative.startswith("assets/gpu/") and Path(relative).suffix in (".hlsl", ".hlsli", ".json"):
                require(relative not in inputs or inputs[relative] == expected, "Conflicting shader inventory hashes")
                require(digest(source / relative) == digest(full / relative) == expected, "Shader control inputs differ from verified package")
                inputs[relative] = expected
    require(inputs, "No verified shader control inputs")
    artifacts = {}
    for path in (full / ".work/shader-cache").glob("v1-*.spv"):
        require(re.fullmatch(r"v1-[0-9a-f]{64}\.spv", path.name), "Unexpected Full control cache key")
        data = path.read_bytes()
        require(len(data) >= 20 and len(data) % 4 == 0 and data[:4] == b"\x03\x02\x23\x07", "Invalid Full control SPIR-V")
        artifacts[path.relative_to(full).as_posix()] = hashlib.sha256(data).hexdigest()
    return {"source_root": str(full), "package_root": str(source),
            "full_manifest_sha256": digest(full / ".module-engine-package.json"),
            "package_manifest_sha256": digest(source / ".module-engine-package.json"),
            "full_editor_sha256": digest(full / "ModuleEngine.exe"),
            "recorded_unix": time.time(), "inputs": inputs, "artifacts": artifacts}


def verify_detail(capture, audio):
    witness, detail = capture["map"], capture["detail"]
    require(detail["origin"] == "actual expanded audio usage body", "Missing actual expanded detail")
    require(detail["provider"] == audio["provider"] and detail["consumers"] == audio["consumers"], "Expanded detail differs from current map")
    require(detail["can_author_engine"] == witness["can_author_engine"], "Detail rights differ")
    require(detail["frame"] == witness["frame"] == capture["frame"], "Stale UI frame witness")
    require(detail["process_id"] == witness["process_id"] == capture["process_id"], "Wrong native process")
    body, clip = detail["content_rect"], detail["clip_rect"]
    require(body[2] > body[0] and body[3] > body[1] and clip[2] > clip[0] and clip[3] > clip[1], "Empty detail visibility")
    require(body[0] >= clip[0] - .5 and body[1] >= clip[1] - .5 and body[2] <= clip[2] + .5 and body[3] <= clip[3] + .5, "Expanded body is clipped")


def index_fixture(editor, project, output, env, profile):
    """Explicit fixture preparation from ordinary native indexing, before baseline."""
    output.mkdir()
    personal = output / "personal"
    personal.mkdir()
    local = dict(env, MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=str(personal),
                 MODULE_ENGINE_UI_SCREENSHOT_TO=str(output / "window.png"),
                 MODULE_ENGINE_CAPTURE_SIZE="1280x960", MODULE_ENGINE_UI_SETTLE_MS="500",
                 MODULE_ENGINE_CAPTURE_VIEW="settings", MODULE_ENGINE_V050_CASE="startup-only",
                 MODULE_ENGINE_V050_EXPECT_ENGINE="true" if profile == "full" else "false")
    before = digest(project)
    with (output / "editor.log").open("wb") as log:
        process = subprocess.run([str(editor), str(project)], cwd=editor.parent,
                                 env=local, stdout=log, stderr=subprocess.STDOUT, timeout=150)
    require(digest(project) == before, "Native indexing unexpectedly published project data")
    observed = read(output / "window.startup.json")
    if process.returncode:
        require(process.returncode == 101 and "assertion failed: !self.has_unsaved_work()" in
                (output / "editor.log").read_text(errors="replace"), "Unexpected startup failure")
    final = observed["observations"][-1]["state"]
    if final["document"] == final["saved"]:
        require(process.returncode == 0, "Clean startup unexpectedly failed")
        receipt = {"unchanged": True, "project_sha256": before}
    else:
        receipt = clean_fixture(project, [{"profile": profile, "repeat": "initial",
            "project_sha256_before": before, "project_sha256_after": digest(project),
            "observations": observed}], profile)
    write(output / "index-preparation.json", receipt)


def main(*, composition=None):
    artifacts = Path(sys.argv[1]).resolve()
    artifacts.mkdir(parents=True)
    repo = Path.cwd()
    job = artifacts.parents[1].name
    require(job.isdigit(), "Expected queue job")
    base = Path("E:/ModuleEngine-queue/work")
    if composition:
        require(Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve() == base / job, "Unexpected queue storage")
    work = base / job / "v052" if composition else base / ("v051-" + job)
    require(not work.exists(), "Never overwrite an owned result")
    require(shutil.disk_usage(work.parent).free > 17 * 1024**3, "Need 15 GiB plus reserve")
    work.mkdir()
    temporary = work / "temp"
    temporary.mkdir()
    logs = artifacts / "logs"
    logs.mkdir()
    env = dict(os.environ, CARGO_TARGET_DIR=str(work / "target"), CARGO_INCREMENTAL="0",
               CARGO_PROFILE_RELEASE_DEBUG="0", MODULE_ENGINE_V051_USAGE="1",
               TEMP=str(temporary), TMP=str(temporary))
    # Window checks read authored requests without starting Play or audio.
    for package, args in (("module-engine-player", ["--lib", "--features", "arpg,puzzle,audio,persistence", "capabilities::tests::"]),
                          ("module-engine-editor", ["--bin", "module-engine-editor", "--features", "verification", "app::engine_overview::tests::"])):
        extra = ["app::composition_edit::tests::"] if composition and package == "module-engine-editor" else []
        run(["cargo", "test", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc", "-p", package, *args,
             "--", *extra, "--nocapture", "--test-threads=1"], repo, env, logs / (package + ".log"), 5400)
        counts = re.findall(r"test result: ok\. (\d+) passed", (logs / (package + ".log")).read_text(encoding="utf-8", errors="replace"))
        require(sum(map(int, counts)) > 0, "Cargo filter executed no successful tests: " + package)
        if extra:
            tests = (logs / (package + ".log")).read_text(encoding="utf-8", errors="replace")
            # --nocapture can interleave diagnostics between a test name and its result.
            # Require the complete run to pass with no ignored tests.
            require(re.search(r"test result: ok\. \d+ passed; 0 failed; 0 ignored;", tests), "Tests skipped")
            require("test app::engine_overview::tests::" in tests, "Overview tests missing")
            names = set(re.findall(r"test app::composition_edit::tests::(\w+) \.\.\.", tests))
            require(len(names) >= 10 and
                    "composition_controls_keep_refusal_and_apply_bound_to_the_selected_module" in names,
                    "Missing Full/Team composition regressions")
    run(["cargo", "build", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc",
         "-p", "module-engine-editor", "--features", "verification"], repo, env, logs / "build.log", 5400)
    full = work / "full"
    full.mkdir()
    archive = work / "source.tar"
    run(["git", "archive", "--format=tar", "--output", archive, "HEAD"], repo, env, logs / "archive.log")
    run(["tar.exe", "-xf", archive, "-C", full], repo, env, logs / "extract.log")
    editor = full / "ModuleEngine.exe"
    shutil.copy2(work / "target/x86_64-pc-windows-msvc/release/module-engine-editor.exe", editor)
    dxc = Path(env["MODULE_ENGINE_DXC"])
    for name in (dxc.name, "dxcompiler.dll", "dxil.dll"):
        shutil.copy2(dxc.parent / name, full / "tools/dxc" / name)
    run([editor, "--seal-source-project", full], full, env, logs / "seal.log")
    rows = []
    for name, command in (("arpg", "--new-game"), ("puzzle", "--new-puzzle")):
        project = full / (name + ".json")
        run([editor, command, project], full, env, logs / (name + "-new.log"))
        team = work / ("team-" + name)
        run([editor, "--export-team", project, team], full, env, logs / (name + "-team.log"), 600)
        for profile, app, source in (("full", editor, project), ("team", team / "ModuleEngine.exe", team / "project.json")):
            index_fixture(app, source, artifacts / (name + "-" + profile + "-index"), env, profile)
            output = artifacts / (name + "-" + profile)
            shader_control = shader_reference_before(full, app.parent)
            write(artifacts / (name + "-" + profile + "-shader-control.json"), shader_control)
            before = full_inventory(source.parent)
            row = _captured(app, source, output, env, case="discovery", expected=profile == "full")
            after = full_inventory(source.parent)
            capture = read(output / "window.usage-frame.json")
            execution = read(output / "execution.json")
            preservation = verify_operation_files(before, after, source.parent, capture["process_id"],
                                                  execution["started_unix"], execution["finished_unix"],
                                                  {hashlib.sha256(code.encode()).hexdigest() for code in capture["map"]["document"]["custom_sources"].values()},
                                                  shader_control["artifacts"])
            write(output / "complete-files.json", {"before": before, "after": after, "operation": preservation, "pre_process_shader_control": shader_control})
            require(preservation["passed"], "Existing files changed or unexpected operation files appeared")
            witness = capture["map"]
            require(witness["origin"] == "live read-only usage panel", "Not a live usage panel")
            require(witness["can_author_engine"] == (profile == "full"), "Changed Engine rights")
            audio_ids = ("audio.playback", "audio.wav")
            audio = next(r for r in witness["rows"] if r["provider"]["id"] in audio_ids)
            verify_detail(capture, audio)
            requests = row["report"]["discovery"]["requests"]
            wanted = any(r["id"] in audio_ids for r in requests)
            require(wanted == (name == "arpg"), "Wrong real game audio request")
            require(audio["provider"]["id"] == ("audio.wav" if wanted else "audio.playback"), "Lost requested alias or unrequested canonical factory")
            require(bool(audio["consumers"]) == wanted, "Usage map differs from actual requests")
            require(not witness["diagnostics"], "Usage inventory has unresolved diagnostics")
            service_rows = [r for r in witness["rows"] if r["provider"]["metadata"]["kind"] == "service"]
            requested_ids = {r["id"] for r in requests}
            for service in service_rows:
                selected = service["provider"]["participation"]["value"]
                require(selected == (service["provider"]["id"] in requested_ids), "Service selection differs from requests")
                require(bool(service["consumers"]) == selected, "Missing or spurious service consumer")
            execution = read(output / "execution.json")
            rows.append({"game": name, "profile": profile, "audio": audio, "execution": execution})
        if composition and name == "arpg":
            composition(editor, project, team, artifacts, env)
    write(artifacts / "receipt.json", {"passed": True, "rows": rows, "work": str(work),
        "editor_sha256": digest(editor), "scope": "Real windows, no Play/audio device execution; no novice acceptance"})


if __name__ == "__main__":
    main()
