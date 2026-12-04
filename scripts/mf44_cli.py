"""Build and run the real Editor creation CLI in three isolated feature sets."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

from verify import digest, select_artifact, source_snapshot


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def build(directory, meta, host, features, default):
    package, = (p for p in meta["packages"] if p["name"] == "module-engine-editor")
    selector = {"package_id": package["id"], "manifest": Path(package["manifest_path"]).resolve(),
                "name": package["name"], "kind": "bin", "test": False}
    argv = ["cargo", "build", "--offline", "--locked", "--target", host, "-p", package["name"],
            "--bin", package["name"], "--features", features, "--config", "profile.dev.debug=0",
            "--message-format=json-render-diagnostics"]
    if not default:
        argv.append("--no-default-features")
    print(" ".join(argv), flush=True)
    log = directory / "cargo.jsonl"
    with log.open("wb") as output:
        result = subprocess.run(argv, stdout=output)
    result.check_returncode()
    exe = select_artifact(log, selector, meta["target_directory"], host, result.returncode)
    saved = directory / exe.name
    shutil.copy2(exe, saved)
    require(digest(saved) == digest(exe), "Retained Editor bytes differ")
    return saved, argv


def files(root):
    return {p.relative_to(root).as_posix(): digest(p) for p in root.rglob("*") if p.is_file()}


def exercise(output, exe, templates):
    rows = []

    def run(label, *args, reject=None, binary=exe, cwd=None):
        env = os.environ.copy()
        env.pop("MODULE_ENGINE_PACKAGE_ROOT", None)
        result = subprocess.run([str(binary), *map(str, args)], cwd=cwd, env=env, capture_output=True)
        (output / f"{label}.stdout").write_bytes(result.stdout)
        (output / f"{label}.stderr").write_bytes(result.stderr)
        rows.append({"case": label, "argv": list(map(str, args)), "exit_code": result.returncode})
        if reject is None:
            require(result.returncode == 0, f"{label} failed: {result.stderr.decode(errors='replace')}")
        else:
            require(result.returncode != 0 and reject.encode() in result.stderr,
                    f"{label} lacked expected diagnostic {reject!r}: {result.stderr!r}")
        return result.stdout.decode()

    help_text = run("help", "--help")
    require("--new <template> [project.json]" in help_text, "New CLI missing from help")
    installed = next(line for line in help_text.splitlines() if "Installed templates:" in line)
    require(installed.split(": ", 1)[1].split(", ") == ["empty", *templates], installed)
    profiles = {"empty": "neutral", "two-arenas": "arpg", "puzzle": "puzzle", "g1": "g1"}
    for template in ("empty", *templates):
        path = output / "projects" / template / "project.json"
        run(f"new-{template}", "--new", template, path)
        data = json.loads(path.read_bytes())
        require(data["engine_profile"]["identity"]["id"] == "module-engine." + profiles[template],
                f"Wrong published profile for {template}")
        game = data["game"]
        bindings = game["scene_assets"]
        require(game["entry_scene"] in bindings
                and all((path.parent / binding["path"]).is_file() for binding in bindings.values()),
                f"Missing published scene for {template}")
        before = files(path.parent)
        run(f"existing-{template}", "--new", template, path, reject="already exists")
        require(files(path.parent) == before, f"Duplicate creation modified {template}")
    run("usage", "--new", reject="Usage: --new <template> [project.json]")
    for template in (*[key for key in profiles if key not in ("empty", *templates)], "missing-template"):
        path = output / "unavailable" / template / "project.json"
        run(f"absent-{template}", "--new", template, path, reject=f"Project template '{template}' is not installed")
    for alias, template in (("--new-game", "two-arenas"), ("--new-puzzle", "puzzle"), ("--new-g1", "g1")):
        if template in templates:
            path = output / "legacy" / template / "project.json"
            run(f"legacy-{template}", alias, path)
            data = json.loads(path.read_bytes())
            require(data["engine_profile"]["identity"]["id"] == "module-engine." + profiles[template],
                    f"Legacy {alias} selected a different profile")
        else:
            run(f"legacy-absent-{template}", alias, output / "unavailable" / template / "project.json",
                reject=f"Project template {template} is absent")
    require(not (output / "unavailable").exists(), "Rejected template wrote a destination")
    if not {"two-arenas", "puzzle"} <= set(templates):
        run("unavailable-migration-fixture", "--engine-profile-check",
            output / "missing.json", output / "unavailable", reject="requires the ARPG and Puzzle fixtures")
        require(not (output / "unavailable").exists(), "Missing migration fixture wrote output")
    if not templates:
        full_required = "Creating a template from the CLI requires a checked Full installation"
        isolated = output / "unrelated-cwd"
        isolated.mkdir()
        unanchored = isolated / "project.json"
        run("copied-unanchored", "--new", "empty", unanchored, cwd=isolated, reject=full_required)
        require(not list(isolated.iterdir()), "Rejected copied Editor wrote into the working directory")
        run("explicit-team", "--new", "empty", unanchored, "--profile", "team", reject=full_required)
        require(not list(isolated.iterdir()), "Rejected Team command wrote project files")

        installation = output / "installed-full"
        installation.mkdir()
        manifest_path = Path(".module-engine-package.json")
        manifest = json.loads(manifest_path.read_bytes())
        for relative in manifest["files"]:
            destination = installation / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(relative, destination)
        shutil.copyfile(manifest_path, installation / manifest_path.name)
        installed_exe = installation / exe.name
        shutil.copyfile(exe, installed_exe)
        try:
            run("installed-full", "--new", "empty", binary=installed_exe, cwd=isolated)
            sidecar, = (p for p in isolated.glob("project.json*") if p != unanchored)
            locator = json.loads(sidecar.read_bytes())
            bound_root = Path(locator["package_root"])
            require(bound_root.samefile(installation),
                    f"Project bound to {bound_root} instead of the running installation {installation}")
            rows[-1]["bound_package_root"] = str(bound_root)
        finally:
            require(installation.resolve().parent == output.resolve() and not installation.is_symlink(),
                    "Temporary installation left the owned verification directory")
            shutil.rmtree(installation)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--legacy-profile-proof", action="store_true")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--offline", "--locked", "--no-deps", "--format-version", "1"]))
    host = "x86_64-pc-windows-msvc"
    mode = (("neutral", "verification", False, ()),
            ("puzzle", "verification,puzzle", False, ("puzzle",)),
            ("default", "verification", True, ("two-arenas", "puzzle", "g1")))
    report = {"source": source_snapshot(Path.cwd()), "host": host, "status": "failed", "builds": []}
    try:
        for label, features, default, templates in mode:
            folder = output / label
            folder.mkdir()
            exe, argv = build(folder, meta, host, features, default)
            row = {"variant": label, "executable": exe.name, "sha256": digest(exe), "build": argv}
            report["builds"].append(row)
            row["cases"] = exercise(folder, exe, templates)
            if default and args.legacy_profile_proof:
                proof = output / "legacy-profile"
                stdout = output / "legacy-profile.stdout"
                stderr = output / "legacy-profile.stderr"
                request = [str(exe), "--engine-profile-check", str(Path("game-project.json").resolve()), str(proof)]
                with stdout.open("wb") as out, stderr.open("wb") as err:
                    result = subprocess.run(request, stdout=out, stderr=err)
                report["legacy_profile"] = {"argv": request, "exit_code": result.returncode}
                require(result.returncode == 0, f"Legacy profile proof failed: {stderr.read_text(errors='replace')}")
                value = json.loads((proof / "engine-profile-report.json").read_bytes())
                require(value["functional_checks_passed"], "Legacy profile proof did not pass")
        report["status"] = "passed"
    finally:
        (output / "mf44-cli.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
