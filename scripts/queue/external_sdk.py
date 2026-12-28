"""Build two independent SDK consumers and run relocated sealed Host contracts."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("sdk_export", ROOT / "scripts/external_sdk.py")
sdk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sdk)


def run(args, cwd, env, log, expected_code=0, diagnostic=None):
    with log.open("wb") as output:
        result = subprocess.run([str(a) for a in args], cwd=cwd, env=env, stdout=output,
                                stderr=subprocess.STDOUT, timeout=3600)
    if result.returncode != expected_code:
        raise ValueError(f"Unexpected result {result.returncode}: {log}")
    if diagnostic and diagnostic not in log.read_text(encoding="utf-8", errors="replace"):
        raise ValueError(f"Expected diagnostic {diagnostic!r} missing: {log}")
    return result.returncode


def reject(exe, root, env, output, name, mutate, diagnostic):
    original = {n: (root / "content" / n).read_bytes() for n in ("project.json", "player.json", "application.json")}
    try:
        content = root / "content"
        manifest = sdk.read(content / "player.json")
        doc = sdk.read(content / "project.json")
        identity = sdk.read(content / "application.json")
        mutate(manifest, doc, identity)
        sdk.write(content / "project.json", doc)
        sdk.write(content / "application.json", identity)
        # Semantic rejection, independent of file-corruption detection.
        for file in ("project.json", "application.json"):
            manifest["files"][file] = sdk.digest(content / file)
        sdk.write(content / "player.json", manifest)
        run([exe], root, env, output / f"reject-{name}.log", expected_code=1, diagnostic=diagnostic)
    finally:
        for name, data in original.items():
            (root / "content" / name).write_bytes(data)


def main(output):
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    # All scratch and targets belong to this queued operation on E. They are
    # separate from both the source snapshot and the final tools-free delivery.
    scratch = ROOT / "work/external-sdk"
    if scratch.exists():
        raise ValueError("Fresh queued snapshot required; scratch already exists")
    scratch.mkdir(parents=True)
    env = os.environ.copy()
    env["TEMP"] = env["TMP"] = str(scratch / "temp")
    Path(env["TEMP"]).mkdir()
    target = scratch / "target"
    env["CARGO_TARGET_DIR"] = str(target)
    # Do not inherit a different cross-target from the daemon or user shell.
    # Windows is the shared MSVC stand. Other platforms use their ordinary host
    # target and therefore the normal target/release product directory.
    env.pop("CARGO_BUILD_TARGET", None)
    target_args = ["--target", "x86_64-pc-windows-msvc"] if os.name == "nt" else []
    products = target / "x86_64-pc-windows-msvc/release" if os.name == "nt" else target / "release"
    consumers = []
    template = scratch / "counter-template"
    sdk.export_template(ROOT, template)
    for side in ("A", "B"):
        parent = scratch / side
        parent.mkdir()
        pin = sdk.export(ROOT, parent / "sdk")
        project = parent / "game"
        if (parent / "sdk/examples/external-counter").exists():
            raise ValueError("External game leaked into installed SDK")
        sdk.create(parent / "sdk", project, f"sample.counter.{side}", template)
        sdk.verify_consumer(project)
        # First resolution only adds the new consumer to its seeded lock.
        run(["cargo", "build", "--offline", "--release", *target_args], project, env, output / f"{side}-build.log")
        run(["cargo", "test", "--offline", "--locked", "--release", *target_args, "--", "--test-threads=1"], project, env, output / f"{side}-tests.log")
        if "3 passed; 0 failed" not in (output / f"{side}-tests.log").read_text(encoding="utf-8"):
            raise ValueError("External consumer tests were not all executed")
        sdk.verify_consumer(project)
        product = output / side
        product.mkdir()
        filename = "sample-counter-game.exe" if os.name == "nt" else "sample-counter-game"
        exe = product / filename
        shutil.copy2(products / filename, exe)
        run([exe, "--seal", product / "content"], output, env, output / f"{side}-seal.log")
        # Hide this project's SDK and source during runtime. CWD is an unrelated
        # empty directory; executable-relative content is the only launch input.
        parent.rename(scratch / f"{side}-hidden")
        unrelated = scratch / f"cwd-{side}"
        unrelated.mkdir()
        runtime_env = env.copy()
        runtime_env["PATH"] = os.pathsep.join([os.environ.get("SystemRoot", "C:/Windows") + "/System32"]) if os.name == "nt" else "/usr/bin:/bin"
        run([exe], unrelated, runtime_env, output / f"{side}-run1.log")
        run([exe], unrelated, runtime_env, output / f"{side}-run2.log")
        if (output / f"{side}-run1.log").read_bytes() != (output / f"{side}-run2.log").read_bytes():
            raise ValueError("Same consumer replay differs")
        observed = json.loads((output / f"{side}-run1.log").read_text(encoding="utf-8"))
        if observed["sdk"]["project_id"] != f"sample.counter.{side}" or observed["sdk"]["sdk_sha256"] != pin:
            raise ValueError("Common target reused another consumer's identity")
        controls = {
            "sdk": (lambda m, d, i: m.update(sdk_data_api_fingerprint="wrong-sdk"), "SDK data/API fingerprint differs"),
            "features": (lambda m, d, i: m.update(native_features=["unknown.external"]), "unique known native feature IDs"),
            "module": (lambda m, d, i: d["module_versions"].update({"sample.counter": "2.0.0"}), "pins '2.0.0'"),
            "schema": (lambda m, d, i: d["engine_lock"]["system_state_schemas"].update({"sample.counter": "sample.counter/state/2"}), "state schema pins"),
            "project": (lambda m, d, i: i.update(project_id="another-project"), "Application project/SDK pin differs"),
        }
        for name, (mutate, diagnostic) in controls.items():
            reject(exe, product, runtime_env, output, f"{side}-{name}", mutate, diagnostic)
        consumers.append({"project": side, "sdk_pin": pin, "exe_sha256": sdk.digest(exe),
                          "cargo_lock_sha256": sdk.digest(scratch / f"{side}-hidden/game/Cargo.lock"),
                          "runtime": sdk.read(product / "content/player.json")})
    # Updating A's project pin does not alter B, its SDK, executable or content.
    a = scratch / "A-hidden/game"
    b = scratch / "B-hidden/game"
    before_b = sdk.verify_consumer(b)
    pin = sdk.read(a / "sdk.lock.json")
    pin["sdk_sha256"] = "0" * 64
    sdk.write(a / "sdk.lock.json", pin)
    try:
        sdk.verify_consumer(a)
    except ValueError:
        pass
    else:
        raise ValueError("A accepted an incompatible SDK pin")
    if sdk.verify_consumer(b) != before_b:
        raise ValueError("A's update changed B's independent pin")
    # A valid, explicit SDK reissue uses unchanged source blobs and a new package
    # revision. It tests independent SDK selection, not compatibility with newer
    # engine code. The game-owned module also receives an actual version update.
    b_source = sdk.inventory(scratch / "B-hidden")
    b_product = sdk.inventory(output / "B")
    (scratch / "A-hidden/sdk").rename(scratch / "A-sdk-retained")
    new_pin = sdk.export(ROOT, scratch / "A-hidden/sdk", package_revision="2")
    sdk.pin_project(a, new_pin)
    sdk.verify_consumer(a)
    source = a / "src/counter.rs"
    source.write_text(source.read_text(encoding="utf-8").replace('VERSION: &str = "1.0.0"', 'VERSION: &str = "1.1.0"'), encoding="utf-8")
    run(["cargo", "build", "--offline", "--locked", "--release", *target_args], a, env, output / "A-updated-build.log")
    run(["cargo", "test", "--offline", "--locked", "--release", *target_args, "--", "--test-threads=1"], a, env, output / "A-updated-tests.log", diagnostic="3 passed; 0 failed")
    updated = output / "A-updated"
    updated.mkdir()
    updated_exe = updated / filename
    shutil.copy2(products / filename, updated_exe)
    run([updated_exe, "--seal", updated / "content"], output, env, output / "A-updated-seal.log")
    (scratch / "A-hidden").rename(scratch / "A-updated-hidden")
    run([updated_exe], scratch / "cwd-A", runtime_env, output / "A-updated-run.log")
    updated_report = json.loads((output / "A-updated-run.log").read_text(encoding="utf-8"))
    updated_doc = sdk.read(updated / "content/project.json")
    if updated_report["sdk"]["project_id"] != "sample.counter.A" or updated_report["sdk"]["sdk_sha256"] != new_pin or updated_doc["module_versions"]["sample.counter"] != "1.1.0":
        raise ValueError("A did not use its explicit SDK and external module update")
    run([output / "B" / filename], scratch / "cwd-B", runtime_env, output / "B-after-A-update.log")
    if (output / "B-after-A-update.log").read_bytes() != (output / "B-run1.log").read_bytes():
        raise ValueError("B changed after A's update")
    if sdk.inventory(scratch / "B-hidden") != b_source or sdk.inventory(output / "B") != b_product:
        raise ValueError("A's update changed B's source, lock, identity or delivery bytes")
    sdk.write(output / "summary.json", {"passed": True, "consumers": consumers,
              "replays": 4, "negative_package_controls": 10,
              "independent_sdk_update_rejected": True,
              "valid_A_update": {"sdk_pin": new_pin, "module_version": "1.1.0", "B_late_run_exact": True},
              "window_tested": False})


if __name__ == "__main__":
    main(Path(sys.argv[1]))
