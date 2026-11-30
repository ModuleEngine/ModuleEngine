"""Compare matched MF-0.3 Release captures and keep all run medians."""
import argparse
import json
from pathlib import Path
from statistics import median

METRICS = (
    "frame_ms", "enrich_animated_items_ns", "retained_upload_bytes",
    "expanded_full_snapshots", "sampled_objects", "mesh_upload_bytes",
    "instance_upload_bytes", "material_row_upload_bytes",
)


def same_inputs(baseline: dict, candidate: dict) -> bool:
    return (
        {key: value for key, value in baseline.items() if key != "runs"}
        == {key: value for key, value in candidate.items() if key != "runs"}
        and len(baseline["runs"]) == len(candidate["runs"]) == 3
        and {run["adapter"] for run in baseline["runs"]}
        == {run["adapter"] for run in candidate["runs"]}
        and all(
            len(run["samples"]) == baseline["measured_frames_per_run"]
            for run in baseline["runs"] + candidate["runs"]
        )
    )


def run_medians(report: dict, metric: str) -> list[float]:
    return [median(sample[metric] for sample in run["samples"]) for run in report["runs"]]


def spread(samples: list[float]) -> float:
    center = median(samples)
    return (max(samples) - min(samples)) / center if center else 0.0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
    candidate = json.loads(args.candidate.read_text(encoding="utf-8"))
    matched = same_inputs(baseline, candidate)
    metrics = {}
    for metric in METRICS:
        base = run_medians(baseline, metric)
        next_ = run_medians(candidate, metric)
        metrics[metric] = {
            "baseline_run_medians": base, "candidate_run_medians": next_,
            "baseline_median": median(base), "candidate_median": median(next_),
            "baseline_spread": spread(base), "candidate_spread": spread(next_),
        }
    frame = metrics["frame_ms"]
    tolerance = max(0.05, 2 * frame["baseline_spread"])
    stable = frame["baseline_spread"] <= 0.05 and frame["candidate_spread"] <= 0.05
    frame_gate = frame["candidate_median"] <= frame["baseline_median"] * (1 + tolerance)
    same_work = all(
        len({sample["sampled_objects"] for run in report["runs"] for sample in run["samples"]}) == 1
        and all(sample["sampled_objects"] == 20 for run in report["runs"] for sample in run["samples"])
        for report in (baseline, candidate)
    )
    passed = matched and stable and frame_gate and same_work
    print(json.dumps({
        "baseline": str(args.baseline), "candidate": str(args.candidate),
        "same_inputs": matched, "stable_frame_medians": stable,
        "same_animation_load": same_work, "frame_budget_passed": frame_gate,
        "relative_frame_tolerance": tolerance, "metrics": metrics, "passed": passed,
    }, indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
