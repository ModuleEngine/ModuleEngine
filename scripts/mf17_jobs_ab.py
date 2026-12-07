"""Paired Windows MF-1.7 checks using the existing S1-S3 and ARPG replay routes."""
import argparse
import json
from pathlib import Path
import statistics

from bench import (capture, git_output, native_host, provision_worktree, resolve_commit,
                   run_compare, stats, write_json)
from mf_arpg_frame_ab import IDENTITY, SIDES, build, trial
from mf_arpg_frame_s2 import mute_test_binary
from mf_hot_path import WORKLOADS, load, sha256


ROOT = Path(__file__).resolve().parent.parent
WINDOW_SCENES = ["S1", "S2", "S3"]
WORKER = Path("crates/game-host/src/game_worker.rs")
PLAYING_DEADLINE = b"""        let render_deadline = self.next_render;
"""
NEXT_DEADLINE = b"""        self.next_render = Some(next_presentation_deadline(
            self.next_render,
            Instant::now(),
            interval,
        ));
"""


def prepare_window(root, series, side, env):
    target = mute_test_binary(root, series, side, env)
    source = root / WORKER
    before = sha256(source)
    data = source.read_bytes()
    if data.count(PLAYING_DEADLINE) != 1 or data.count(NEXT_DEADLINE) != 1:
        raise ValueError(f"Cannot identify the Player presentation deadline on {side}")
    if b"const FIXED_DT: f64 = 1. / 60.;" not in data:
        raise ValueError(f"The fixed simulation step on {side} is not 60 Hz")
    # No future presentation deadline or rephase while the benchmark is playing.
    # Keep the ordinary fixed-tick clock, input, interpolation and GPU poll.
    source.write_bytes(data.replace(
        PLAYING_DEADLINE,
        b"        let render_deadline = if playing { None } else { self.next_render };\n",
    ).replace(NEXT_DEADLINE, b"""        self.next_render = Some(if playing {
            Instant::now()
        } else {
            next_presentation_deadline(self.next_render, Instant::now(), interval)
        });
"""))
    write_json(series / f"{side}-presentation-fixture.json", {
        "file": WORKER.as_posix(), "original_sha256": before,
        "prepared_sha256": sha256(source), "playing_frame_cap": None, "tick_hz": 60,
    })
    return target


def describe(samples):
    summary = stats(samples)
    return {**summary, "median_ms": statistics.median(samples)} if summary else None


def timing_record(path, scene):
    name = "native-frame-report.json" if scene in ("S1", "S2") else "scene.json"
    raw_path = path / name
    raw = json.loads(raw_path.read_bytes())
    vsync_key = "native_vsync_requested" if scene in ("S1", "S2") else "gui_vsync"
    if (raw[vsync_key] is not False or raw["effective_present_mode"] != "Immediate"
            or not raw["frame_profiling"]):
        raise ValueError(f"Expected Immediate presentation and frame timings in {raw_path}")

    if scene in ("S1", "S2"):
        start = raw["presentation_samples"][0]["observed_since_start_ms"]
        times = [sample["since_start_ms"] for sample in raw["window_swapchain"]["samples"]
                 if sample["new_game_frame"] and sample["since_start_ms"] >= start]
        intervals = [right - left for left, right in zip(times, times[1:])]
        observations = raw["presentation_samples"]
        rate = raw["simulation_progress"]["game_seconds_per_wall_second"]
        if not 0.9 <= rate <= 1.1:
            raise ValueError(f"Unexpected simulation progression in {raw_path}: {rate}")
        fields = ("cpu_extract_ms", "cpu_record_ms", "cpu_submit_ms")
        profiles = [row["timings"] for row in observations if row.get("timings") is not None]
        cpu = [sum(row[key] for key in fields) for row in profiles
               if all(row.get(key) is not None for key in fields)]
        cpu_scope = "Game render CPU extraction, recording and submission, excluding the fixed tick"
        interval_scope = "CPU observations of successful queue_present with a new game frame"
    else:
        observations = raw["samples"]
        cpu = [row["cpu_fixture_frame_ms"] for row in observations]
        intervals = [row["frame_interval_ms"] for row in observations if row["frame_interval_ms"] > 0]
        cpu_scope = "S3 tick, scene update and CPU submission of the fixture frame"
        interval_scope = "S3 accepted frame callbacks in the hardware window"
        rate = None
    gpu = [row["timings"]["gpu"]["graph_ms"] for row in observations
           if row.get("timings") and (row["timings"].get("gpu") or {}).get("status") == "available"]
    if not cpu or not gpu or not intervals or min(intervals) <= 0:
        raise ValueError(f"Missing CPU, GPU or distinct frame samples in {raw_path}")
    return {
        "cpu_ms": describe(cpu),
        "cpu_scope": cpu_scope,
        "fixed_tick_cpu_ms": describe([row["timings"]["cpu_tick_ms"] for row in observations
                                       if row.get("timings") and row["timings"].get("cpu_tick_ms") is not None]),
        "gpu_graph_ms": describe(gpu),
        "adapter": raw.get("renderer_device") or raw.get("adapter"),
        "effective_present_mode": raw["effective_present_mode"],
        "new_frame_interval_ms": describe(intervals),
        "new_frame_interval_scope": interval_scope,
        "exceeded_frame_budget_fraction": {
            str(fps): sum(value > 1000 / fps for value in intervals) / len(intervals)
            for fps in (144, 60)
        },
        "simulation_game_seconds_per_wall_second": rate,
    }


def window(output, baseline):
    result = run_compare(output, baseline, "HEAD", 5, WINDOW_SCENES,
                         vsync=False, profiling=True, prepare_build=prepare_window)
    runs, missing = {}, {}
    for pass_dir in sorted(output.glob("session-*/run-*")):
        for scene in WINDOW_SCENES:
            case = pass_dir / scene
            if not case.is_dir():
                continue
            name = str(case.relative_to(output))
            try:
                runs[name] = timing_record(case, scene)
            except (IndexError, KeyError, OSError, TypeError, ValueError) as error:
                missing[name] = str(error)
    write_json(output / "window-capacity.json", {"runs": runs, "missing": missing})
    if not runs or missing:
        print("Paired window series has missing capacity evidence; see window-capacity.json", flush=True)
        return 1
    return result


def replay(output, baseline):
    rustc, host = native_host()
    work = ROOT / "work"
    work.mkdir(exist_ok=True)
    checkout = work / "mf17-base"
    git_output(ROOT, "worktree", "add", "--detach", str(checkout), resolve_commit(baseline))
    try:
        provision_worktree(checkout)
        roots = {"baseline": checkout, "candidate": ROOT}
        targets = {"baseline": work / "b", "candidate": work / "c"}
        source = {name: capture(root) for name, root in roots.items()}
        sides, hashes = {}, {}
        for name in SIDES:
            root, target = roots[name], targets[name]
            exe = build(root, output / name, target, host)
            sides[name] = (root, exe, target)
            hashes[name] = sha256(exe)
            write_json(output / f"{name}-source.json", source[name])
        results = {}
        for workload in WORKLOADS:
            for name in SIDES:
                trial(sides[name], output / name, workload, 1, "off")
            before, after = (load(output / name, workload, 1, "off") for name in SIDES)
            fields = {key: {"baseline": before[key], "candidate": after[key]}
                      for key in IDENTITY}
            results[workload] = fields
        intact = all(capture(root)["source_digest"] == source[name]["source_digest"]
                     and sha256(exe) == hashes[name]
                     for name, (root, exe, _) in sides.items())
        passed = intact and all(pair["baseline"] == pair["candidate"]
                                for fields in results.values() for pair in fields.values())
        write_json(output / "comparison.json", {
            "passed": passed, "host": host, "rustc": rustc,
            "head": {name: document["head"] for name, document in source.items()},
            "source_digest": {name: document["source_digest"] for name, document in source.items()},
            "binary_sha256": hashes, "workloads": results,
        })
        return 0 if passed else 1
    finally:
        git_output(ROOT, "worktree", "remove", "--force", str(checkout))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("check", choices=("window", "replay"))
    parser.add_argument("--baseline", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    args.output.mkdir()
    check = {"window": window, "replay": replay}[args.check]
    return check(args.output.resolve(), args.baseline)


if __name__ == "__main__":
    raise SystemExit(main())
