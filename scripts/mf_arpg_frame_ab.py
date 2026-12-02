"""Compare fixed-tick ArpgFrame work on the two animated S2 workloads."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess

from bench import capture, git_output, judge_metric, native_host, resolve_commit, write_json
from mf_hot_path import ORDERS, WORKLOADS, load, section, sha256, stats, summarize


ROOT = Path(__file__).resolve().parent.parent
IDENTITY = (
    "fixture_sha256", "model_sha256", "enemy_ids", "adapter", "timestep_hz",
    "startup_warmup_frames", "resolution", "events", "event_trace_sha256",
    "state_sha256", "system_states_sha256", "rapier_rows_at_end", "presentation",
)
PHASES = ("tick_ns", "host_step_ns", "render_ns")
EDGES = ("arpg_frame_clone", "arpg_frame_decode", "arpg_frame_encode")
SIDES = ("baseline", "candidate")
ROUNDS = 5


def build(root, folder, target, host):
    folder.mkdir()
    with (folder / "build.log").open("xb") as log:
        subprocess.run(
            ["cargo", "build", "--offline", "--locked", "--release", "-p", "module-engine-editor",
             "--bin", "module-engine-editor", "--features", "mf-hot-path-probe", "--target", host,
             "--target-dir", str(target)],
            cwd=root, stdout=log, stderr=subprocess.STDOUT, check=True,
        )
    name = "module-engine-editor.exe" if os.name == "nt" else "module-engine-editor"
    exe = folder / name
    shutil.copy2(target / host / "release" / name, exe)
    return exe


def trial(side, target, workload, index, mode):
    root, executable, cargo_target = side
    name = f"{workload}-{index}-{mode}"
    print(target.name, name, flush=True)
    env = {
        **os.environ,
        "MODULE_ENGINE_RESOURCE_ROOT": str(root),
        "CARGO_TARGET_DIR": str(cargo_target),
    }
    with (target / (name + ".log")).open("xb") as log:
        subprocess.run(
            [str(executable), "--mf-hot-path-probe", str(target / name), workload, mode],
            cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT, check=True,
        )


def measure(sides, output, first, last, reverse=False, workloads=WORKLOADS):
    for index in range(first, last + 1):
        # In the first three pairs rotate tare/timed/off as in the original probe.
        modes = ORDERS[index - 1] if index <= len(ORDERS) else ("off",)
        order = SIDES[::-1] if reverse else SIDES
        for workload in workloads:
            for mode in modes:
                for name in order:
                    trial(sides[name], output / name, workload, index, mode)
                base, candidate = (load(output / name, workload, index, mode) for name in SIDES)
                mismatches = [field for field in IDENTITY if base[field] != candidate[field]]
                if mismatches:
                    raise ValueError(f"Unmatched {workload}-{index}-{mode}: {', '.join(mismatches)}")


def score(output, previous=None, repeat=()):
    results = {}
    for workload in WORKLOADS:
        if previous is not None and workload not in repeat:
            results[workload] = previous[workload]
            continue
        rounds = ROUNDS if previous is None else 2 * ROUNDS
        reference = load(output / SIDES[0], workload, 1, "off")
        samples = {}
        for name in SIDES:
            runs = [load(output / name, workload, index, "off") for index in range(1, rounds + 1)]
            if any(run[field] != reference[field] for run in runs for field in IDENTITY):
                raise ValueError(f"Unmatched {workload} fixture, event trace or state on {name}")
            samples[name] = {
                key: [stats([sample[key] for sample in run["samples"]]) for run in runs]
                for key in PHASES
            }
        results[workload] = {
            f"{key}/{metric}": judge_metric(
                "timing", [row[metric] for row in samples[SIDES[0]][key]],
                [row[metric] for row in samples[SIDES[1]][key]], True,
            )
            for key in PHASES for metric in ("mean", "p95")
        }
    return results


def conversion_cost(output):
    for name in SIDES:
        summarize(output / name)  # Also checks matched workloads and timer counts within each side.
    result = {}
    for workload in WORKLOADS:
        reference = load(output / SIDES[0], workload, 1, "off")
        result[workload] = {}
        for name in SIDES:
            rounds = [
                {mode: load(output / name, workload, i, mode) for mode in order}
                for i, order in enumerate(ORDERS, 1)
            ]
            if any(run[field] != reference[field] for pair in rounds
                   for run in pair.values() for field in IDENTITY):
                raise ValueError(f"Probe modes differ on {workload}/{name}")
            expected = (3, 3, 2) if name == "baseline" else (0, 1, 1)
            for pair in rounds:
                for sample in pair["timed"]["samples"]:
                    calls = tuple(sample["tick"].get(site, {}).get("calls", 0) for site in EDGES)
                    if calls != expected:
                        raise ValueError(f"Unexpected ArpgFrame tick paths on {workload}/{name}: {calls}")
            result[workload][name] = {
                phase: {site: section(rounds, phase, site) for site in EDGES}
                for phase in ("tick", "host_overhead", "render")
            }
    return result


def compare(output, baseline_ref):
    baseline = resolve_commit(baseline_ref)
    rustc, host = native_host()
    work = ROOT / "work"
    # Uncached Custom build-script names contain a generation and two hashes.
    # Keep the per-side targets as short as the single-side Windows probe.
    targets = dict(zip(SIDES, (work / "b", work / "c"), strict=True))
    if any(target.exists() for target in targets.values()):
        raise ValueError("Use a fresh verification checkout for the paired target directories")
    checkout = work / "mf34-base"
    work.mkdir(exist_ok=True)
    git_output(ROOT, "worktree", "add", "--detach", str(checkout), baseline)
    try:
        roots = dict(zip(SIDES, (checkout, ROOT)))
        before = {name: capture(root) for name, root in roots.items()}
        sides = {}
        for name, root in roots.items():
            target = targets[name]
            sides[name] = (root, build(root, output / name, target, host), target)
        hashes = {name: sha256(exe) for name, (_, exe, _) in sides.items()}
        for name in SIDES:
            write_json(output / f"{name}-source.json", before[name])

        measure(sides, output, 1, ROUNDS)
        timings = score(output)
        repeat = [workload for workload, rows in timings.items() if any(row["borderline"] for row in rows.values())]
        if repeat:
            measure(sides, output, ROUNDS + 1, 2 * ROUNDS, reverse=True, workloads=repeat)
            timings = score(output, timings, repeat)
        conversions = conversion_cost(output)
        intact = all(
            capture(root)["source_digest"] == before[name]["source_digest"] and sha256(exe) == hashes[name]
            for name, (root, exe, _) in sides.items()
        )
        accepted = intact and all(
            row["verdict"] in ("same", "better") for rows in timings.values() for row in rows.values()
        )
        write_json(output / "comparison.json", {
            "passed": accepted, "host": host, "rustc": rustc, "borderline_repeats": repeat,
            "head": {name: document["head"] for name, document in before.items()},
            "source_digest": {name: document["source_digest"] for name, document in before.items()},
            "binary_sha256": hashes,
            "timings_ns": timings, "arpg_frame_probe_ns": conversions,
        })
        return 0 if accepted else 1
    finally:
        git_output(ROOT, "worktree", "remove", "--force", str(checkout))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--baseline", required=True)
    args = parser.parse_args()
    args.output.mkdir()
    raise SystemExit(compare(args.output.resolve(), args.baseline))
