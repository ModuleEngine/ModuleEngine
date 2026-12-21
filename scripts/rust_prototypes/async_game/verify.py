"""Run inside one Windows Pueue snapshot. Never open a project or install a tool."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TARGET = "x86_64-pc-windows-msvc"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def write(path, data):
    with path.open("x", encoding="utf8") as f:
        json.dump(data, f, indent=2)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def packages(lock):
    data = tomllib.loads(lock.read_text(encoding="utf8"))
    return {(x["name"], x["version"], x.get("source"), x.get("checksum"))
            for x in data["package"]}


def isolated(path):
    resolved = path.resolve(strict=True)
    require(resolved.is_dir() and resolved.drive.upper() == "E:", "Expected E: storage")
    return resolved


def reserve(directory, gib):
    free = shutil.disk_usage(directory).free
    require(free >= gib * 2**30, f"Insufficient E: storage at {directory}: {free} bytes")
    return free


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("stage", choices=("gate", "series", "window", "editor"))
    p.add_argument("out", type=Path)
    args = p.parse_args()
    require(os.name == "nt" and __debug__, "Use the Windows queue with assertions enabled")
    work = isolated(Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]))
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    require(target == ROOT / "target" and target.drive.upper() == "E:", "Unexpected snapshot target")
    tmp = isolated(Path(os.environ["TEMP"]))
    require(tmp == work / "tmp", "Unexpected private directories")
    directory = isolated(args.out.parent) / args.out.name
    require(directory.parent.parent.name == work.name and
            directory.parent.name == "artifacts" and
            directory.parent.parent.parent == work.parent.parent / "results",
            "Output must belong to this queue job")
    directory.mkdir()
    env = dict(os.environ, CARGO_INCREMENTAL="0", CARGO_NET_OFFLINE="true",
               TEMP=str(tmp), TMP=str(tmp), TMPDIR=str(tmp), PYTHONDONTWRITEBYTECODE="1")
    with_editor = args.stage in ("editor", "window")
    receipt = {
        "stage": args.stage, "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"],
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "cargo": subprocess.check_output(["cargo", "--version"], env=env, text=True).strip(),
        "rustc": subprocess.check_output(["rustc", "-vV"], env=env, text=True).strip(),
        "work": str(work), "target": str(target), "tmp": str(tmp),
        "initial_free": reserve(work, 24 if with_editor else 8),
        "commands": [], "files": {}, "target_triple": TARGET,
    }
    write(directory / "inputs.json", receipt)

    def run(command, label, timeout):
        reserve(work, 3)
        argv = list(map(str, command))
        print(label, flush=True)
        receipt["commands"].append(argv)
        with (directory / (label + ".log")).open("xb") as log:
            result = subprocess.run(argv, cwd=ROOT, env=env, timeout=timeout,
                                    stdout=log, stderr=subprocess.STDOUT)
        if result.returncode:
            raise RuntimeError(f"{label} exited {result.returncode}, see {label}.log")

    def save(executable, name):
        src = target / TARGET / "release" / executable
        dest = directory / name
        require(not dest.exists() and src.resolve().is_relative_to(target), "Unexpected binary path")
        shutil.copyfile(src, dest)
        require(digest(src) == digest(dest), "Executable copy mismatch")
        receipt["files"][name] = digest(dest)
        return dest

    try:
        # Detached mini-workspace. Keep P2 in its original relative location.
        stage = work / "src"
        for source, rel in ((HERE / "game", "async_game/game"), (HERE.parent / "p2", "p2")):
            dest = stage / rel
            dest.mkdir(parents=True)
            for file in [source / "Cargo.toml", *sorted(source.glob("*.rs"))]:
                shutil.copyfile(file, dest / file.name)
        game = stage / "async_game/game"
        lock = game / "Cargo.lock"
        shutil.copyfile(ROOT / "Cargo.lock", lock)
        manifest = ["--manifest-path", game / "Cargo.toml"]
        run(["cargo", "metadata", "--offline", "--format-version", "1", *manifest],
            "game-resolve", 180)
        expected = {("module-engine-rust-p2", "0.0.0", None, None),
                    ("module-engine-async-game-prototype", "0.0.0", None, None)}
        require(packages(lock) - packages(ROOT / "Cargo.lock") == expected, "Unexpected package set")
        shutil.copyfile(lock, directory / "Cargo.lock")
        receipt["lock_sha256"] = digest(lock)
        flags = ["--release", "--offline", "--locked", "--target", TARGET]
        run(["cargo", "test", *flags, *manifest, "--", "--test-threads=1"], "game-tests", 1800)
        run(["cargo", "build", *flags, *manifest], "game-build", 1200)
        exe = save("Game.exe", "Game.exe")
        if with_editor:
            run(["cargo", "build", *flags, "-p", "module-engine-editor",
                 "--features", "verification"], "editor-build", 7200)
            editor = save("module-engine-editor.exe", "module-engine-editor.exe")
            run([sys.executable, "-B", HERE / "editor_check.py", exe, editor,
                 directory / "editor", args.stage], "editor-control", 210)
        else:
            run([sys.executable, "-B", HERE / "trials/run.py", "--exe", exe,
                 "--out", directory / "trials", "--stage", args.stage],
                "game-trials", 3600)
        for name, sha in receipt["files"].items():
            require(digest(directory / name) == sha, "Executable changed during verification")
        receipt["passed"] = True
    finally:
        receipt["final_free"] = shutil.disk_usage(work).free
        write(directory / "build.json", receipt)


if __name__ == "__main__":
    main()
