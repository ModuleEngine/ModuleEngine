"""Build a sealed Crate Garden control and a relocated native game, without a window."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from mf72_player_ab import digest, git, require, run, verified_manifest, write
from verified_editor import TRIPLE, prepare_editor


def inventory(root):
    return {path.relative_to(root).as_posix(): digest(path)
            for path in sorted(root.rglob("*")) if path.is_file()}


def main(output, queue):
    source = Path.cwd()
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    require(source.drive.upper() == work.drive.upper() == "E:" and work.name.isdigit()
            and work == queue / "work" / work.name
            and output == queue / "results" / work.name / "artifacts" / "native-garden",
            "Expected the queue job's own E: directories")

    def reserve(gib):
        free = shutil.disk_usage(work).free
        require(free >= (gib + 2) * 1024 ** 3, f"Need {gib}+2 GiB on E: physical free={free}")
        return free

    available = reserve(64)
    output.mkdir()
    target = work / "target"
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0",
               MODULE_ENGINE_RESOURCE_ROOT=str(source))
    for key in ("TEMP", "TMP", "TMPDIR"):
        require(Path(env[key]).resolve().is_relative_to(work), "Unexpected temporary directory")
    example = source / "examples/native-game"
    write(output / "inputs.json", {
        "commit": git("rev-parse", "HEAD"), "tree": git("rev-parse", "HEAD^{tree}"),
        "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"], "available": available,
        "target": str(target), "player_target": str(source / ".work/player-native-target"),
        "triple": TRIPLE, "replay_sha256": digest(example / "first-seed.json"),
        "lock_sha256": digest(example / "Cargo.lock"), "route_sha256": digest(Path(__file__)),
        "scope": "One export, identical content, relocated validation and negative control. No window or timings.",
    })
    tooling = output / "tools"
    tooling.mkdir()
    editor, head, editor_hash = prepare_editor(queue, tooling, env)
    reserve(40)
    project = output / "fixture/project.json"
    package = output / "content"
    run([editor, "--new", "g1", project], source, env, output / "create.log", 240)
    original = inventory(project.parent)
    run([editor, "--export-game", project, package], source, env, output / "export.log", 5400)
    require(inventory(project.parent) == original, "Export changed the project")
    manifest = verified_manifest(package)
    require(sorted(manifest["native_features"]) == ["audio", "g1", "persistence", "ui", "vulkan"]
            and "Player.exe" in manifest["files"], "Expected the stock G1 Player and feature set")
    before = inventory(package)
    require(manifest["project"] == "project.json", "Unexpected project filename")

    reserve(16)
    env.pop("MODULE_ENGINE_RESOURCE_ROOT")
    run(["cargo", "build", "--release", "--offline", "--locked", "--target", TRIPLE,
         "--manifest-path", example / "Cargo.toml"], source, env, output / "game-build.log", 5400)
    built = target / TRIPLE / "release/NativeGarden.exe"
    game = output / built.name
    shutil.copy2(built, game)
    require(digest(built) == digest(game), "NativeGarden copy differs")
    env.pop("MODULE_ENGINE_DXC", None)
    run([game, "--check-content"], output, env, output / "check.log", 120)
    lines = (output / "check.log").read_text(encoding="utf-8", errors="replace").splitlines()
    results = [json.loads(line) for line in lines if line.startswith("{")]
    require(results == [{"game": "Crate Garden", "valid": True, "rules": "g1.rules",
                        "native_features": sorted(manifest["native_features"])}],
            "Native game did not validate the G1 package")
    # Change only the copy. Require a rejection by the seal, not a crash or
    # a missing executable. Retain the altered input and both process logs.
    altered = output / "altered"
    reserve(1)
    shutil.copytree(package, altered)
    damaged = altered / manifest["project"]
    with damaged.open("ab") as stream:
        stream.write(b" ")
    bad = inventory(altered)
    with (output / "tamper.log").open("wb") as log:
        result = subprocess.run([game, "--content-root", altered, "--check-content"],
                                cwd=output, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=120)
    expected = "Player file changed or corrupt: " + manifest["project"]
    require(result.returncode == 1 and expected in (output / "tamper.log").read_text(errors="replace"),
            "Did not observe the expected corrupt-file refusal")
    require(digest(game) == digest(built) and before == inventory(package) and bad == inventory(altered)
            and original == inventory(project.parent), "Validation changed an input")
    write(output / "summary.json", {
        "commit": head, "editor": editor_hash, "native_game": digest(game), "control": before["Player.exe"],
        "fixture": original, "content": before, "tamper": {"error": expected, "sha256": digest(damaged)},
        "free_at_end": reserve(0), "window_tested": False,
    })


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
