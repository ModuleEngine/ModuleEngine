"""Measure portability of one pure registry dependency between isolated Cargo targets."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

TRIPLE = "x86_64-pc-windows-msvc"
COMMAND = ["cargo", "build", "--offline", "--locked", "--release", "--target", TRIPLE,
           "-p", "itoa", "--message-format=json"]


def run(target, name):
    start = time.perf_counter()
    raw = subprocess.check_output(COMMAND, env=dict(os.environ, CARGO_TARGET_DIR=str(target)))
    (out / f"{name}.jsonl").write_bytes(raw)
    records = [json.loads(line) for line in raw.splitlines()]
    libraries = [r for r in records if r["reason"] == "compiler-artifact"]
    if len(libraries) != 1 or libraries[0]["target"]["name"] != "itoa":
        raise RuntimeError("Expected only itoa")
    return {"fresh": libraries[0]["fresh"], "wall_seconds": time.perf_counter() - start}


def manifest(root):
    return {p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob("*") if p.is_file()}


if __name__ == "__main__":
    out = Path(sys.argv[1])
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    first, second = work / "cold-target", work / "warm-target"
    if first.exists() or second.exists():
        raise RuntimeError("Expected two unused targets")
    cold = run(first, "cold")
    frozen = manifest(first)
    shutil.copytree(first, second)
    if manifest(second) != frozen or any((first / f).samefile(second / f) for f in frozen):
        raise RuntimeError("Copy not isolated")
    warm = run(second, "warm")
    library = next(second.rglob("*.rlib"))
    library.write_bytes(b"deliberately damaged private test copy")
    rejected = manifest(second) != frozen and manifest(first) == frozen
    if not rejected or cold["fresh"]:
        raise RuntimeError("Invalid control")
    # Invalidate this disposable copy so no consumer can use it as a seed.
    report = {"cold": cold, "warm": warm, "source": os.environ["MODULE_ENGINE_QUEUE_SOURCE"],
              "command": COMMAND, "hashes": frozen, "tamper_detected": rejected,
              "rustc": subprocess.check_output(["rustc", "-vV"], text=True)}
    (out / "reuse.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({"cold": cold, "warm": warm, "tamper_detected": rejected}))
