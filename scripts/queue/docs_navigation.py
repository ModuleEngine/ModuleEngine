"""Verify source-bound documentation commands in isolated project copies."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

from verified_editor import prepare_editor


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    output = Path(sys.argv[1]).resolve()
    queue = Path(sys.argv[2]).resolve()
    root = Path.cwd()
    output.mkdir(parents=True)
    target = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]) / "docs-nav-target"
    editor, baseline, expected = prepare_editor(queue, output, dict(os.environ, CARGO_TARGET_DIR=str(target)))
    env = dict(os.environ, MODULE_ENGINE_RESOURCE_ROOT=str(root))
    source = root / "game-project.json"
    occupied = root / "game-project-v4.json"
    before = {str(p): sha(p) for p in (source, occupied)}
    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", "assets", "game-project.json", "game-project-v4.json"])
    source_files = [root / name.decode() for name in tracked.split(b"\0") if name]
    source_tree_before = {p.relative_to(root).as_posix(): sha(p) for p in source_files}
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
        if not succeeds and b"Destination project already exists" not in result.stderr:
            raise RuntimeError("Command failed for a different reason: " + name)

    run(["--migrate-copy", source, occupied, "arpg"], False, "occupied")
    run(["--migrate-copy", source, destination, "arpg"], True, "new-copy")
    written = sha(destination)
    migrated = json.loads(destination.read_bytes())
    assert migrated.get("game") is not None
    accepted_before = {p.relative_to(destination.parent).as_posix(): sha(p)
                       for p in destination.parent.rglob("*") if p.is_file()}
    run(["--check", destination], True, "check-copy")
    run(["--migrate-copy", source, destination, "arpg"], False, "repeat")
    assert sha(destination) == written
    assert {str(p): sha(p) for p in (source, occupied)} == before
    assert {p.relative_to(root).as_posix(): sha(p) for p in source_files} == source_tree_before
    assert {p.relative_to(destination.parent).as_posix(): sha(p)
            for p in destination.parent.rglob("*") if p.is_file()} == accepted_before
    receipt = {"head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
               "editor_source": baseline, "editor_sha256": expected,
               "input_sha256": before, "new_project_sha256": written, "commands": commands,
               "source_tree_sha256": source_tree_before, "accepted_tree_sha256": accepted_before,
               "preserved_originals": True, "duplicate_destination_rejected": True}
    (output / "summary.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
