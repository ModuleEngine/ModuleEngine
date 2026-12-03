#!/usr/bin/env python3
"""Run the perf-cpu profile on native Release builds in an interleaved comparison."""
import argparse
from contextlib import ExitStack
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from bench import (capture, git_output, interleaved_schedule, judge_metric, resolve_commit,
                   write_json)
from verify import Runner, VerificationError, digest, load_registry, plan, run_lease


ROOT = Path(__file__).resolve().parents[1]
PROBES = (
    "crates/game-host/src/neutral_tests.rs",
    "examples/bench/s3_ecs_cost.rs",
    "crates/project-g1/src/tests.rs",
)
SIDES = ("baseline", "candidate")
ROUNDS = 5
TOOLING = (
    "scripts/perf_cpu.py", "scripts/verify.py", "scripts/verification.json",
    "scripts/bench.py", "scripts/review_snapshot.py",
)


def tooling():
    return {"head": resolve_commit("HEAD"), "files": {name: digest(ROOT / name) for name in TOOLING}}


def detached(root, ref, stack):
    git_output(ROOT, "worktree", "add", "--detach", str(root), ref)
    stack.callback(git_output, ROOT, "worktree", "remove", "--force", str(root))
    return root


def overlay(args, refs, roots, output):
    if not args.instrument_from:
        return None
    reference = resolve_commit(args.instrument_from)
    for name in SIDES:
        if git_output(ROOT, "diff", "--name-only", reference, refs[name], "--", *PROBES):
            raise VerificationError(f"{name} has different probe inputs from {reference}")
    patch = subprocess.check_output(
        ["git", "diff", "--no-color", "--no-ext-diff", "--binary",
         reference, "--", *PROBES], cwd=ROOT)
    if not patch:
        raise VerificationError("No measurement emitter overlay in the tooling checkout")
    path = output / "probe-emitters.patch"
    path.write_bytes(patch)
    for root in dict.fromkeys(roots.values()):
        subprocess.run(["git", "apply", "--check", str(path)], cwd=root, check=True)
        subprocess.run(["git", "apply", str(path)], cwd=root, check=True)
    return {"reference": reference, "sha256": hashlib.sha256(patch).hexdigest(),
            "affected_files": PROBES}


def prepare(root, target, folder, temp, data, selected):
    folder.mkdir()
    runner = Runner(root, data, selected, folder, temp)
    runner.env["CARGO_TARGET_DIR"] = str(target)
    runner.prepare()
    products = {}
    for step in selected["steps"]:
        artifact = runner.artifact(step)
        original = Path(artifact["path"])
        saved = folder / (step["id"] + original.suffix)
        shutil.copy2(original, saved)
        if digest(saved) != artifact["sha256"]:
            raise VerificationError(f"Copied executable changed for {step['id']}")
        products[step["id"]] = {**artifact, "retained": str(saved)}
    return runner, products


def measure(runner, label, output):
    offset = len(runner.commands)
    steps, failed = runner.run(require_capabilities=True)
    write_json(output / (label + ".json"), {
        "steps": steps, "commands": runner.commands[offset:], "passed": not failed,
    })
    if failed or any(step["status"] != "passed" for step in steps):
        raise VerificationError(f"Performance pass failed: {label}")
    return {step["id"] + "/" + name: value for step in steps
            for name, value in step["metrics"].items()}


def compare_metrics(runs, gates):
    if any(run.keys() != gates.keys() for series in runs.values() for run in series):
        raise VerificationError("Performance inventory differs between runs")
    return {key: judge_metric("timing", *[[run[key] for run in runs[side]] for side in SIDES],
                              blocking=(mode == "blocking"))
            for key, mode in gates.items()}


def score(output, runners, gates):
    runs = {side: [] for side in SIDES}
    for side in SIDES:
        measure(runners[side], f"prewarm-{side}", output)
    rows = {}
    for session in (1, 2):
        for side, index in interleaved_schedule(ROUNDS, candidate_first=(session == 2)):
            label = f"session-{session}-{index:02}-{side}"
            print(label, flush=True)
            runs[side].append(measure(runners[side], label, output))
        rows = compare_metrics(runs, gates)
        if not any(row["blocking"] and row["borderline"] for row in rows.values()):
            break
    return rows, session


def compare(args):
    if args.instrument_from and args.candidate is None:
        raise VerificationError("Emitter overlays require a committed candidate and disposable worktrees")
    tooling_before = tooling()
    data, steps = load_registry(ROOT / "scripts/verification.json")
    selected = plan(data, steps, args.profile)
    gates = {step["id"] + "/" + metric: mode for step in selected["steps"]
             for metric, mode in step["perf_metrics"].items()}
    output = args.output.resolve()
    output.mkdir(parents=True)
    work = ROOT / "work"
    work.mkdir(exist_ok=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    candidate = resolve_commit(args.candidate or "HEAD")
    refs = {"baseline": resolve_commit(args.compare) if args.compare else candidate,
            "candidate": candidate}
    with run_lease(work / "verification/launcher.lock"), ExitStack() as stack:
        # One copy of each committed source except the live candidate in ordinary A/B.
        temp = Path(stack.enter_context(TemporaryDirectory(prefix="pc-", dir=work)))
        candidate_root = detached(temp / "c", candidate, stack) if args.candidate else ROOT
        roots = {"baseline": detached(temp / "b", refs["baseline"], stack) if args.compare else candidate_root,
                 "candidate": candidate_root}
        clean = {name: capture(root) for name, root in roots.items()}
        instruments = overlay(args, refs, roots, output)
        measured = {name: capture(root) for name, root in roots.items()}
        for name in SIDES:
            write_json(output / f"{name}-source.json", measured[name])
        runners, products = {}, {}
        try:
            for name in SIDES:
                if args.same_build and name == "candidate":
                    runners[name], products[name] = runners["baseline"], products["baseline"]
                else:
                    root = roots[name]
                    (root / "work").mkdir(exist_ok=True)
                    scratch = Path(stack.enter_context(TemporaryDirectory(prefix="cpu-", dir=root / "work")))
                    runners[name], products[name] = prepare(
                        root, target if args.same_build else target / ("b" if name == "baseline" else "c"),
                        output / name, scratch, data, selected)
            if len({runner.toolchain for runner in runners.values()}) != 1:
                raise VerificationError("Sides used different native toolchains")
            rows, sessions = score(output, runners, gates)
            integrity = {
                "tooling": tooling_before == tooling(),
                "sources": all(capture(root)["source_digest"] == measured[name]["source_digest"]
                               for name, root in roots.items()),
                "executables": all(
                    digest(artifact[path]) == artifact["sha256"] for side in products.values()
                    for artifact in side.values() for path in ("path", "retained")
                ),
            }
            passing = {"same"} if args.same_build else {"same", "better"}
            accepted = all(integrity.values()) and all(
                row["verdict"] in passing for row in rows.values() if row["blocking"]
            )
            write_json(output / "comparison.json", {
                "accepted": accepted, "mode": "A/A" if args.same_build else "A/B",
                "rounds_per_side": ROUNDS * sessions, "repeated_on_border": sessions == 2,
                "integrity": integrity, "tooling": tooling_before,
                "toolchain": runners["baseline"].toolchain,
                "machine": {"os": platform.platform(), "architecture": platform.machine(),
                            "cpu": platform.processor(), "logical_processors": os.cpu_count()},
                "source_before_overlay": {
                    name: {"head": source["head"], "source_digest": source["source_digest"]}
                    for name, source in clean.items()
                },
                "measured": {name: source["source_digest"] for name, source in measured.items()},
                "emitter_overlay": instruments, "products": products, "metrics": rows,
            })
            lines = ["| Metric | Base | Candidate | Change | Tolerance | Verdict |",
                     "| --- | ---: | ---: | ---: | ---: | --- |"]
            for key, row in rows.items():
                role = "" if row["blocking"] else " (tracked)"
                lines.append(f"| {key} | {row['baseline_median']:.4f} | {row['candidate_median']:.4f} | "
                             f"{row['change_percent']:+.2f}% | {row['tolerance_percent']:.2f}% | "
                             f"{row['verdict']}{role} |")
            (output / "comparison.md").write_text("\n".join(lines) + "\n", encoding="utf-8")
            print("ACCEPTED" if accepted else "REJECTED", output / "comparison.md", flush=True)
            return 0 if accepted else 1
        finally:
            for name, runner in runners.items():
                write_json(output / f"{name}-commands.json", runner.commands)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--compare", metavar="BASE")
    mode.add_argument("--same-build", action="store_true")
    parser.add_argument("--candidate", metavar="REF")
    parser.add_argument("--profile", choices=("perf-cpu", "perf-cpu-custom"), default="perf-cpu")
    parser.add_argument("--instrument-from", metavar="REF",
                        help="Apply the same emitter-only overlay to two matching pre-profile probe sources")
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        return compare(args)
    except (VerificationError, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"perf-cpu: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
