"""Serial Windows queue routes for one full-resolution game and its opt-in viewer."""
import argparse
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE.parent))
from async_game.verify import TARGET, digest, isolated, packages, require, reserve, write

NAMES = {"Game.exe": "NativeSceneGame.exe", "Editor.exe": "module-engine-editor.exe"}


def versions():
    return {
        "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "source_digest": os.environ["MODULE_ENGINE_QUEUE_SOURCE"],
        "target_triple": TARGET,
    }


def load(path):
    return json.loads(path.read_bytes())


def profile(env, directory):
    result = {k: v for k, v in env.items() if k not in (
        "MODULE_ENGINE_RESOURCE_ROOT", "MODULE_ENGINE_PROJECT", "MODULE_ENGINE_PACKAGE_ROOT")}
    for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"):
        (directory / key).mkdir(parents=True)
        result[key] = str(directory / key)
    return result


def copy_file(source, target, expected):
    require(source.is_file() and not target.exists(), "Missing file or occupied destination")
    require(source.resolve() == source and digest(source) == expected, "Source file provenance")
    with source.open("rb") as inp, target.open("xb") as out:
        shutil.copyfileobj(inp, out)
    require(digest(target) == expected, "File copy mismatch")


def inventory(boundary):
    """Use only observed local entries as copy paths, never names supplied by an index."""
    require(boundary.is_dir() and boundary.resolve() == boundary, "Invalid fixture root")
    files = {}
    pending = [boundary]
    while pending:
        directory = pending.pop()
        for child in directory.iterdir():
            info = child.lstat()
            require(not stat.S_ISLNK(info.st_mode) and not (
                getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
            ), "Linked fixture entry")
            if stat.S_ISDIR(info.st_mode):
                pending.append(child)
            else:
                require(stat.S_ISREG(info.st_mode), "Non-file fixture entry")
                files[child.relative_to(boundary).as_posix()] = digest(child)
    return files


def copy_fixture(prior, destination, log_sha256, project_sha256):
    # A new G1 project allocates fresh asset IDs. Preserve the exact authoring
    # operation (including its sidecar, scenes and assets) across both routes.
    protocol = prior / "protocol.json"
    log = prior.parents[1] / "log.txt"
    marker = fixture_seal(protocol)
    require(digest(log) == log_sha256 and marker in log.read_bytes().splitlines(),
            "Unsealed fixture inventory")
    reference = load(protocol)
    source = prior / "fixture"
    entries = inventory(source)
    require(reference["stage"] == "contracts" and entries == reference["stimulus"]
            and entries.get("project.json") == project_sha256, "Changed preflight fixture")
    require(destination.parent.resolve() == destination.parent, "Invalid fixture destination")
    destination.mkdir()
    for name, expected in entries.items():
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        copy_file(source / name, target, expected)
    require(inventory(destination) == entries == inventory(source), "Fixture copy mismatch")
    require(fixture_seal(protocol) == marker, "Changed fixture inventory")
    return digest(protocol)


def fixture_seal(protocol):
    return ("native-scene fixture SHA256 " + digest(protocol)).encode("ascii")


def compile_pair(work, target, directory, receipt, run):
    # Only the probe lives outside the root workspace. Resolve its path dependencies
    # back to this immutable queue snapshot. Do not add a lockfile to the checkout.
    # Preserve Rust's source-relative #[path] for the common viewer. Its bytes
    # and the bytes compiled by Editor must be identical.
    staging = work / "probe"
    game = staging / "scripts/rust_prototypes/native_scene/game"
    game.mkdir(parents=True)
    common = "crates/native-ui/src/native_scene_viewer.rs"
    (staging / common).parent.mkdir(parents=True)
    shutil.copyfile(ROOT / common, staging / common)
    require(digest(ROOT / common) == digest(staging / common), "Shared viewer differs")
    manifest = game / "Cargo.toml"
    source = HERE / "game"
    for src in source.rglob("*.rs"):
        dst = game / src.relative_to(source)
        dst.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(src, dst)
    original = (source / "Cargo.toml").read_text(encoding="utf8")
    manifest.write_text(original.replace("../../../../crates/", ROOT.as_posix() + "/crates/"),
                        encoding="utf8")
    lock = game / "Cargo.lock"
    shutil.copyfile(ROOT / "Cargo.lock", lock)
    spec = ["--manifest-path", manifest]
    run(["cargo", "metadata", "--offline", "--format-version", "1", *spec], "resolve")
    additions = packages(lock) - packages(ROOT / "Cargo.lock")
    require(additions == {("module-engine-native-scene-prototype", "0.0.0", None, None)},
            f"Unexpected new packages {additions}")
    receipt["probe_lock_sha256"] = digest(lock)
    shutil.copyfile(lock, directory / "Cargo.lock")
    flags = ["--release", "--offline", "--locked", "--target", TARGET]
    run(["cargo", "test", *flags, *spec, "--", "--test-threads=1"],
        "game-tests", timeout=7200)
    tests = (directory / "game-tests.log").read_text(errors="replace")
    require("native_scene_final_boundary ... ok" in tests and
            "native_scene_final_boundary_multiple_and_controls ... ok" in tests,
            "Missing final-step admission controls")
    run(["cargo", "build", *flags, *spec], "game-build", timeout=7200)
    run(["cargo", "test", *flags, "-p", "module-engine-native-ui",
         "opaque_upload_checks_capacity_packing_and_alpha_before_accepting_frame",
         "--", "--test-threads=1"], "texture-test", timeout=7200)
    require("1 passed; 0 failed" in (directory / "texture-test.log").read_text(errors="replace"),
            "Missing or failed opaque upload regression")
    run(["cargo", "build", *flags, "-p", "module-engine-editor", "--features", "verification"],
        "editor-build", timeout=7200)
    run(["cargo", "test", *flags, "-p", "module-engine-editor", "--bin", "module-engine-editor",
         "--features", "verification", "native_scene_editor::transport::tests::",
         "--", "--test-threads=1"], "editor-transport", timeout=7200)
    tests = (directory / "editor-transport.log").read_text(errors="replace")
    require("interleaved_frames_and_command_replies_preserve_identity_and_completion ... ok" in tests
            and "command_replies_reject_substituted_identity_sequence_and_results ... ok" in tests,
            "Missing command stream controls")
    for name, binary in NAMES.items():
        src = target / TARGET / "release" / binary
        receipt["files"][name] = digest(src)
        copy_file(src, directory / name, receipt["files"][name])


def reuse_pair(work, directory, receipt):
    # The desktop slot is for the actual run. Only use our own previously
    # successful preflight from exactly this revision and immutable source digest.
    base = directory.parents[2]
    candidates = [p for p in base.iterdir() if p.name.isdecimal() and int(p.name) < int(work.name)]
    for job in sorted(candidates, key=lambda p: int(p.name), reverse=True):
        path = job / "artifacts/native-scene/build.json"
        if not (path.is_file() and (job / "report.json").is_file()):
            continue
        build = load(path)
        if build.get("stage") != "contracts" or build.get("head") != receipt["head"]:
            continue
        r = load(job / "report.json")
        if r.get("status") != "passed":
            continue
        require(job == job.resolve() and job.parent == work.parent.parent / "results",
                "Unexpected source job path")
        check = load(job / "request.json")
        cleanup = r["storage"]["cleanup"]
        require(r["id"] == check["id"] == int(job.name)
                and r["token"] == check["token"]
                and r["author"] == check["author"] == "native-scene"
                and r["check"] == check["check"] == "native-scene-contracts"
                and r["commit"] == check["commit"] == receipt["head"]
                and r["source_digest_before"] == r["source_digest_after"]
                == receipt["source_digest"] == build["source_digest"]
                and build["passed"] and cleanup["state"] == "retired",
                "Preflight did not match the requested input")
        proof = job / "retained-builds.json"
        require(digest(proof) == cleanup["manifest_sha256"], "Unsealed preflight")
        retained = load(proof)
        require(retained["token"] == r["token"] and retained["commit"] == r["commit"]
                and retained["id"] == r["id"], "Unrelated build receipt")
        for name, binary in NAMES.items():
            key = Path(r["snapshot"]) / "target" / TARGET / "release" / binary
            expected = retained["retained"][str(key)]
            require(build["files"][name] == expected, "Different preflight executable")
            copy_file(path.parent / name, directory / name, expected)
            receipt["files"][name] = expected
        seal = copy_fixture(path.parent, directory / "fixture", retained["proof"]["log.txt"],
                            build["fixture_sha256"])
        receipt["preflight"] = dict(id=r["id"], protocol_sha256=seal, build_sha256=digest(path),
                                    manifest_sha256=digest(proof))
        return
    raise ValueError("Run native-scene-contracts at this SHA first")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=("contracts", "window"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    require(os.name == "nt" and __debug__, "Requires Windows and enabled assertions")
    work = isolated(Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]))
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve()
    tmp = isolated(Path(os.environ["TEMP"]))
    directory = args.directory.resolve()
    require(tmp == work / "tmp" and work.parent.name == "work" and work.name.isdecimal()
            and target == ROOT / "target" and target.drive.upper() == "E:"
            and directory == work.parent.parent / "results" / work.name / "artifacts/native-scene",
            "Expected private queue paths on E")
    directory.mkdir()
    env = dict(os.environ, TEMP=str(tmp), TMP=str(tmp), TMPDIR=str(tmp),
               CARGO_INCREMENTAL="0", CARGO_NET_OFFLINE="true", PYTHONDONTWRITEBYTECODE="1")
    receipt = dict(versions(), stage=args.stage, work=str(work), target=str(target),
                   initial_free=reserve(work, 32 if args.stage == "contracts" else 6),
                   commands=[], files={}, passed=False)
    write(directory / "inputs.json", receipt)

    def run(cmd, label, timeout=240, environment=None):
        print(label, flush=True)
        reserve(work, 4)
        args = list(map(str, cmd))
        receipt["commands"].append(args)
        with (directory / f"{label}.log").open("xb") as f:
            subprocess.run(args, env=environment or env, cwd=ROOT, stdout=f,
                           stderr=subprocess.STDOUT, timeout=timeout, check=True)

    try:
        project = directory / "fixture/project.json"
        if args.stage == "contracts":
            receipt["cargo"] = subprocess.check_output(["cargo", "--version"], text=True).strip()
            receipt["rustc"] = subprocess.check_output(["rustc", "-vV"], text=True).strip()
            compile_pair(work, target, directory, receipt, run)
            run([directory / "Editor.exe", "--new-g1", project], "new-g1",
                environment=profile(env, work / "author"))
        else:
            reuse_pair(work, directory, receipt)
        require(load(project)["engine_profile"]["identity"]["id"] == "module-engine.g1",
                "Editor did not create a G1 project")
        receipt["fixture_sha256"] = digest(project)
        if args.stage == "window":
            prior = directory.parents[2] / str(receipt["preflight"]["id"]) / "artifacts/native-scene"
            require(load(prior / "build.json")["fixture_sha256"] == receipt["fixture_sha256"],
                    "Window fixture differs from preflight")
        run([sys.executable, "-B", HERE / "trial.py", args.stage, directory],
            "scene", timeout=3600)
        require(all(digest(directory / name) == sha for name, sha in receipt["files"].items()),
                "Executable changed during trial")
        if args.stage == "contracts":
            print(fixture_seal(directory / "protocol.json").decode("ascii"), flush=True)
        receipt["passed"] = True
    finally:
        receipt["final_free"] = shutil.disk_usage(work).free
        write(directory / "build.json", receipt)


if __name__ == "__main__":
    main()
