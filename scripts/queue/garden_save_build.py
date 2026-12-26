"""Build, but never run, a separate save-cost diagnostic NativeGarden.exe.

Entry point: python -B scripts/queue/garden_save_build.py <job artifacts>/native-garden-save-build
Only a pinned queue job on E may execute the build entry point.
"""
import hashlib
import json
import os
from pathlib import Path, PureWindowsPath
import re
import shutil
import struct
import subprocess
import sys
import time

from garden_save_probe import SOURCE_FILES, no_reparse, prepare

QUEUE = PureWindowsPath("E:/ModuleEngine-queue")
TIMEOUT = 1800
REQUIRED_FREE = 50 * 1024 ** 3
GENERATED = "crates/engine-core/src/garden_save_probe.rs"
MARKER = ".garden-save-disposable.json"
TRIPLE = "x86_64-pc-windows-msvc"
LOCKED = ("Cargo.toml", "Cargo.lock", "examples/native-game/Cargo.toml", "examples/native-game/Cargo.lock")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8-sig"))


def write_new(path, value):
    with Path(path).open("x", encoding="utf-8", newline="\n") as stream:
        json.dump(value, stream, indent=2)
        stream.write("\n")


def locations(work, output):
    """Pure validation, also used by cross-platform lightweight tests."""
    def path(raw):
        raw = str(raw)
        require(not any(p in (".", "..") for p in raw.replace("\\", "/").split("/")), "Path alias rejected")
        p = PureWindowsPath(raw)
        require(p.is_absolute() and p.drive.casefold() == "e:" and not raw.startswith("\\\\"), "Only ordinary absolute E paths")
        return p
    work, output = path(work), path(output)
    require(re.fullmatch(r"[0-9]+", work.name) is not None and work.parent == QUEUE / "work", "Expected numeric queue work directory")
    require(output == QUEUE / "results" / work.name / "artifacts" / "native-garden-save-build", "Output belongs to another job/route")
    return work.name


def snapshot_files(root):
    """Exact regular-file inventory, rejecting links/reparse points."""
    result = {}
    no_reparse(root)
    for path in sorted(Path(root).rglob("*")):
        no_reparse(path)
        if path.is_file():
            result[path.relative_to(root).as_posix()] = digest(path)
        else:
            require(path.is_dir(), "Unexpected source object: " + str(path))
    return result


def patched_inventory(before, patch, marker_hash):
    """Only the five reviewed patches, generated helper and marker may differ."""
    require(set(patch["files"]) == set(SOURCE_FILES), "Unexpected diagnostic patch scope")
    expected = dict(before)
    require(GENERATED not in before and MARKER not in before, "Diagnostic already present in tracked source")
    for name, value in patch["files"].items():
        require(value["before"] == before.get(name) and value["after"] != value["before"], "Patch source proof mismatch: " + name)
        expected[name] = value["after"]
    expected[GENERATED] = patch["helper_sha256"]
    expected[MARKER] = marker_hash
    require(all(expected[name] == before[name] for name in LOCKED), "Diagnostic changed Cargo manifests/lockfiles")
    return expected


def validate_pe(path):
    """A copied x64 Windows PE, without executing its entry point."""
    with Path(path).open("rb") as stream:
        header = stream.read(64)
        require(len(header) == 64 and header[:2] == b"MZ", "Not a Windows executable")
        offset = struct.unpack_from("<I", header, 60)[0]
        require(64 <= offset <= 1024 * 1024, "Invalid PE header offset")
        stream.seek(offset)
        pe = stream.read(26)
    require(len(pe) == 26 and pe[:4] == b"PE\0\0" and struct.unpack_from("<H", pe, 4)[0] == 0x8664
            and struct.unpack_from("<H", pe, 24)[0] == 0x20B, "Expected x64 PE32+ executable")
    return {"machine": "AMD64", "format": "PE32+", "header_offset": offset}


def command(root):
    return ["cargo", "build", "--release", "--offline", "--locked", "--target", TRIPLE,
            "--manifest-path", str(Path(root) / "examples/native-game/Cargo.toml")]


def cargo_configs(root, env):
    """Record both present and absent configuration inputs without changing them."""
    home = Path(env.get("CARGO_HOME", Path.home() / ".cargo"))
    candidates = [directory / ".cargo" / name for directory in (root, *root.parents)
                  for name in ("config", "config.toml")]
    candidates += [home / name for name in ("config", "config.toml")]
    result = {}
    for path in candidates:
        no_reparse(path)
        result[str(path)] = digest(path) if path.is_file() else None
    return result


def main(output):
    started = time.monotonic()
    deadline = started + TIMEOUT
    env = dict(os.environ)
    source = Path.cwd().absolute()
    raw_work = env.get("MODULE_ENGINE_QUEUE_WORK", "")
    job = locations(raw_work, output)
    work, output = Path(raw_work).absolute(), Path(output).absolute()
    for path in (source, work, output):
        no_reparse(path)
    queue = Path(str(QUEUE))
    require(source.resolve().drive.upper() == "E:" and source.resolve().is_relative_to(queue / "snapshots"), "Expected queue-owned immutable source snapshot")
    require(work.is_dir() and output.parent.is_dir() and not output.exists(), "Never overwrite output or create shared roots")
    require(bool(re.fullmatch(r"[0-9a-f]{64}", env.get("MODULE_ENGINE_QUEUE_SOURCE", ""))), "Pinned queue source digest required")
    result = queue / "results" / job
    for path in (result / "source.json", result / "request.json"):
        no_reparse(path)
    source_proof = read(result / "source.json")
    require(source_proof["source_digest"] == env["MODULE_ENGINE_QUEUE_SOURCE"], "Queue source digest mismatch")
    for key in ("TEMP", "TMP", "TMPDIR"):
        p = Path(env.get(key, ""))
        no_reparse(p)
        require(p.is_absolute() and p.resolve().is_relative_to(work) and p.is_dir(), "Unowned queue temporary directory: " + key)

    def remaining():
        seconds = int(deadline - time.monotonic())
        require(seconds > 0, "Diagnostic build exceeded its 1800-second budget")
        return min(TIMEOUT, seconds)

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=source, env=env, text=True, timeout=remaining()).strip()

    head, tree = git("rev-parse", "HEAD"), git("rev-parse", "HEAD^{tree}")
    require(source_proof["head"] == head and read(result / "request.json")["commit"] == head,
            "The job request, snapshot and source proof differ")
    require(not git("status", "--porcelain=v1", "--untracked-files=all"), "Queue source is not clean")
    free_before = shutil.disk_usage(work).free
    require(free_before >= REQUIRED_FREE, f"Need 50 GiB on E: available={free_before}")
    private = {name: work / name for name in ("s", "target", "garden-save-temp")}
    require(all(not p.exists() for p in private.values()), "Private build path already exists")
    owner_path = work / ".garden-save-build-owner.json"
    require(not owner_path.exists(), "This job already owns a diagnostic build")
    output.mkdir()
    write_new(owner_path, {"job_id": job, "commit": head, "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"], "output": str(output)})
    # Import the existing proven raw-Git path only inside the queue entry point.
    from native_garden import raw_reference, compiler_delivery
    from verified_editor import build_settings
    delivery = compiler_delivery(env)
    root, receipt = raw_reference(source, work, output, env, revision=head, directory="s")
    require(receipt["commit"] == head and receipt["tree"] == tree and not (root / ".git").exists(), "Wrong raw source identity")
    before = receipt["files_sha256"]
    require(snapshot_files(root) == before, "Raw tree differs from the verified Git blobs")
    for name in ("scripts/queue/garden_save_probe.py", "scripts/queue/garden_save_probe/probe.rs", "scripts/queue/garden_save_build.py"):
        require(digest(source / name) == before[name], "Diagnostic tooling differs from pinned Git source")
    marker = root / MARKER
    write_new(marker, {"root": str(root.resolve()), "diagnostic_only": True,
                       "source_sha256": {n: before[n] for n in SOURCE_FILES}, "commit": head, "job_id": job})
    patch_path = output / "diagnostic-patch.json"
    patch = prepare(root, patch_path)
    expected = patched_inventory(before, patch, digest(marker))
    require(snapshot_files(root) == expected, "Unexpected changes while preparing diagnostic source")
    target, temp = private["target"], private["garden-save-temp"]
    temp.mkdir()
    build_env = dict(env, CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0", CARGO_NET_OFFLINE="true",
                     TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    # Match the normal NativeGarden build: this is not an Editor/export invocation.
    build_env.pop("MODULE_ENGINE_RESOURCE_ROOT", None)
    for path in (root, target, temp):
        no_reparse(path)
    configs = cargo_configs(root, build_env)
    settings = build_settings(build_env)
    versions = {tool: subprocess.check_output([tool, "-vV"], cwd=root, env=build_env, text=True, timeout=remaining())
                for tool in ("cargo", "rustc")}
    require(shutil.disk_usage(work).free >= REQUIRED_FREE, "Need 50 GiB free on E immediately before Cargo")
    argv = command(root)
    write_new(output / "inputs.json", {"commit": head, "tree": tree, "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"],
              "job_id": job, "route_sha256": digest(Path(__file__)), "command": argv,
              "timeout_seconds": TIMEOUT, "free_before_bytes": free_before,
              "source": str(root), "target": str(target), "temp": str(temp), "compiler_delivery": delivery,
              "cargo_configs": configs, "build_settings_sha256": settings,
              "scope": "Build only; no content export, executable run, window or timing experiment"})
    with (output / "game-build.log").open("xb") as log:
        subprocess.run(argv, cwd=root, env=build_env, stdout=log, stderr=subprocess.STDOUT,
                       check=True, timeout=remaining())
    built = target / TRIPLE / "release/NativeGarden.exe"
    no_reparse(built)
    require(built.resolve(strict=True).is_relative_to(target.resolve(strict=True)), "Built executable escaped private target")
    pe = validate_pe(built)
    built_hash = digest(built)
    game = output / "NativeGarden.exe"
    with built.open("rb") as original, game.open("xb") as copied:
        shutil.copyfileobj(original, copied)
    require(digest(built) == digest(game) == built_hash, "Diagnostic executable changed while copying")
    require(snapshot_files(root) == expected, "Build modified diagnostic source or fixed dependencies")
    require(compiler_delivery(build_env) == delivery and cargo_configs(root, build_env) == configs
            and build_settings(build_env) == settings and not git("status", "--porcelain=v1", "--untracked-files=all")
            and git("rev-parse", "HEAD") == head, "Compiler delivery or original queue snapshot changed")
    remaining()
    final_source = output / "source-final.json"
    write_new(final_source, {"files_sha256": expected, "unchanged_git_files": sorted(set(before) - set(SOURCE_FILES)),
                            "modified_git_files": list(SOURCE_FILES), "added_files": [GENERATED, MARKER]})
    summary = {"schema": 1, "status": "built", "scope": "diagnostic-only; not executed",
               "commit": head, "tree": tree, "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"],
               "job_id": job, "output": str(output), "work": str(work),
               "source_receipt": {"path": "reference-source.json", "sha256": digest(output / "reference-source.json")},
               "patch_receipt": {"path": patch_path.name, "sha256": digest(patch_path)},
               "source_files_sha256": {"path": final_source.name, "sha256": digest(final_source), "count": len(expected)},
               "unchanged_git_files": len(set(before) - set(SOURCE_FILES)), "added_files": [GENERATED, MARKER],
               "locked_inputs": {name: expected[name] for name in LOCKED},
               "compiler": {**versions, "target": TRIPLE, "dxc_delivery": delivery,
                            "cargo_configs": configs, "build_settings_sha256": settings},
               "command": argv, "timeout_seconds": TIMEOUT, "duration_seconds": time.monotonic() - started,
               "native_game": {"path": str(game), "sha256": built_hash, "built_path": str(built), "pe": pe},
               "gate": {"raw_git_verified": True, "patch_scope_verified": True, "locks_unchanged": True,
                        "exe_copy_verified": True, "no_execution": True},
               "storage": {"before_free_bytes": free_before, "after_free_bytes": shutil.disk_usage(work).free,
                           "preserve": [str(root), str(target), str(temp), str(output)], "target": str(target),
                           "temp": str(temp), "source": str(root), "cleanup": "not requested; preserve for diagnostic validation"}}
    write_new(output / "summary.json", summary)
    return summary


if __name__ == "__main__":
    require(len(sys.argv) == 2, "Expected exactly one output directory argument")
    main(sys.argv[1])
