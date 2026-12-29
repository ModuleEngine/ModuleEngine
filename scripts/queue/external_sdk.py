"""Build two independent SDK consumers and run relocated sealed Host contracts."""
import importlib.util
import hashlib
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

CONSUMER_TESTS = {
    "native_counter_excludes_stock_example_and_custom_systems",
    "access_violation_rejects_tick_and_preserves_world_and_portable_state",
    "external_controls_reject_wrong_owners_and_drive_the_counter_hud",
    "competing_seals_and_foreign_destinations_are_never_replaced",
    "failed_seal_removes_only_its_partial_stage_and_allows_retry",
    "missing_module_version_and_state_schema_reject_before_host_start",
    "sessions_are_independent_and_replay_is_exact",
    "motion_uses_the_pinned_game_schema_and_rejects_invalid_edits",
}


def run(args, cwd, env, log, expected_code=0, diagnostic=None):
    # The game's replay is a single JSON document. Shutdown diagnostics go to
    # stderr even on a clean exit, and are retained separately for inspection.
    errors = log.with_suffix(".stderr.log")
    with log.open("wb") as output, errors.open("wb") as diagnostics:
        result = subprocess.run([str(a) for a in args], cwd=cwd, env=env, stdout=output,
                                stderr=diagnostics, timeout=3600)
    if result.returncode != expected_code:
        raise ValueError(f"Unexpected result {result.returncode}: {log}, {errors}")
    evidence = errors if expected_code else log
    if diagnostic and diagnostic not in evidence.read_text(encoding="utf-8", errors="replace"):
        raise ValueError(f"Expected diagnostic {diagnostic!r} missing: {evidence}")
    return result.returncode


def delivered_tool(tool_root, cwd, env, log, *args):
    run([sys.executable, "-I", "-B", tool_root / "sdk.py", *args], cwd, env, log)
    return log.read_text(encoding="utf-8").strip()


def create_consumer(template, project, name, pin, env, log):
    parent = project.parent
    if parent.resolve().is_relative_to(ROOT):
        raise ValueError("Standalone Cargo consumer is inside the engine checkout")
    actual = delivered_tool(template, parent, env, log, "create", parent / "sdk", project, name, template)
    verified = delivered_tool(project, parent, env, log.with_suffix(".verify.log"), "verify", project)
    if actual != pin or verified != pin or sdk.verify_consumer(project) != pin:
        raise ValueError("Delivered SDK tools selected the wrong source")


def build_consumer(project, action, target_args, env, log):
    if project.resolve().is_relative_to(ROOT):
        raise ValueError("Standalone Cargo consumer is inside the engine checkout")
    sdk.verify_consumer(project)
    run([sys.executable, "-I", "-B", project / "build.py", action, *target_args], project, env, log)
    sdk.verify_consumer(project)


def reject_changed_sdk(project, env, log):
    # An extra newline changes the installed bytes while keeping valid JSON.
    identity = project.parent / "sdk/engine-sdk.json"
    previous = identity.read_bytes()
    lock = (project / "Cargo.lock").read_bytes()
    try:
        identity.write_bytes(previous + b"\n")
        run([sys.executable, "-I", "-B", project / "build.py", "first"], project, env, log,
            expected_code=1, diagnostic="Fixed SDK source inventory differs")
        if (project / "Cargo.lock").read_bytes() != lock:
            raise ValueError("Rejected SDK changed the consumer lock")
    finally:
        identity.write_bytes(previous)
    sdk.verify_consumer(project)


def test_consumer(project, target_args, env, log, expected=CONSUMER_TESTS):
    build_consumer(project, "test", target_args, env, log)
    lines = set(log.read_text(encoding="utf-8").splitlines())
    missing = sorted(name for name in expected if f"test tests::{name} ... ok" not in lines)
    if missing:
        raise ValueError(f"Missing passing consumer tests in {log.name}: {missing}")


def reject(exe, root, env, output, name, mutate, diagnostic):
    original = {n: (root / "content" / n).read_bytes() for n in ("project.json", "player.json", "application.json")}
    try:
        content = root / "content"
        manifest = sdk.read(content / "player.json")
        doc = sdk.read(content / "project.json")
        identity = sdk.read(content / "application.json")
        consumer = identity["project_id"]
        mutate(manifest, doc, identity)
        # Preserve a valid lock envelope while testing incompatible pins. The
        # Core payload consists of strings/maps here, so canonical sorted JSON
        # matches canonical_contract_hash without numeric conversion ambiguity.
        lock = doc["engine_lock"]
        payload = {key: lock.get(key) for key in ("profile", "component_schemas", "system_state_schemas", "sdk")}
        payload["module_versions"] = doc["module_versions"]
        lock["lock_fingerprint"] = hashlib.sha256(json.dumps(payload, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()
        sdk.write(content / "project.json", doc)
        sdk.write(content / "application.json", identity)
        # Semantic rejection, independent of file-corruption detection.
        for file in ("project.json", "application.json"):
            manifest["files"][file] = sdk.digest(content / file)
        sdk.write(content / "player.json", manifest)
        log = output / f"reject-{name}.log"
        run([exe], root, env, log, expected_code=1, diagnostic=diagnostic)
        rejected = log.with_suffix(".stderr.log").read_text(encoding="utf-8")
        if consumer not in rejected or log.read_bytes().strip():
            raise ValueError("Rejection did not identify its consumer before Host startup")
    finally:
        for name, data in original.items():
            (root / "content" / name).write_bytes(data)


# This fixture has no Custom scripts. These are known generator fragments,
# not protocol literals used by the precompiled worker loader.
AUTHORING_MARKERS = (
    b".work/game-export-scripts",
    b".work/game-scripts",
    b"module_engine_export_flags",
    b"write_packet(&response, &packet)?;",
    b"// This guard reads no package files",
)


def remap_build_paths(env, scratch):
    """Keep Cargo profile paths out of this fixture's release diagnostics."""
    prefixes = []
    for source, replacement in ((Path.home(), "/developer"), (scratch, "/consumer")):
        if source == Path(source.anchor):
            raise ValueError("The filesystem root is not a private build directory")
        for spelling in dict.fromkeys((str(source), source.as_posix())):
            if "=" in spelling or "\x1f" in spelling:
                raise ValueError("Unsupported character in a build path")
            prefixes.append((spelling, replacement))
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    existing = flags.split("\x1f") if flags else []
    if flags is None:
        existing = env.get("RUSTFLAGS", "").split()
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
        existing + [f"--remap-path-prefix={path}={alias}" for path, alias in prefixes]
    )
    return [source for source, _ in prefixes]


PACKER_MARKERS = (
    b"--seal",
    b"--red must be an integer",
    b".external-counter-seal-",
    b"--amplitude must be a finite number",
    b"Seal destination must not already exist",
)


def retain_developer_tool(products, output, label, exe):
    """The next consumer uses the same Cargo target, including the packer."""
    name = "sample-counter-pack.exe" if os.name == "nt" else "sample-counter-pack"
    folder = output / "developer" / label
    folder.mkdir(parents=True)
    tool = folder / name
    shutil.copy2(products / name, tool)
    image = tool.read_bytes()
    if not all(marker in image for marker in PACKER_MARKERS) or sdk.digest(tool) == sdk.digest(exe):
        raise ValueError(f"Expected an independent content producer for {label}")
    return tool


def delivery_inventory(product, filename):
    expected = {filename, "content", "content/player.json",
                "content/project.json", "content/application.json", "content/README.txt",
                *(f"content/{name}" for name in sdk.NOTICES)}
    entries = {p.relative_to(product).as_posix(): p for p in product.rglob("*")}
    if set(entries) != expected or any(
            p.is_symlink() or p.resolve(strict=True) != p or
            (not p.is_dir() if name == "content" else not p.is_file())
            for name, p in entries.items()):
        raise ValueError("Only the application and sealed content may be delivered")
    return sdk.inventory(product)


def check_delivery_documents(product, installed):
    content = product / "content"
    sealed = sdk.read(content / "player.json")["files"]
    guide = (content / "README.txt").read_text(encoding="utf-8")
    if sealed.get("README.txt") != sdk.digest(content / "README.txt"):
        raise ValueError("Unsealed game README")
    source = sdk.read(installed / "sdk-package.json")["files"]
    for name in sdk.NOTICES:
        digest = sdk.digest(content / name)
        if (name not in guide or not (content / name).stat().st_size or
                not (digest == sealed.get(name) == source.get(name) == sdk.digest(installed / name))):
            raise ValueError(f"Missing, changed or unlisted delivery notice: {name}")


def check_reference(product, output, label, env):
    run([sys.executable, "-I", "-B", ROOT / "scripts/check_game_delivery.py", "counter", product],
        ROOT, env, output / f"{label}-delivery.json")



def refuse_authoring(exe, scratch, label, env, output):
    product = exe.parent
    before = delivery_inventory(product, exe.name)
    destination = scratch / f"forbidden-{label}"
    if destination.exists() or destination.is_symlink():
        raise ValueError("Expected a fresh authoring control")
    for suffix, args in (("seal", []), ("red", ["--red", "17"])):
        run([exe, "--seal", destination, *args], scratch, env,
            output / f"{label}-refuse-{suffix}.log", 1, "Usage: sample-counter-game [--window]")
        if destination.exists() or destination.is_symlink() or delivery_inventory(product, exe.name) != before:
            raise ValueError("Runtime unexpectedly produced or changed content")
    return before


def check_release_image(exe, prefixes):
    image = exe.read_bytes()
    if any(token in image for token in PACKER_MARKERS):
        raise ValueError("Release game contains a content preparation marker")
    if any(token in image for token in AUTHORING_MARKERS):
        raise ValueError("Release sample still contains a Rust authoring generator")
    lower = image.lower()
    for path in prefixes:
        if any(path.encode(encoding).lower() in lower for encoding in ("utf-8", "utf-16-le")):
            raise ValueError("Release sample still contains a local build path")


def propose_motion(editor, pack, cwd, env, output):
    """Only data crosses the Editor boundary. The game tool must validate again."""
    source = output / "original-motion.json"
    response = output / "motion-proposal.json"
    run([pack, "--export-motion", source], cwd, env, output / "export-motion.log")
    initial = sdk.digest(source)
    field = "sample.counter.motion.amplitude"
    args = [editor, "--inspect-component", source, response, "--set", field]
    run([*args, "8"], cwd, env, output / "reject-range.log", 1, "Expected finite number")
    if response.exists():
        raise ValueError("Invalid proposal was published")
    run([*args, "0.5"], cwd, env, output / "inspect-motion.log")
    expected = sdk.read(source)
    if expected["edits"]:
        raise ValueError("Fresh producer supplied edits")
    expected["edits"] = {field: 0.5}
    if sdk.read(response) != expected:
        raise ValueError("Edit changed unrelated proposal fields")
    digest = sdk.digest(response)
    run([*args, "1.5"], cwd, env, output / "reject-replace.log", 1, "Select a new file")
    if sdk.digest(source) != initial or sdk.digest(response) != digest:
        raise ValueError("Component edit replaced an existing file")
    return response


def reject_proposal(pack, proposal, label, cwd, env, output):
    destination = cwd / f"foreign-{label}"
    run([pack, "--seal", destination, "--proposal", proposal], cwd, env,
        output / f"reject-proposal-{label}.log", 1, "Component sheet does not match the current game")
    if destination.exists():
        raise ValueError("Rejected proposal created a delivery")


def check_motion(pack, exe, cwd, env, output, baseline, target, proposal=None):
    """Read the producer's schema, then launch one changed component on identical code."""
    key = "sample.counter.motion"
    run([pack, "--motion-schema"], cwd, env, output / "motion-schema.json")
    description = sdk.read(output / "motion-schema.json")
    schema = description["schema"]
    doc = sdk.read(exe.parent / "content/project.json")
    if (schema["id"] != key or schema["owner_module"] != "sample.counter"
            or schema["defaults"] != {"amplitude": 1.0}
            or [field["id"] for field in schema["fields"]] != [key + ".amplitude"]
            or description["pin"] != doc["engine_lock"]["component_schemas"][key]):
        raise ValueError("Producer metadata does not describe the sealed game component")
    target.mkdir()
    changed = target / exe.name
    shutil.copy2(exe, changed)
    edit = ["--proposal", proposal] if proposal else ["--amplitude", "0.5"]
    run([pack, "--seal", target / "content", *edit], cwd, env, output / "motion-seal.log")
    content = sdk.read(target / "content/project.json")
    check_reference(target, output, "motion", env)
    motion = content["game"]["scenes"]["empty"]["objects"][0]["components"][key]
    if motion != {"amplitude": 0.5}:
        raise ValueError("Missing authored motion edit")
    motion["amplitude"] = 1.0
    if content != doc or sdk.digest(exe) != sdk.digest(changed):
        raise ValueError("Motion edit changed executable, pins or unrelated data")
    files = delivery_inventory(target, exe.name)
    run([changed], cwd, env, output / "motion-run.log")
    report = sdk.read(output / "motion-run.log")
    x = baseline["world"][0]["transform"]["translation"][0]
    translation = report["world"][0]["transform"]["translation"]
    if (not 0.90 < x < 0.92 or abs(translation[0] - 0.5 * x) > 1e-6
            or report["states"] != baseline["states"] or report["ticks"] != 120
            or files != delivery_inventory(target, exe.name)):
        raise ValueError("The motion edit did not reach the game-owned ECS projection")
    return {"component": key, "pin": description["pin"], "original_x": x,
            "edited_x": translation[0], "unchanged_exe": sdk.digest(changed), "files": files}



def main(output, with_inspector=False):
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    # All scratch and targets belong to this queued operation on E. They are
    # separate from both the source snapshot and the final tools-free delivery.
    queue_work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve(strict=True)
    scratch = queue_work / "external-sdk"
    if scratch.is_relative_to(ROOT) or ROOT.is_relative_to(scratch):
        raise ValueError("External SDK scratch must be outside the engine checkout")
    if os.name == "nt" and scratch.drive.upper() != "E:":
        raise ValueError("Shared stand scratch must stay on E")
    for ancestor in (queue_work, *queue_work.parents):
        if ancestor.is_symlink() or (ancestor / ".git").exists():
            raise ValueError("External consumer cannot inherit a source checkout")
        if any((ancestor / ".cargo" / file).exists() for file in ("config", "config.toml")):
            raise ValueError("External consumer would inherit an ancestor Cargo configuration")
    if scratch.exists():
        raise ValueError("Fresh queued snapshot required; scratch already exists")
    scratch.mkdir(parents=True)
    env = os.environ.copy()
    env["TEMP"] = env["TMP"] = str(scratch / "temp")
    Path(env["TEMP"]).mkdir()
    target = scratch / "target"
    env["CARGO_TARGET_DIR"] = str(target)
    prefixes = remap_build_paths(env, scratch)
    # Do not inherit a different cross-target from the daemon or user shell.
    # Windows is the shared MSVC stand. Other platforms use their ordinary host
    # target and therefore the normal target/release product directory.
    env.pop("CARGO_BUILD_TARGET", None)
    target_args = ["--target", "x86_64-pc-windows-msvc"] if os.name == "nt" else []
    products = target / "x86_64-pc-windows-msvc/release" if os.name == "nt" else target / "release"
    if with_inspector:
        run(["cargo", "build", "--offline", "--locked", "--release", *target_args,
             "-p", "module-engine-editor", "--bin", "module-engine-editor"],
            ROOT, env, output / "inspector-build.log")
        editor = products / ("module-engine-editor.exe" if os.name == "nt" else "module-engine-editor")
        inspector_hash = sdk.digest(editor)
    consumers = []
    producers = {}
    deliveries = {}
    template = scratch / "counter-template"
    sdk.export_template(ROOT, template)
    for side in ("A", "B"):
        parent = scratch / side
        parent.mkdir()
        pin = sdk.export(ROOT, parent / "sdk")
        project = parent / "game"
        if (parent / "sdk/examples/external-counter").exists():
            raise ValueError("External game leaked into installed SDK")
        create_consumer(template, project, f"sample.counter.{side}", pin, env, output / f"{side}-create.log")
        if side == "A":
            reject_changed_sdk(project, env, output / "changed-sdk.log")
        # First resolution only adds the new consumer to its seeded lock.
        build_consumer(project, "first", target_args, env, output / f"{side}-build.log")
        test_consumer(project, target_args, env, output / f"{side}-tests.log")
        sdk.verify_consumer(project)
        # Keep the exact dependency resolution for developer reproducibility,
        # outside the sealed application and the disposable Cargo target.
        shutil.copyfile(project / "Cargo.lock", output / f"{side}-Cargo.lock")
        product = output / side
        product.mkdir()
        filename = "sample-counter-game.exe" if os.name == "nt" else "sample-counter-game"
        exe = product / filename
        shutil.copy2(products / filename, exe)
        check_release_image(exe, prefixes)
        producers[side] = retain_developer_tool(products, output, side, exe)
        run([producers[side], "--seal", product / "content"], output, env, output / f"{side}-seal.log")
        check_reference(product, output, side, env)
        # Hide this project's SDK and source during runtime. CWD is an unrelated
        # empty directory; executable-relative content is the only launch input.
        parent.rename(scratch / f"{side}-hidden")
        unrelated = scratch / f"cwd-{side}"
        unrelated.mkdir()
        runtime_env = env.copy()
        runtime_env["PATH"] = os.pathsep.join([os.environ.get("SystemRoot", "C:/Windows") + "/System32"]) if os.name == "nt" else "/usr/bin:/bin"
        deliveries[side] = refuse_authoring(exe, unrelated, side, runtime_env, output)
        run([exe], unrelated, runtime_env, output / f"{side}-run1.log")
        run([exe], unrelated, runtime_env, output / f"{side}-run2.log")
        if (output / f"{side}-run1.log").read_bytes() != (output / f"{side}-run2.log").read_bytes():
            raise ValueError("Same consumer replay differs")
        observed = json.loads((output / f"{side}-run1.log").read_text(encoding="utf-8"))
        if observed["sdk"]["project_id"] != f"sample.counter.{side}" or observed["sdk"]["sdk_sha256"] != pin:
            raise ValueError("Common target reused another consumer's identity")
        if observed["states"] != {"counter": {"ticks": 120}} or observed["ticks"] != 120 or observed["module_version"] != "1.0.0":
            raise ValueError("Initial consumer did not execute its version 1.0.0 rule")
        controls = {
            "sdk": (lambda m, d, i: m.update(sdk_data_api_fingerprint="wrong-sdk"), "SDK data/API fingerprint differs"),
            "features": (lambda m, d, i: m.update(native_features=["unknown.external"]), "unique known native feature IDs"),
            "module": (lambda m, d, i: d["module_versions"].update({"sample.counter": "2.0.0"}), "Required module 'sample.counter' differs from its exact pin"),
            "schema": (lambda m, d, i: d["engine_lock"]["system_state_schemas"].update({"sample.counter": "sample.counter/state/2"}), "Required system state schema 'sample.counter' differs from its exact pin"),
            "component-pin": (lambda m, d, i: d["engine_lock"]["component_schemas"]["sample.counter.motion"].update(version="2"),
                              "Required component schema 'sample.counter.motion' differs from its exact pin"),
            "component-value": (lambda m, d, i: d["game"]["scenes"]["empty"]["objects"][0]["components"]["sample.counter.motion"].update(amplitude=5),
                                "sample.counter.motion.amplitude"),
            "provider": (lambda m, d, i: d["game"]["execution"]["stages"][0]["nodes"][0].update(module="sample.absent"), "No executable factory installed for 'sample.absent'"),
            "project": (lambda m, d, i: i.update(project_id="another-project"), "Application project/SDK pin differs"),
        }
        for name, (mutate, diagnostic) in controls.items():
            reject(exe, product, runtime_env, output, f"{side}-{name}", mutate, diagnostic)
        consumers.append({"project": side, "sdk_pin": pin, "exe_sha256": sdk.digest(exe),
                          "cargo_lock_sha256": sdk.digest(scratch / f"{side}-hidden/game/Cargo.lock"),
                          "runtime": sdk.read(product / "content/player.json")})
    # One authored value changes through the producer, with the exact same EXE
    # and SDK. Both content trees remain available for the later window check.
    data_product = output / "A-data"
    data_product.mkdir()
    data_exe = data_product / filename
    shutil.copy2(output / "A" / filename, data_exe)
    run([producers["A"], "--seal", data_product / "content", "--red", "17"], output, runtime_env, output / "A-data-seal.log")
    check_reference(data_product, output, "A-data", runtime_env)
    deliveries["A-data"] = refuse_authoring(data_exe, scratch / "cwd-A", "A-data", runtime_env, output)
    run([data_exe], scratch / "cwd-A", runtime_env, output / "A-data-run.log")
    changed_data = json.loads((output / "A-data-run.log").read_text(encoding="utf-8"))
    if len(changed_data["world"]) != 1 or changed_data["world"][0]["color"] != [17, 90, 40, 255]:
        raise ValueError("Authored data change did not reach the final Host world")
    baseline_doc = sdk.read(output / "A/content/project.json")
    changed_doc = sdk.read(data_product / "content/project.json")
    changed_doc["game"]["scenes"]["empty"]["objects"][0]["object"]["color"] = [220, 90, 40, 255]
    if changed_doc != baseline_doc or sdk.digest(data_exe) != sdk.digest(output / "A" / filename):
        raise ValueError("Changing one authored value changed the EXE or unrelated document fields")
    proposal = None
    if with_inspector:
        proposal = propose_motion(editor, producers["A"], scratch / "cwd-A", runtime_env, output)
        reject_proposal(producers["B"], proposal, "B", scratch / "cwd-B", runtime_env, output)
    motion = check_motion(producers["A"], output / "A" / filename, scratch / "cwd-A", runtime_env,
                          output, sdk.read(output / "A-run1.log"), output / "A-motion", proposal)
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
    if sdk.inventory(scratch / "A-hidden/sdk") != sdk.inventory(scratch / "A-sdk-retained"):
        raise ValueError("SDK reissue changed source payload bytes")
    if delivered_tool(a, scratch, env, output / "A-pin.log", "pin", a, new_pin) != new_pin:
        raise ValueError("Delivered updater selected the wrong SDK")
    sdk.verify_consumer(a)
    source = a / "src/counter.rs"
    source.write_text(source.read_text(encoding="utf-8").replace('VERSION: &str = "1.0.0"', 'VERSION: &str = "1.1.0"').replace('STEP: u64 = 1', 'STEP: u64 = 2'), encoding="utf-8")
    build_consumer(a, "build", target_args, env, output / "A-updated-build.log")
    test_consumer(a, target_args, env, output / "A-updated-tests.log")
    updated = output / "A-updated"
    updated.mkdir()
    updated_exe = updated / filename
    shutil.copy2(products / filename, updated_exe)
    check_release_image(updated_exe, prefixes)
    producers["A-updated"] = retain_developer_tool(products, output, "A-updated", updated_exe)
    run([producers["A-updated"], "--seal", updated / "content"], output, env, output / "A-updated-seal.log")
    check_reference(updated, output, "A-updated", runtime_env)
    if with_inspector:
        reject_proposal(producers["A-updated"], proposal, "A-updated", scratch / "cwd-A", runtime_env, output)
        if inspector_hash != sdk.digest(editor):
            raise ValueError("Editor changed during the run")
        sdk.write(output / "inspector.json", {
            "editor_sha256": inspector_hash,
            "source_sha256": sdk.digest(output / "original-motion.json"),
            "response_sha256": sdk.digest(proposal),
            "rejected": ["out_of_range", "existing_file", "other_project", "changed_game"],
            "native_window": False, "motion": motion,
        })
    (scratch / "A-hidden").rename(scratch / "A-updated-hidden")
    deliveries["A-updated"] = refuse_authoring(updated_exe, scratch / "cwd-A", "A-updated", runtime_env, output)
    run([updated_exe], scratch / "cwd-A", runtime_env, output / "A-updated-run.log")
    updated_report = json.loads((output / "A-updated-run.log").read_text(encoding="utf-8"))
    updated_doc = sdk.read(updated / "content/project.json")
    if updated_report["sdk"]["project_id"] != "sample.counter.A" or updated_report["sdk"]["sdk_sha256"] != new_pin or updated_doc["module_versions"]["sample.counter"] != "1.1.0":
        raise ValueError("A did not use its explicit SDK and external module update")
    if updated_report["states"] != {"counter": {"ticks": 240}} or updated_report["ticks"] != 120:
        raise ValueError("A's updated rule did not change the observable counter")
    run([output / "B" / filename], scratch / "cwd-B", runtime_env, output / "B-after-A-update.log")
    if (output / "B-after-A-update.log").read_bytes() != (output / "B-run1.log").read_bytes():
        raise ValueError("B changed after A's update")
    if sdk.inventory(scratch / "B-hidden") != b_source or sdk.inventory(output / "B") != b_product:
        raise ValueError("A's update changed B's source, lock, identity or delivery bytes")
    # Verify rollback with the complete original application and data together.
    run([output / "A" / filename], scratch / "cwd-A", runtime_env, output / "A-rollback.log")
    if (output / "A-rollback.log").read_bytes() != (output / "A-run1.log").read_bytes():
        raise ValueError("Original application changed after updating its SDK and rule")
    inventories = {name: delivery_inventory(output / name, filename)
                   for name in ("A", "B", "A-data", "A-updated")}
    if inventories != deliveries:
        raise ValueError("Runtime, negative checks or SDK update changed a sealed delivery")
    fixed = {"A": "A-sdk-retained", "A-data": "A-sdk-retained",
             "A-updated": "A-updated-hidden/sdk", "B": "B-hidden/sdk"}
    for name in inventories:
        check_delivery_documents(output / name, scratch / fixed[name])
    sdk.write(output / "inventories.json", inventories)
    check_delivery_documents(output / "A-motion", scratch / "A-sdk-retained")
    if motion["files"] != delivery_inventory(output / "A-motion", filename):
        raise ValueError("Motion delivery changed after the source update")
    sdk.write(output / "summary.json", {"passed": True, "consumers": consumers,
              "replays": 4, "negative_package_controls": len(controls) * len(consumers), "motion": motion, "delivery_files": inventories,
              "data_without_rebuild": {"product": "A-data", "red": 17, "unchanged_exe": True},
              "independent_sdk_update_rejected": True,
              "delivered_template_tools": {name: sdk.digest(template / name) for name in ("build.py", "sdk.py")},
              "changed_sdk_refused_before_first_build": True,
              "valid_A_update": {"sdk_pin": new_pin, "module_version": "1.1.0", "counter": 240, "B_late_run_exact": True, "SDK_source_payload_unchanged": True},
              "developer_tools": {label: sdk.digest(tool) for label, tool in producers.items()},
              "runtime_authoring_refusals": 2 * len(deliveries), "rollback_A_exact": True,
              "release_image_checks": ["known_authoring_markers", "packer_markers", "home_and_scratch_prefixes"],
              "window_tested": False})


def ci_check():
    """Exercise an external Cargo root in the existing hosted Player job."""
    import tempfile

    output = ROOT / "outputs/verification/external-sdk"
    output.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.pop("CARGO_BUILD_TARGET", None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    products = ROOT / "target/release"
    extension = ".exe" if os.name == "nt" else ""
    with tempfile.TemporaryDirectory(prefix="me-sdk-", dir=env.get("RUNNER_TEMP")) as directory:
        scratch = Path(directory).resolve()
        if scratch.is_relative_to(ROOT):
            raise ValueError("External consumer requires a temporary directory outside the checkout")
        template, project = scratch / "template", scratch / "game"
        sdk.export_template(ROOT, template)
        pin = sdk.export(ROOT, scratch / "sdk")
        create_consumer(template, project, "sample.counter.ci", pin, env, output / "create.log")
        reject_changed_sdk(project, env, output / "changed-sdk.log")
        build_consumer(project, "first", [], env, output / "build.log")
        test_consumer(project, [], env, output / "tests.log")
        game = products / ("sample-counter-game" + extension)
        pack = products / ("sample-counter-pack" + extension)
        delivery = scratch / "release"
        delivery.mkdir()
        shutil.copy2(game, delivery / game.name)
        run([pack, "--seal", delivery / "content"], scratch, env, output / "seal.log")
        files = delivery_inventory(delivery, game.name)
        check_reference(delivery, output, "counter", env)
        check_delivery_documents(delivery, scratch / "sdk")
        for name in ("template", "game", "sdk"):
            (scratch / name).rename(scratch / (name + "-hidden"))
        run([delivery / game.name], scratch, env, output / "play.log")
        report = sdk.read(output / "play.log")
        if (report["sdk"]["project_id"] != "sample.counter.ci" or report["sdk"]["sdk_sha256"] != pin
                or report["ticks"] != 120 or report["states"] != {"counter": {"ticks": 120}}
                or report["module_version"] != "1.0.0" or files != delivery_inventory(delivery, game.name)):
            raise ValueError("External consumer did not run its own fixed game and preserve the delivery")
        check_motion(pack, delivery / game.name, scratch, env, output, report, scratch / "motion")
        print("External SDK verified, built and replayed for 120 ticks without a window", flush=True)


def ci_upgrade(previous):
    """Rebuild a real consumer across the ModuleData change, retaining its source and lock."""
    import tempfile

    output = ROOT / "outputs/verification/sdk-upgrade"
    output.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.pop("CARGO_BUILD_TARGET", None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    products = ROOT / "target/release"
    project_id = "sample.counter.upgrade"
    # This assertion first appeared in the newer template. Do not require
    # test code that the previous consumer did not ship.
    previous_tests = CONSUMER_TESTS - {"native_counter_excludes_stock_example_and_custom_systems"}
    if sdk.full_source(previous) != "2e3193a3b39853c4e45f24142a11726c7569d21f":
        raise ValueError("Expected the pinned SDK before ModuleData")
    with tempfile.TemporaryDirectory(prefix="me-upgrade-", dir=env.get("RUNNER_TEMP")) as directory:
        scratch = Path(directory).resolve()
        if scratch.is_relative_to(ROOT):
            raise ValueError("Upgrade requires an external Cargo project")
        first, updated = scratch / "original", scratch / "updated"
        first.mkdir()
        updated.mkdir()
        template = scratch / "template"
        sdk.export_template(previous, template)
        old = sdk.export(previous, first / "sdk")
        new = sdk.export(ROOT, updated / "sdk")
        key = "crates/engine-core/src/game.rs"
        if old == new or sdk.digest(first / "sdk" / key) == sdk.digest(updated / "sdk" / key):
            raise ValueError("Expected two SDKs with different Core implementations")
        game = first / "game"
        create_consumer(template, game, project_id, old, env, output / "create.log")
        build_consumer(game, "first", [], env, output / "first.log")
        locked = sdk.inventory(game, "sdk.lock.json")
        binding = (game / "sdk.lock.json").read_bytes()
        results = []
        for label, owner, pin in [("before", first, old), ("upgrade", updated, new), ("rollback", first, old)]:
            if owner != game.parent:
                game = game.rename(owner / "game")
                stale = (game / "sdk.lock.json").read_bytes()
                run([sys.executable, "-I", "-B", game / "build.py", "build"], game, env,
                    output / f"{label}-stale.log", expected_code=1, diagnostic="Consumer SDK pin differs")
                if stale != (game / "sdk.lock.json").read_bytes() or locked != sdk.inventory(game, "sdk.lock.json"):
                    raise ValueError("Rejected SDK altered the project or dependency lock")
                actual = delivered_tool(game, owner, env, output / f"{label}-pin.log", "pin", game, pin)
                if actual != pin or sdk.verify_consumer(game) != pin:
                    raise ValueError("Explicit SDK update failed")
                build_consumer(game, "build", [], env, output / f"{label}-build.log")
            test_consumer(game, [], env, output / f"{label}-tests.log", expected=previous_tests)
            if locked != sdk.inventory(game, "sdk.lock.json"):
                raise ValueError("Upgrade changed code, template files or Cargo.lock")
            delivery = scratch / label
            delivery.mkdir()
            exe = delivery / "sample-counter-game"
            shutil.copy2(products / exe.name, exe)
            run([products / "sample-counter-pack", "--seal", delivery / "content"], scratch, env,
                output / f"{label}-seal.log")
            check_delivery_documents(delivery, owner / "sdk")
            check_reference(delivery, output, label, env)
            inventory = delivery_inventory(delivery, exe.name)
            # Neither the solution nor the installed SDK is at its build path.
            hidden = owner.rename(scratch / "unavailable")
            try:
                log = output / f"{label}-replay.log"
                run([exe], scratch, {"HOME": str(scratch), "PATH": ""}, log)
                report = sdk.read(log)
            finally:
                hidden.rename(owner)
            if (report["sdk"]["sdk_sha256"] != pin or report["sdk"]["project_id"] != project_id
                    or report["module_version"] != "1.0.0" or report["ticks"] != 120
                    or report["states"] != {"counter": {"ticks": 120}}
                    or inventory != delivery_inventory(delivery, exe.name)):
                raise ValueError(f"Consumer replay mismatch after {label}")
            results.append({"case": label, "pin": pin, "exe": sdk.digest(exe), "ticks": report["ticks"]})
        if (game / "sdk.lock.json").read_bytes() != binding:
            raise ValueError("Rollback failed to restore the original SDK pin")
        sdk.write(output / "upgrade.json", results)
        print("One unchanged external project, seven tests and 120 ticks before, after and after rollback",
              flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--ci-check"]:
        ci_check()
    elif len(sys.argv) == 3 and sys.argv[1] == "--ci-upgrade":
        ci_upgrade(Path(sys.argv[2]).resolve(strict=True))
    elif len(sys.argv) == 2 or (len(sys.argv) == 3 and sys.argv[2] == "--with-inspector"):
        main(Path(sys.argv[1]), with_inspector=len(sys.argv) == 3)
    else:
        raise SystemExit("Expected --ci-check, --ci-upgrade previous, or output directory [--with-inspector]")
