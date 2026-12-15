"""Verify source-bound documentation commands in isolated project copies."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    output = Path(sys.argv[1]).resolve()
    queue = Path(sys.argv[2]).resolve()
    root = Path.cwd()
    output.mkdir(parents=True)
    baseline = "292db98d7a11b1cb07a9fa4c29fc1a6d46f09b7f"
    binary = queue / "results/629/artifacts/player-report/candidate/Editor.exe"
    expected = "3318feb48cb5af1b9599471a2833182759cec9efa540c66109c684754a3291ad"
    inputs = ["crates", "Cargo.toml", "Cargo.lock", "assets", "toolchain-manifest.json"]
    if subprocess.check_output(["git", "diff", "--name-only", baseline, "HEAD", "--", *inputs]):
        raise RuntimeError("Recorded Editor inputs differ from this source revision")
    if not binary.is_file() or sha(binary) != expected:
        target = queue / "work/docs-navigation-target"
        build_env = dict(os.environ, CARGO_TARGET_DIR=str(target))
        with (output / "build.log").open("wb") as log:
            subprocess.run(["cargo", "build", "--offline", "--locked", "--release",
                            "--target", "x86_64-pc-windows-msvc", "-p", "module-engine-editor"],
                           cwd=root, env=build_env, stdout=log, stderr=subprocess.STDOUT, check=True)
        binary = target / "x86_64-pc-windows-msvc/release/module-engine-editor.exe"
        expected = sha(binary)
        baseline = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    editor = output / "Editor.exe"
    shutil.copy2(binary, editor)
    env = dict(os.environ, MODULE_ENGINE_RESOURCE_ROOT=str(root))
    source = root / "game-project.json"
    occupied = root / "game-project-v4.json"
    before = {str(p): sha(p) for p in (source, occupied)}
    destination = output / "projects/migrated-arpg/project.json"
    commands = []

    def run(args, succeeds, name):
        result = subprocess.run([str(editor), *map(str, args)], cwd=root, env=env,
                                capture_output=True, timeout=300)
        (output / (name + ".stdout.log")).write_bytes(result.stdout)
        (output / (name + ".stderr.log")).write_bytes(result.stderr)
        commands.append({"arguments": list(map(str, args)), "exit_code": result.returncode})
        if (result.returncode == 0) != succeeds:
            raise RuntimeError("Unexpected command outcome: " + name)

    run(["--migrate-copy", source, occupied, "arpg"], False, "occupied")
    run(["--migrate-copy", source, destination, "arpg"], True, "new-copy")
    written = sha(destination)
    run(["--check", destination], True, "check-copy")
    run(["--migrate-copy", source, destination, "arpg"], False, "repeat")
    assert sha(destination) == written
    assert {str(p): sha(p) for p in (source, occupied)} == before
    receipt = {"head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
               "editor_source": baseline, "editor_sha256": expected,
               "input_sha256": before, "new_project_sha256": written, "commands": commands,
               "preserved_originals": True, "duplicate_destination_rejected": True}
    (output / "summary.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
