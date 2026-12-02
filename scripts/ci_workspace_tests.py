"""Run the CI workspace tests and report libtest results by Cargo package."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET

from python_runtime import require_python
from verify import VerificationError, test_skips


MIGRATION_TEST = "workspace_files::tests::migration_copy_accepts_case_distinct_filename_and_preserves_legacy_source"
SCENE_PREPARATION_TEST = "app::scene_workspace::tests::initial_scene_preparation_draws_waiting_ui_before_host_is_ready"
HIDDEN_GAME_RUST_TEST = "app::tests::rust_panel_prepares_hidden_game_recovers_bad_source_and_applies_to_game_backend"
ALLOCATION_TEST = "vulkan::tests::failed_partial_native_allocations_release_owned_handles_and_device_recovers"
SUMMARY = re.compile(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;")
CASE = re.compile(r"^test (.+?) \.\.\. (.*)$")
GAME_PACKAGES = {
    "module-engine-arpg", "module-engine-project-puzzle", "module-engine-g1",
    "module-engine-two-arenas",
}
PHYSICS_PACKAGES = {"module-engine-physics-rapier", "rapier3d"}
FORBIDDEN_PLAYER_PACKAGES = GAME_PACKAGES | PHYSICS_PACKAGES | {
    "module-engine-vulkan", "ash",
}


def passed_cases(suite):
    names = set()
    running = None
    for line in suite:
        if line in ("successes:", "failures:"):
            break
        if match := CASE.fullmatch(line):
            running, status = match.groups()
        else:
            status = line
        # Native Vulkan diagnostics can write to stderr between libtest's
        # test name and verdict, even with --show-output.
        if status == "ok" and running is not None:
            names.add(running)
        if status in ("ok", "FAILED", "ignored") or status.startswith("ignored, "):
            running = None
    return names


def report(lines, package_names):
    counts = {name: dict(passed=0, failed=0, ignored=0, capability_skips={})
              for name in sorted(package_names.values())}
    executables, doc_targets, executed = {}, {}, set()
    package = None
    suite = []

    def finish_suite():
        summaries = [match for line in suite if (match := SUMMARY.match(line))]
        if not summaries:
            return
        # --show-output replays captured output before the enclosing summary.
        # A test may run a child libtest and print that child's summary.
        summary = summaries[-1]
        if package is None:
            raise VerificationError(f"No Cargo package for test summary: {summary[0]}")
        passed, failed, ignored = map(int, summary.groups())
        names = passed_cases(suite)
        skipped = test_skips("\n".join(suite), names)
        row = counts[package]
        row["passed"] += passed - len(skipped)
        row["failed"] += failed
        row["ignored"] += ignored
        row["capability_skips"].update(skipped)
        executed.update((package, name) for name in names - skipped.keys())

    for raw in lines:
        line = raw.rstrip("\r\n")
        if line.startswith('{"reason":'):
            artifact = json.loads(line)
            name = package_names.get(artifact.get("package_id"))
            if name and artifact["reason"] == "compiler-artifact":
                if artifact.get("executable") and artifact["profile"]["test"]:
                    executables[Path(artifact["executable"]).name] = name
                if "lib" in artifact["target"]["kind"]:
                    doc_targets[artifact["target"]["name"]] = name
        else:
            next_package = None
            if match := re.search(r"^\s*Running .+ \((.+)\)$", line):
                next_package = executables.get(Path(match[1]).name)
            elif match := re.fullmatch(r"\s*Doc-tests (\S+)", line):
                next_package = doc_targets.get(match[1])
            if next_package is None:
                suite.append(line)
            else:
                finish_suite()
                package, suite = next_package, []
    finish_suite()
    return counts, executed


def nextest_skips(captured, name):
    # Nextest's JUnit writer strips literal tabs from captured libtest output.
    # Reconstruct only the marker belonging to this testcase; malformed or
    # duplicate markers must still fail the regular capability-skip audit.
    prefix = "MODULEENGINE_TEST_SKIP"
    lines = []
    for line in captured.splitlines():
        if line.startswith(prefix) and not line.startswith(prefix + "\t"):
            if not line.startswith(prefix + name):
                raise VerificationError("Mismatched nextest capability marker")
            reason = line[len(prefix + name):]
            if not reason.startswith(("Vulkan: ", "DXC: ", "Custom SDK: ")):
                raise VerificationError("Unknown capability or mismatched nextest testcase")
            line = f"{prefix}\t{name}\t{reason}"
        lines.append(line)
    return test_skips("\n".join(lines), [name])


def nextest_results(xml, counts, executed):
    cases = 0
    for suite in ET.parse(xml).getroot().findall("testsuite"):
        # Nextest binary IDs are package or package::kind/target.
        package = suite.attrib["name"].split("::", 1)[0]
        if package not in counts:
            raise VerificationError(f"Unknown nextest package: {package}")
        row = counts[package]
        for case in suite.findall("testcase"):
            cases += 1
            name = case.attrib["name"]
            captured = "\n".join(case.findtext(tag) or "" for tag in ("system-out", "system-err"))
            if "Vulkan validation ERROR:" in captured:
                raise VerificationError("Workspace tests reported Vulkan validation errors")
            if case.find("skipped") is not None:
                row["ignored"] += 1
            elif case.find("failure") is not None or case.find("error") is not None:
                row["failed"] += 1
            elif skipped := nextest_skips(captured, name):
                row["capability_skips"].update(skipped)
            else:
                row["passed"] += 1
                executed.add((package, name))
    if not cases:
        raise VerificationError("No nextest cases in JUnit report")


def workspace(output, nextest=False):
    output.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, CARGO_TERM_COLOR="never", RUST_TEST_THREADS="1",
               MODULE_ENGINE_VERIFY_SERIAL="1")
    # Isolated SDK fixtures still use the same dependency build cache. Script
    # keeps its worker products under this target's custom-workers directory.
    env.setdefault("CARGO_TARGET_DIR", str(Path("target").resolve()))
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"], env=env))
    names = {item["id"]: item["name"] for item in metadata["packages"]
             if item["id"] in metadata["workspace_members"]}
    # Limit the parent Cargo's debug info without exporting a profile override
    # into Custom's worker environment, where it would invalidate reuse proofs.
    command = ["cargo", "test", "--workspace", "--locked", "--no-fail-fast",
               "--features", "module-engine-editor/verification",
               "--config", "profile.test.debug=0",
               "--message-format=json-render-diagnostics", "--", "--show-output"]
    nextest_code = 0
    if nextest:
        linker = ('target.x86_64-pc-windows-msvc.linker="rust-lld"' if os.name == "nt"
                  else 'target.x86_64-unknown-linux-gnu.rustflags=["-C","link-arg=-fuse-ld=lld"]')
        options = ["--workspace", "--locked", "--features", "module-engine-editor/verification",
                   "--config", "profile.test.debug=0", "--config", linker]
        junit = Path(env["CARGO_TARGET_DIR"]) / "nextest/ci/workspace.xml"
        junit.unlink(missing_ok=True)
        nextest_code = subprocess.run(["cargo", "nextest", "run", "--profile", "ci", *options], env=env).returncode
        if not junit.is_file():
            raise VerificationError(f"Nextest produced no JUnit report (exit {nextest_code})")
        shutil.copyfile(junit, output / "workspace.xml")
        command = ["cargo", "test", "--doc", "--no-fail-fast", *options,
                   "--message-format=json-render-diagnostics", "--", "--show-output"]
    print(" ".join(command), flush=True)
    log = output / "workspace.log"
    with log.open("w", encoding="utf-8") as stream, subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        encoding="utf-8", errors="replace", env=env
    ) as process:
        for line in process.stdout:
            stream.write(line)
            if not line.startswith(('{"reason":', "Vulkan debug")):
                print(line, end="", flush=True)
        code = process.wait()
    with log.open(encoding="utf-8") as stream:
        counts, executed = report(stream, names)
    if nextest:
        nextest_results(output / "workspace.xml", counts, executed)
        code = nextest_code or code
    (output / "workspace.json").write_text(
        json.dumps({"cargo_exit": code, "packages": counts}, indent=2) + "\n", encoding="utf-8")
    rows = ["| Package | Passed | Failed | Ignored | Capability skips |", "| --- | ---: | ---: | ---: | ---: |"]
    rows.extend(f"| {name} | {row['passed']} | {row['failed']} | {row['ignored']} | {len(row['capability_skips'])} |"
                for name, row in counts.items())
    summary = "\n".join(rows) + "\n"
    print(summary, end="")
    if summary_path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with Path(summary_path).open("a", encoding="utf-8") as stream:
            stream.write(summary)
    if code != 0:
        return code
    if not executed:
        raise VerificationError("The workspace run did not report any executed tests")
    with log.open(encoding="utf-8") as stream:
        if any("Vulkan validation ERROR:" in line for line in stream):
            raise VerificationError("Workspace tests reported Vulkan validation errors")
    if any(reason.startswith("Custom SDK:") for row in counts.values()
           for reason in row["capability_skips"].values()):
        raise VerificationError("CI fetched the lockfile but a Custom SDK test reported missing offline dependencies")
    if sys.platform == "linux":
        required = {
            ("module-engine-editor", MIGRATION_TEST),
            ("module-engine-editor", SCENE_PREPARATION_TEST),
            ("module-engine-editor", HIDDEN_GAME_RUST_TEST),
            ("module-engine-vulkan", ALLOCATION_TEST),
        }
        if missing := required - executed:
            raise VerificationError(f"Required Linux regressions did not execute: {sorted(missing)}")
    return 0


def without_dxc(output):
    env = os.environ.copy()
    env.pop("MODULE_ENGINE_DXC", None)
    if shutil.which("dxc", path=env.get("PATH")) or any(
        Path(path).exists() for path in ("tools/dxc/bin/dxc", "tools/dxc/dxc")
    ):
        raise VerificationError("The no-DXC step requires a checkout and PATH without DXC")
    command = ["cargo", "test", "--locked", "--config", "profile.test.debug=0",
               "-p", "module-engine-vulkan", "--lib",
               ALLOCATION_TEST, "--", "--exact", "--nocapture"]
    print(" ".join(command), flush=True)
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            encoding="utf-8", errors="replace", env=env)
    output.mkdir(parents=True, exist_ok=True)
    (output / "without-dxc.log").write_text(result.stdout, encoding="utf-8")
    print(result.stdout, end="")
    result.check_returncode()
    skipped = test_skips(result.stdout, [ALLOCATION_TEST])
    reason = skipped.get(ALLOCATION_TEST, "")
    if ("running 1 test" not in result.stdout.splitlines() or
            not re.search(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", result.stdout, re.MULTILINE)
            or not reason.startswith("DXC: No native DXC compiler") or " | " in reason):
        raise VerificationError("Expected one allocation test to skip specifically because DXC is absent")


def check_minimal_dependencies(package, forbidden_packages, *, features=(), required=()):
    command = ["cargo", "tree", "--locked", "-p", package, "--no-default-features",
               "--edges", "normal,build", "--prefix", "none", "--format", "{p}"]
    if features:
        command.extend(("--features", ",".join(features)))
    tree = subprocess.check_output(command, encoding="utf-8")
    print(tree, end="")
    packages = {line.split()[0] for line in tree.splitlines() if line.strip()}
    if forbidden := packages & forbidden_packages:
        raise VerificationError(f"{package} includes excluded dependencies: " + ", ".join(sorted(forbidden)))
    if missing := set(required) - packages:
        raise VerificationError(f"{package} is missing selected dependencies: " + ", ".join(sorted(missing)))


def check_minimal_player():
    check_minimal_dependencies("module-engine-player", FORBIDDEN_PLAYER_PACKAGES)


def main():
    require_python()
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--nextest", action="store_true")
    mode.add_argument("--without-dxc", action="store_true")
    mode.add_argument("--check-game-free-editor", action="store_true")
    mode.add_argument("--check-physics-free-editor", action="store_true")
    mode.add_argument("--check-minimal-player", action="store_true")
    parser.add_argument("--output", type=Path, default=Path("outputs/verification/ci-workspace"))
    args = parser.parse_args()
    try:
        if args.without_dxc:
            without_dxc(args.output)
        elif args.check_game_free_editor:
            check_minimal_dependencies("module-engine-editor", GAME_PACKAGES | PHYSICS_PACKAGES)
        elif args.check_physics_free_editor:
            check_minimal_dependencies("module-engine-editor", PHYSICS_PACKAGES,
                                       features=("arpg", "puzzle", "g1"), required=GAME_PACKAGES)
        elif args.check_minimal_player:
            check_minimal_player()
        else:
            return workspace(args.output, args.nextest)
    except (OSError, VerificationError, subprocess.CalledProcessError) as error:
        print(f"CI workspace tests: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
