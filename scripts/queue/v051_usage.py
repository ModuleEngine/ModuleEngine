"""V0.5.1 native read-only usage map: real Full/Team, ARPG/Puzzle."""
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
from v050_practical import run, read, write, require, digest, _captured
from v050_workflow_followup import clean_fixture


def full_inventory(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in sorted(root.rglob("*")) if p.is_file()}


def verify_operation_files(before, after):
    removed = sorted(before.keys() - after.keys())
    changed = sorted(k for k in before.keys() & after.keys() if before[k] != after[k])
    added = sorted(after.keys() - before.keys())
    allowed = {"build.log", "Cargo.toml", "module-engine-candidate.json", "failure.txt",
               "src/user_program.rs", "Cargo.lock", "src/main.rs", "source.rs", "build.rs"}
    unexpected = []
    for name in added:
        match = re.fullmatch(r"\.work/game-scripts/module_engine_worker_[0-9]+_[0-9]+_[0-9a-f]+/(.+)", name)
        if not match or match.group(1) not in allowed:
            unexpected.append(name)
    return {"removed": removed, "changed": changed, "added_operation_files": added,
            "unexpected_additions": unexpected, "passed": not (removed or changed or unexpected)}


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


def main():
    artifacts = Path(sys.argv[1]).resolve()
    artifacts.mkdir(parents=True)
    repo = Path.cwd()
    job = artifacts.parents[1].name
    require(job.isdigit(), "Expected queue job")
    work = Path("E:/ModuleEngine-queue/work") / ("v051-" + job)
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
    # No Game/Play is started: the inventory only reads authored requests and
    # the native captures remain in Project Settings (no audio service factory).
    for package, args in (("module-engine-player", ["--lib", "--features", "arpg,puzzle,audio,persistence", "capabilities::tests::"]),
                          ("module-engine-editor", ["--bin", "module-engine-editor", "--features", "verification", "app::engine_overview::tests::"])):
        run(["cargo", "test", "--offline", "--locked", "--release", "--target", "x86_64-pc-windows-msvc", "-p", package, *args,
             "--", "--nocapture", "--test-threads=1"], repo, env, logs / (package + ".log"), 5400)
        counts = re.findall(r"test result: ok\. (\d+) passed", (logs / (package + ".log")).read_text(encoding="utf-8", errors="replace"))
        require(sum(map(int, counts)) > 0, "Cargo filter executed no successful tests: " + package)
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
            before = full_inventory(source.parent)
            row = _captured(app, source, output, env, case="discovery", expected=profile == "full")
            after = full_inventory(source.parent)
            preservation = verify_operation_files(before, after)
            write(output / "complete-files.json", {"before": before, "after": after, "operation": preservation})
            require(preservation["passed"], "Existing files changed or unexpected operation files appeared")
            witness = read(output / "window.usage.json")
            require(witness["origin"] == "live read-only usage panel", "Not a live usage panel")
            require(witness["can_author_engine"] == (profile == "full"), "Changed Engine rights")
            detail = read(output / "window.usage-detail.json")
            require(detail["origin"] == "actual expanded audio usage body", "Missing actual expanded detail")
            audio_ids = ("audio.playback", "audio.wav")
            audio = next(r for r in witness["rows"] if r["provider"]["id"] in audio_ids)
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
    write(artifacts / "receipt.json", {"passed": True, "rows": rows, "work": str(work),
        "editor_sha256": digest(editor), "scope": "Real windows, no Play/audio device execution; no novice acceptance"})


if __name__ == "__main__":
    main()
