"""Build a sealed Crate Garden control and a relocated native game, without a window."""

import hashlib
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


REFERENCE = "1abd3d2f79150d76431030c8eed85aa5eaf85830"
SERVICE_FILES = {"Player.exe", "README.txt", "LICENSE-MIT", "LICENSE-APACHE",
                 "THIRD-PARTY-LICENSES.txt"}


def raw_reference(source, work, output, env, *, revision=REFERENCE, directory='r'):
    """Materialize raw blobs, without archive attributes, EOL filters or .git."""
    require(directory in ('r', 'i', 's') and work.resolve().drive.upper() == 'E:', 'Invalid scratch path')
    actual = subprocess.check_output(["git", "rev-parse", revision + "^{commit}"],
                                     cwd=source, text=True).strip()
    require(actual == revision, "Reference object is not the approved commit")
    tree = subprocess.check_output(["git", "rev-parse", revision + "^{tree}"],
                                   cwd=source, text=True).strip()
    fmt = subprocess.check_output(["git", "rev-parse", "--show-object-format"],
                                  cwd=source, text=True).strip()
    require(fmt in ("sha1", "sha256"), "Unknown Git object format")
    raw = subprocess.check_output(["git", "ls-tree", "-rz", "--full-tree", revision], cwd=source)
    expected = {}
    aliases = set()
    for entry in raw.split(b"\0"):
        if not entry:
            continue
        info, name = entry.split(b"\t", 1)
        mode, kind, oid = info.decode("ascii").split()
        name = name.decode("utf-8")
        parts = name.split("/")
        require(kind == "blob" and mode in ("100644", "100755")
                and not any(part in ("", ".", "..") or ":" in part or "\\" in part
                            for part in parts) and not Path(name).is_absolute()
                and name.casefold() not in aliases, "Unsupported or unsafe reference entry: " + name)
        aliases.add(name.casefold())
        expected[name] = oid
    root = work / directory
    require(not root.exists(), "Never overwrite a reference snapshot")
    root.mkdir()
    proof = {}
    command = ["git", "cat-file", "--batch"]
    with (output / "reference-cat-file.log").open("wb") as log:
        process = subprocess.Popen(command, cwd=source, env=env,
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log)
        try:
            for name, oid in expected.items():
                process.stdin.write((oid + "\n").encode("ascii"))
                process.stdin.flush()
                header = process.stdout.readline().decode("ascii").strip().split()
                require(len(header) == 3 and header[:2] == [oid, "blob"],
                        "Unexpected cat-file object: " + name)
                size = int(header[2])
                require(size >= 0, "Negative Git blob size")
                git_hash = hashlib.new(fmt, b"blob " + str(size).encode() + b"\0")
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                remaining = size
                with path.open("xb") as stream:
                    while remaining:
                        block = process.stdout.read(min(remaining, 1024 * 1024))
                        require(bool(block), "Truncated raw Git blob: " + name)
                        stream.write(block)
                        git_hash.update(block)
                        remaining -= len(block)
                require(process.stdout.read(1) == b"\n" and git_hash.hexdigest() == oid,
                        "Raw Git blob proof differs: " + name)
                proof[name] = digest(path)
            process.stdin.close()
            require(process.stdout.read(1) == b"" and process.wait(timeout=180) == 0,
                    "cat-file failed or returned unexpected trailing data")
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()
            process.stdout.close()
            if not process.stdin.closed:
                process.stdin.close()
    # The queue provides Windows DXC separately via MODULE_ENGINE_DXC. Validate
    # all ten declarations against both source manifests, but do not fabricate
    # absent SDK files or place a private compiler into the raw Git tree.
    external = json.loads((root / "scripts/full-external-files.json").read_bytes())
    current_external = json.loads((source / "scripts/full-external-files.json").read_bytes())
    pins = json.loads((root / ".module-engine-package.json").read_bytes())
    current_pins = json.loads((source / ".module-engine-package.json").read_bytes())
    require(len(external) == 10 and external == current_external,
            "R/A external delivery declarations differ")
    external_proof = {}
    for name, declaration in external.items():
        wanted = declaration["sha256"]
        require(pins["backend_files"].get(name) == wanted
                and current_pins["backend_files"].get(name) == wanted,
                "R/A external pin differs: " + name)
        external_proof[name] = wanted
    receipt = {"commit": revision, "tree": tree, "method": "ls-tree + cat-file --batch",
               "command": command, "git_object_format": fmt, "git_blobs": expected,
               "files_sha256": proof, "external_declarations": external_proof,
               "gitattributes_sha256": proof[".gitattributes"], "root": str(root)}
    write(output / "reference-source.json", receipt)
    return root, receipt



def compiler_delivery(env):
    raw = env.get("MODULE_ENGINE_DXC")
    require(raw is not None and Path(raw).is_absolute(), "Pinned MODULE_ENGINE_DXC required")
    compiler = Path(raw).resolve(strict=True)
    require(compiler.drive.upper() == "E:" and compiler.name.lower() == "dxc.exe",
            "Expected the queue's pinned Windows DXC on E:")
    files = {name: digest(compiler.parent / name)
             for name in ("dxc.exe", "dxcompiler.dll", "dxil.dll")}
    return {"MODULE_ENGINE_DXC": raw, "resolved": str(compiler), "files_sha256": files}

def player_origin(root, package, tools):
    """Bind the exported binary to this backend's immutable build snapshot."""
    sha = digest(package / "Player.exe")
    build = root / ".work/player-build"
    exe = build / "audio-g1-persistence-ui-vulkan" / sha / "Player.exe"
    require(exe.resolve(strict=True).is_relative_to(root.resolve(strict=True))
            and digest(exe) == sha, "Player was not built by the expected backend")
    log = build / "audio-g1-persistence-ui-vulkan.log"
    copy = tools / "player-build.log"
    shutil.copy2(log, copy)
    require(digest(log) == digest(copy), "Player build log changed")
    return {"backend": str(root), "immutable": str(exe), "sha256": sha,
            "log": str(copy), "log_sha256": digest(copy)}


def reference_fixture(source, root, project, original, output, binding):
    # --export-game consults the project sidecar even with an explicit
    # MODULE_ENGINE_RESOURCE_ROOT. Reuse only R's new, unmodified Full binding.
    name = project.name + ".module-engine-project.json"
    a = json.loads((project.parent / name).read_bytes())
    r = json.loads((binding.parent / name).read_bytes())
    require(a["profile"] == "full" and not source.samefile(root)
            and Path(a["package_root"]).samefile(source)
            and Path(r["package_root"]).samefile(root)
            and a == dict(r, package_root=a["package_root"]), "R/A Full bindings differ beyond root or alias")
    copy = output / "reference-fixture" / project.name
    shutil.copytree(project.parent, copy.parent)
    require(inventory(copy.parent) == original, "Reference copy changed the fixture")
    shutil.copy2(binding.parent / name, copy.parent / name)
    expected = dict(original, **{name: digest(binding.parent / name)})
    require(inventory(copy.parent) == expected, "Only the Full locator may differ")
    return copy, expected


def reference_package(source, work, output, project, original, package, env, reserve, delivery,
                      *, instrument=False):
    reserve(80)
    label = "i" if instrument else "r"
    root, receipt = raw_reference(source, work, output, env, directory=label)
    expected_source = dict(receipt["files_sha256"])
    if instrument:
        # A distinct fresh snapshot of main, built by its own regular exporter.
        # Keep the immutable Git receipt next to the exact two-file delta.
        from garden_reference_control import prepare
        marker = root / ".garden-reference-disposable.json"
        write(marker, dict(root=str(root.resolve()), diagnostic_only=True, commit=REFERENCE))
        prepare(root, source, output / "gate-changes.json")
        manifest = root / ".module-engine-package.json"
        pins = json.loads(manifest.read_bytes())
        ui, control = "crates/player/src/ui.rs", "crates/player/src/stand_control.rs"
        require(pins["files"][ui] == expected_source[ui] and control not in pins["files"],
                "Unexpected R source inventory")
        for name in (ui, control):
            pins["files"][name] = expected_source[name] = digest(root / name)
        pins["files"] = dict(sorted(pins["files"].items()))
        owners = [paths for paths in pins["module_sources"].values() if ui in paths]
        require(owners and all(control not in paths for paths in pins["module_sources"].values()),
                "Unexpected R module source lists")
        for paths in owners:
            paths.insert(paths.index(ui), control)
        write(manifest, pins)
        expected_source[manifest.name] = digest(manifest)
        write(output / "instrumented-pins.json", {n: expected_source[n] for n in (ui, control, manifest.name)})
    require(compiler_delivery(env) == delivery, "DXC changed since A export")
    target, temp = work / (label + "-target"), work / (label + "-temp")
    temp.mkdir()
    require(all(path.resolve().drive.upper() == "E:" and path.resolve().is_relative_to(work)
                for path in (root, target, temp, root / ".work/player-native-target")),
            "Reference source, targets or temporary storage escaped the job on E:")
    reference_env = dict(env, CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0",
                         MODULE_ENGINE_RESOURCE_ROOT=str(root),
                         TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp))
    tools = output / "reference-tools"
    tools.mkdir()
    command = ["cargo", "build", "--release", "--offline", "--locked", "--target", TRIPLE,
               "-p", "module-engine-editor"]
    run(command, root, reference_env, tools / "build.log", 5400)
    built = target / TRIPLE / "release/module-engine-editor.exe"
    editor = tools / "Editor.exe"
    shutil.copy2(built, editor)
    require(digest(built) == digest(editor), "Reference Editor changed while copying")
    reference = output / "reference"
    reserve(40)
    a_build = player_origin(source, package, output / "tools")
    binding = tools / "binding/project.json"
    create = [editor, "--new", "g1", binding]
    run(create, root, reference_env, tools / "create.log", 240)
    copy, expected = reference_fixture(source, root, project, original, output, binding)
    export = [editor, "--export-game", copy, reference]
    run(export, root, reference_env, tools / "export.log", 5400)
    require(inventory(project.parent) == original and inventory(copy.parent) == expected,
            "Reference export modified a project")
    r_build = player_origin(root, reference, tools)
    require(a_build["sha256"] != r_build["sha256"]
            and digest(Path(a_build["immutable"])) == a_build["sha256"]
            and digest(source / ".work/player-build/audio-g1-persistence-ui-vulkan.log") == a_build["log_sha256"],
            "Reference reused or overwrote A's native build")
    require(compiler_delivery(reference_env) == delivery, "R/A DXC delivery changed")
    a, r = verified_manifest(package), verified_manifest(reference)
    require(sorted(r["native_features"]) == sorted(a["native_features"])
            and r["project"] == a["project"], "R/A native features or project locator differ")
    files_a, files_r = inventory(package), inventory(reference)
    write(output / "reference-comparison.json", {
        "R": files_r, "A": files_a, "R_seal": r, "A_seal": a,
        "excluded_from_byte_comparison": sorted(SERVICE_FILES | {"player.json"}),
        "rule": "All other files, including SPIR-V, require exact byte equality; metadata except files also exact",
    })
    require(files_a.keys() == files_r.keys(), "R/A exported file inventories differ")
    # Shader artifacts, project/settings, assets and every unnamed file must be
    # byte-identical. Different SPIR-V is a blocker, not an automatic exclusion.
    exceptions = SERVICE_FILES | {"player.json"}
    mismatches = {name: {"R": files_r[name], "A": files_a[name]}
                  for name in files_a if name not in exceptions and files_r[name] != files_a[name]}
    require(not mismatches, "R/A input differs outside named service files: " + str(mismatches))
    meta_r = {k: v for k, v in r.items() if k != "files"}
    meta_a = {k: v for k, v in a.items() if k != "files"}
    require(meta_r == meta_a, "R/A seal metadata differs")
    # Source proof is checked again after both compiler/exporter operations.
    for name, wanted in expected_source.items():
        require(digest(root / name) == wanted, "Reference source changed during preparation: " + name)
    record = {"basis": "R*" if instrument else "R", "original_commit": REFERENCE, "original_tree": receipt["tree"], "source_receipt": "reference-source.json", "dxc_delivery": delivery,
              "editor": {"path": str(editor), "sha256": digest(editor)},
              "player": {"path": str(reference / "Player.exe"), "sha256": digest(reference / "Player.exe")},
              "seal_sha256": digest(reference / "player.json"), "seal": r,
              "fixture_sha256": original, "reference_fixture_sha256": expected,
              "origins": {"R": r_build, "A": a_build}, "R": files_r, "A": files_a,
              "identical_inputs": sorted(set(files_a) - exceptions),
              "comparison_exclusions": {name: {"R": files_r[name], "A": files_a[name],
                  "reason": "Executable/source notices, or their manifest container; never a game input"}
                  for name in sorted(exceptions) if name in files_a},
              "commands": [[str(x) for x in cmd] for cmd in (command, create, export)],
              "environment": {k: reference_env[k] for k in ("CARGO_TARGET_DIR", "CARGO_INCREMENTAL", "TEMP", "TMP", "TMPDIR", "MODULE_ENGINE_RESOURCE_ROOT")},
              "rustc": subprocess.check_output(["rustc", "-vV"], env=reference_env, text=True),
              "cargo": subprocess.check_output(["cargo", "-vV"], env=reference_env, text=True),
              "lock_sha256": digest(root / "Cargo.lock"), "root_cargo_sha256": digest(root / "Cargo.toml"),
              "volumes": {"source": root.drive, "target": target.drive, "temp": temp.drive,
                          "nested_player_target": str(root / ".work/player-native-target")},
              "preserve": [str(root), str(target), str(temp), str(reference), str(tools)],
              "window_tested": False}
    if instrument:
        record["instrumentation"] = {name: digest(output / name)
                                     for name in ("gate-changes.json", "instrumented-pins.json")}
    else:
        record.update(commit=REFERENCE, tree=receipt["tree"])
    write(output / "reference.json", record)
    return record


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

    available = reserve(156)
    output.mkdir()
    target = work / "target"
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0",
               MODULE_ENGINE_RESOURCE_ROOT=str(source))
    for key in ("TEMP", "TMP", "TMPDIR"):
        require(Path(env[key]).resolve().is_relative_to(work), "Unexpected temporary directory")
    delivery = compiler_delivery(env)
    example = source / "examples/native-game"
    write(output / "inputs.json", {
        "commit": git("rev-parse", "HEAD"), "tree": git("rev-parse", "HEAD^{tree}"),
        "source_digest": env["MODULE_ENGINE_QUEUE_SOURCE"], "available": available,
        "dxc_delivery": delivery,
        "target": str(target), "player_target": str(source / ".work/player-native-target"),
        "triple": TRIPLE, "replay_sha256": digest(example / "first-seed.json"),
        "lock_sha256": digest(example / "Cargo.lock"), "route_sha256": digest(Path(__file__)),
        "scope": "One created project, R/A exports, shared A/B content, relocated validation and negative control. No window or timings.",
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
    require(compiler_delivery(env) == delivery, "A DXC delivery changed")
    manifest = verified_manifest(package)
    require(sorted(manifest["native_features"]) == ["audio", "g1", "persistence", "ui", "vulkan"]
            and "Player.exe" in manifest["files"], "Expected the stock G1 Player and feature set")
    before = inventory(package)
    require(manifest["project"] == "project.json", "Unexpected project filename")

    reference = reference_package(source, work, output, project, original, package, env, reserve, delivery)
    extra = output / "instrumented"
    (extra / "tools").mkdir(parents=True)
    controlled = reference_package(source, work, extra, project, original, package, env, reserve,
                                   delivery, instrument=True)
    require(controlled["player"]["sha256"] != reference["player"]["sha256"]
            and inventory(output / "reference") == reference["R"]
            and controlled["root_cargo_sha256"] == reference["root_cargo_sha256"]
            and controlled["lock_sha256"] == reference["lock_sha256"],
            "R/R* source identity or original Player changed")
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
        "reference": reference, "instrumented": controlled, "fixture": original, "content": before, "tamper": {"error": expected, "sha256": digest(damaged)},
        "free_at_end": reserve(0), "window_tested": False,
    })


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
