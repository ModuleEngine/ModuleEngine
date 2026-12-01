"""Run the paired Release R1.4 and R1.9 probes for MF-3b.2."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory

from bench import capture, git_output, judge_metric, native_host, resolve_commit, write_json


TESTS = {
    "r14": ("module-engine-host", "neutral_tests::r14_s3_tick_cost"),
    "r19": ("module-engine-core", "world::s3_cost::s3_motion_update_cost"),
}
R14_LINE = re.compile(
    r"\b(\d+) entities, (\d+) writes: fixed tick ([\d.]+)/([\d.]+) us, "
    r"GameHost::step ([\d.]+)/([\d.]+) us \(mean/p95\)$"
)
STATISTICS = ("mean", "p95")
SCORED_R19 = ("fixture_tick", "individual_motion_updates")
ROUNDS = 5
ROOT = Path(__file__).resolve().parent.parent


def measurements(probe, output):
    rows = {}
    if probe == "r14":
        for line in output.splitlines():
            if match := R14_LINE.search(line):
                entities, writes, tick_mean, tick_tail, host_mean, host_tail = match.groups()
                group = f"{entities}-entities/{writes}-writes"
                rows[f"{group}/fixed_tick"] = (float(tick_mean), float(tick_tail))
                rows[f"{group}/host_step"] = (float(host_mean), float(host_tail))
        required = {f"{count}-entities/{writes}-writes/{boundary}"
                    for count in (200, 2000, 10000) for writes in (0, 2)
                    for boundary in ("fixed_tick", "host_step")}
    else:
        for line in output.splitlines():
            if '"operation":' not in line:
                continue
            row = json.loads(line[line.index("{"):])
            if "operation" in row:
                if len(row["samples_us"]) != 240 or row["updates_per_batch"] != 1000:
                    raise ValueError("Unexpected R1.9 workload")
                rows[row["operation"]] = (row["mean_us"], row["p95_us"])
        required = set(SCORED_R19)
    if not required <= rows.keys():
        raise ValueError(f"Incomplete {probe} report: {sorted(required - rows.keys())}")
    return {f"{probe}/{name}/{stat}": value for name, result in rows.items()
            for stat, value in zip(STATISTICS, result)}


def build(root, folder, targets, host):
    folder.mkdir()
    executables = {}
    for probe, (package, _) in TESTS.items():
        messages = folder / f"{probe}-build.jsonl"
        with messages.open("wb") as stdout, (folder / f"{probe}-build.log").open("wb") as stderr:
            subprocess.run(
                ["cargo", "test", "--offline", "--locked", "--release", "--target", host,
                 "--target-dir", str(targets), "-p", package, "--lib", "--no-run",
                 "--message-format=json"], cwd=root, stdout=stdout, stderr=stderr, check=True
            )
        binaries = [
            Path(event["executable"]) for event in map(json.loads, messages.read_text(encoding="utf-8").splitlines())
            if event.get("reason") == "compiler-artifact" and event.get("executable")
            and event["profile"]["test"] and event["target"]["name"] == package.replace("-", "_")
        ]
        if len(binaries) != 1:
            raise ValueError(f"Expected one Release test executable for {package}: {binaries}")
        exe = folder / (probe + binaries[0].suffix)
        shutil.copy2(binaries[0], exe)
        executables[probe] = exe
    return executables


def measure(sides, output, sequence, rounds):
    for number in range(ROUNDS):
        for name in sequence:
            root, binaries = sides[name]
            trial = {}
            for probe, exe in binaries.items():
                path = output / f"{len(rounds[name]):02}-{name}-{probe}.log"
                label = TESTS[probe][1]
                with path.open("xb") as log:
                    subprocess.run(
                        [str(exe), label, "--exact", "--ignored", "--nocapture", "--test-threads=1"],
                        cwd=root, stdout=log, stderr=subprocess.STDOUT, check=True
                    )
                trial.update(measurements(probe, path.read_text(encoding="utf-8")))
            rounds[name].append(trial)
        print(f"Round {number + 1} complete ({', '.join(sequence)})", flush=True)


def judge(rounds):
    runs = [*rounds["baseline"], *rounds["candidate"]]
    keys = runs[0].keys()
    if any(row.keys() != keys for row in runs):
        raise ValueError("Probe metrics differ between processes")
    return {key: judge_metric("timing",
                              [row[key] for row in rounds["baseline"]],
                              [row[key] for row in rounds["candidate"]],
                              key.startswith("r14/") or key.split("/")[1] in SCORED_R19)
            for key in sorted(keys)}


def compare(baseline, output):
    baseline = resolve_commit(baseline)
    _, host = native_host()
    work = ROOT / "work"
    work.mkdir(exist_ok=True)
    targets = Path(os.environ["CARGO_TARGET_DIR"]).resolve() / "paired-cpu"
    with TemporaryDirectory(prefix="mf-typed-columns-", dir=work) as temp:
        baseline_root = Path(temp) / "base"
        git_output(ROOT, "worktree", "add", "--detach", str(baseline_root), baseline)
        try:
            roots = {"baseline": baseline_root, "candidate": ROOT}
            sources = {name: capture(root) for name, root in roots.items()}
            for name, source in sources.items():
                write_json(output / f"{name}-source.json", source)
            sides = {name: (root, build(root, output / name, targets / name, host))
                     for name, root in roots.items()}
            binary_hashes = {
                name: {probe: sha256(exe.read_bytes()).hexdigest() for probe, exe in executables.items()}
                for name, (_, executables) in sides.items()
            }
            rounds = {"baseline": [], "candidate": []}
            # One representative pass per side to warm the executable and disk.
            for root, binaries in sides.values():
                for probe, exe in binaries.items():
                    subprocess.run([str(exe), TESTS[probe][1], "--exact", "--ignored",
                                    "--test-threads=1"], cwd=root, check=True)
            measure(sides, output, ("baseline", "candidate"), rounds)
            rows = judge(rounds)
            repeated = any(row["blocking"] and row["borderline"] for row in rows.values())
            if repeated:
                measure(sides, output, ("candidate", "baseline"), rounds)
                rows = judge(rounds)
            for name, root in roots.items():
                if capture(root)["source_digest"] != sources[name]["source_digest"]:
                    raise ValueError(f"{name} sources changed during measurement")
            passed = all(row["verdict"] not in ("worse", "missing") for row in rows.values() if row["blocking"])
            for name, (_, executables) in sides.items():
                for probe, exe in executables.items():
                    if sha256(exe.read_bytes()).hexdigest() != binary_hashes[name][probe]:
                        raise ValueError(f"{name} {probe} executable changed during measurement")
            write_json(output / "comparison.json", {
                "passed": passed, "repeated_on_border": repeated, "rounds_per_side": len(rounds["baseline"]),
                "host": host, "rustc": subprocess.check_output(["rustc", "-vV"], text=True).strip(),
                "head": {name: source["head"] for name, source in sources.items()},
                "source_digest": {name: source["source_digest"] for name, source in sources.items()},
                "binary_sha256": binary_hashes,
                "metrics_us": rows
            })
            return 0 if passed else 1
        finally:
            git_output(ROOT, "worktree", "remove", "--force", str(baseline_root))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    args.output.mkdir()
    raise SystemExit(compare(args.baseline, args.output.resolve()))
