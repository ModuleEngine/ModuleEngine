"""Isolated workspace pilot; never selects or satisfies required CI jobs.

Invoke from the measured source checkout, with this script's path in a separate
checkout. Every hosted executor has its own VM and build products. Packages,
features, test threads, skips, and source tree are recorded, never inferred from
an exit code. The union audit must pass before comparing elapsed times.
"""
import argparse
from datetime import datetime, timezone
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import xml.etree.ElementTree as ET


SCOPES = {
    "full": None,
    "editor": {"module-engine-editor"},
    "rest": "rest",
    "health": {"module-engine-arpg"},
    "merge": {"module-engine-project"},
    "motion": {"module-engine-arpg", "module-engine-physics-rapier", "module-engine-two-arenas"},
}
REQUIRED = {
    "health": {"combat_damage_preserves_authored_health_and_late_rejection",
               "combat_damage_preserves_accepted_tick_when_staged_health_is_an_array"},
    "merge": {"merge_report_roundtrip_keeps_explicit_null_and_absence",
              "report_roundtrip_preserves_every_side_and_change_value",
              "resolving_each_saved_side_keeps_exact_authored_document",
              "legacy_reports_accept_only_unambiguous_values_and_unknown_versions_fail_closed",
              "raw_report_duplicate_keys_are_rejected_before_value_conversion"},
    "motion": {"stabilize_motion_collisions_preserves_falling_actor_and_replays",
               "stabilize_motion_collisions_sweeps_thin_fallback_wall_and_slides",
               "stabilize_motion_collisions_retains_reverse_contact_and_rounded_corner"},
}


def inventory(payload, scope="full"):
    result = {}
    for binary, suite in payload["rust-suites"].items():
        package = suite["package-name"]
        selected = SCOPES[scope]
        if selected == "rest" and package == "module-engine-editor":
            continue
        if isinstance(selected, set) and package not in selected:
            continue
        for name, case in suite["testcases"].items():
            key = binary + "/" + name
            if key in result:
                raise ValueError("duplicate test identity")
            result[key] = {"ignored": case["ignored"], "package": suite["package-name"]}
    if not result:
        raise ValueError("empty test inventory")
    return result


def test_filter(scope):
    if scope == "rest":
        return "not package(=module-engine-editor)"
    return " or ".join(f"package(={name})" for name in sorted(SCOPES[scope]))


def required_executed(scope, executed):
    names = {name.rsplit("::", 1)[-1] for _, name in executed}
    missing = REQUIRED.get(scope, set()) - names
    if missing:
        raise ValueError(f"historical regression cases did not execute: {sorted(missing)}")


def audit_union(full, editor, rest):
    if editor.keys() & rest.keys():
        raise ValueError("shard overlap")
    union = dict(editor, **rest)
    if union != full:
        raise ValueError(f"shard inventory differs: missing={sorted(full.keys()-union.keys())}, "
                         f"extra={sorted(union.keys()-full.keys())}")


def load_helper():
    sys.path.insert(0, str(Path("scripts").resolve()))
    spec = importlib.util.spec_from_file_location("pilot_workspace_helper", "scripts/ci_workspace_tests.py")
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    return helper


def utc():
    return datetime.now(timezone.utc).isoformat()


def run(args):
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TERM_COLOR="never", RUST_TEST_THREADS="1",
               MODULE_ENGINE_VERIFY_SERIAL="1")
    env.setdefault("CARGO_TARGET_DIR", str(Path("target").resolve()))
    stages = []

    def command(label, argv, capture=False, combined=False):
        start, tick = utc(), time.monotonic()
        with (output / f"{label}.stdout.log").open("w", encoding="utf-8") as stdout, \
                (output / f"{label}.stderr.log").open("w", encoding="utf-8") as stderr:
            print(label, argv, flush=True)
            process = subprocess.run(argv, env=env, stdout=stdout,
                                     stderr=subprocess.STDOUT if combined else stderr)
        stages.append(dict(label=label, argv=argv, start=start, end=utc(),
                           seconds=time.monotonic()-tick, exit=process.returncode))
        (output / "stages.json").write_text(json.dumps(stages, indent=2)+"\n", encoding="utf-8")
        if process.returncode:
            raise RuntimeError(f"{label} exited {process.returncode}; see raw logs")
        return (output / f"{label}.stdout.log").read_text(encoding="utf-8") if capture else None

    proof = {"source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
             "source_tree": subprocess.check_output(["git", "rev-parse", "HEAD^{tree}"], text=True).strip(),
             "harness_head": args.harness_head, "scope": args.scope, "started": utc(),
             "runner_os": env.get("RUNNER_OS"), "runner_arch": env.get("RUNNER_ARCH"),
             "target": env["CARGO_TARGET_DIR"], "test_threads": 1,
             "retries": 0, "acceptance": False, "stages": stages}
    try:
        proof["rustc"] = command("rustc", ["rustc", "-vV"], True)
        proof["nextest"] = command("nextest-version", ["cargo", "nextest", "--version"], True)
        linker = ('target.x86_64-pc-windows-msvc.linker="rust-lld"' if os.name == "nt"
                  else 'target.x86_64-unknown-linux-gnu.rustflags=["-C","link-arg=-fuse-ld=lld"]')
        options = ["--workspace", "--locked", "--features", "module-engine-editor/verification",
                   "--config", "profile.test.debug=0", "--config", linker]
        listed = command("build-list", ["cargo", "nextest", "list", *options, "--message-format", "json"], True)
        selected = inventory(json.loads(listed), args.scope)
        (output / "inventory.json").write_text(json.dumps(selected, indent=2)+"\n", encoding="utf-8")
        if args.scope == "full":
            # Keep the production runner and every capability/required-case audit.
            command("workspace", [sys.executable, "scripts/ci_workspace_tests.py", "--nextest", "--output", str(output / "workspace")])
            shutil.copyfile(output / "workspace/workspace.xml", output / "workspace.xml")
            proof["packages"] = json.loads((output / "workspace/workspace.json").read_text())["packages"]
        else:
            junit = Path(env["CARGO_TARGET_DIR"]) / "nextest/ci/workspace.xml"
            junit.unlink(missing_ok=True)
            command("tests", ["cargo", "nextest", "run", "--profile", "ci", *options,
                              "-E", test_filter(args.scope)])
            shutil.copyfile(junit, output / "workspace.xml")
            command("docs", ["cargo", "test", "--doc", "--no-fail-fast", *options,
                             "--message-format=json-render-diagnostics", "--", "--show-output"], combined=True)
            helper = load_helper()
            metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], env=env))
            names = {item["id"]: item["name"] for item in metadata["packages"] if item["id"] in metadata["workspace_members"]}
            doc_lines = (output / "docs.stdout.log").read_text().splitlines() + (output / "docs.stderr.log").read_text().splitlines()
            counts, executed = helper.report(doc_lines, names)
            helper.nextest_results(output / "workspace.xml", counts, executed)
            required_executed(args.scope, executed)
            if not executed:
                raise ValueError("no executed tests")
            if any(reason.startswith("Custom SDK:") for row in counts.values() for reason in row["capability_skips"].values()):
                raise ValueError("missing offline Custom SDK")
            if sys.platform == "linux":
                required = {("module-engine-editor", helper.MIGRATION_TEST),
                            ("module-engine-editor", helper.SCENE_PREPARATION_TEST),
                            ("module-engine-editor", helper.HIDDEN_GAME_RUST_TEST),
                            ("module-engine-vulkan", helper.ALLOCATION_TEST)}
                packages = {row["package"] for row in selected.values()}
                missing = {case for case in required if case[0] in packages} - executed
                if missing:
                    raise ValueError(f"required Linux cases missing: {sorted(missing)}")
            proof["packages"] = counts
        # Compare actual JUnit identities, including ignored cases, with the list.
        actual = {suite.attrib["name"]+"/"+case.attrib["name"]
                  for suite in ET.parse(output / "workspace.xml").getroot().findall("testsuite")
                  for case in suite.findall("testcase")}
        if actual != selected.keys():
            raise ValueError(f"execution inventory mismatch: missing={sorted(selected.keys()-actual)}, extra={sorted(actual-selected.keys())}")
        proof["status"] = "passed"
    except Exception as error:
        proof.update(status="failed", error=str(error))
        raise
    finally:
        proof["ended"] = utc()
        proof["executor_seconds"] = sum(stage["seconds"] for stage in stages)
        (output / "result.json").write_text(json.dumps(proof, indent=2)+"\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", choices=SCOPES, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--harness-head", required=True)
    run(parser.parse_args())


if __name__ == "__main__":
    main()
