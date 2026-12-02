"""Reproduce the timing summary from the opt-in R6.1 acceptance samples."""
import argparse
import json
import platform
import statistics
import subprocess
from pathlib import Path

from mf_hot_path import ORDERS, section, sha256, stats


IDENTITY = ("state", "projectile_contacts", "projectiles", "simulation_hz", "warmup_ticks")
RAPIER = {
    "rapier_space_clone",
    "rapier_body_read", "rapier_body_decode",
    "rapier_collider_read", "rapier_collider_decode",
    "rapier_joint_read", "rapier_joint_decode",
    "rapier_body_typed_read", "rapier_collider_typed_read",
    "typed_projection_decode",
}


def summarize(output, optimized=False):
    modes = [mode for order in ORDERS for mode in order]
    runs = []
    for index, mode in enumerate(modes, 1):
        document = json.loads((output / f"run-{index}.json").read_text(encoding="utf-8"))
        if (document["mode"] != mode or document["run"] != index or document["projectiles"] != 32
                or document["projectile_contacts"] <= 0 or document["warmup_ticks"] != 15
                or len(document["ticks"]) != 120 or len(document["physics_step_ns"]) != 120):
            raise ValueError(f"Incomplete CCD run {index}")
        runs.append(document)

    reference = runs[0]
    motion = [sample["moving_existing_projectiles"] for sample in reference["ticks"]]
    if min(motion) <= 0:
        raise ValueError("The fixture did not demonstrate continuing projectile movement")
    for run in runs:
        if any(run[field] != reference[field] for field in IDENTITY):
            raise ValueError("Probe mode changed the workload result")
        if [sample["moving_existing_projectiles"] for sample in run["ticks"]] != motion:
            raise ValueError("Probe mode changed projectile movement")

    rounds = []
    for offset in range(0, len(runs), 3):
        round_runs = runs[offset:offset + 3]
        rounds.append({
            run["mode"]: {"samples": [
                {"tick_ns": tick["tick_ns"], "tick": {
                    site: {"calls": calls, "ns": ns}
                    for site, (calls, ns) in tick["sections"].items() if site in RAPIER
                }}
                for tick in run["ticks"]
            ]} for run in round_runs
        })
        check_coverage(rounds[-1], optimized)

    totals = []
    for run in runs:
        phases = {"physics_step_ns": run["physics_step_ns"],
                  **{key: [tick[key] for tick in run["ticks"]] for key in ("tick_ns", "host_step_ns")}}
        totals.append({"run": run["run"], "mode": run["mode"], **{
            name: {**stats(values), "max": max(values)} for name, values in phases.items()
        }})
    sections = {site: section(rounds, "tick", site) for site in sorted(RAPIER)}
    sections["rapier_space_clone"]["median_share_of_physics_step_percent"] = (
        100 * sections["rapier_space_clone"]["median_adjusted_ns"]
        / statistics.median(row["physics_step_ns"]["mean"] for row in totals if row["mode"] == "off")
    )
    return {
        "optimized": optimized,
        "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "target": "x86_64-pc-windows-msvc",
        "platform": platform.platform(),
        "rustc": subprocess.check_output(["rustc", "-vV"], text=True).strip(),
        "fixture_sha256": sha256(output / "fixture.json"),
        "executable_sha256": sha256(output / "module-engine-physics-probe.exe"),
        "measurements_per_run": 120,
        "moves_existing_projectiles_per_tick": {"min": min(motion), "max": max(motion)},
        **{field: reference[field] for field in IDENTITY if field != "state"},
        "sections": sections,
        "runs": totals,
    }


def check_coverage(round_runs, optimized):
    def calls(sample, tag):
        return sample["tick"].get(tag, {}).get("calls", 0)

    clones = 0
    for off, tare, timed in zip(*(round_runs[mode]["samples"] for mode in ("off", "tare", "timed"))):
        counts = {site: row["calls"] for site, row in timed["tick"].items()}
        if (off["tick"] or counts != {site: row["calls"] for site, row in tare["tick"].items()}
                or any(calls(timed, f"rapier_{key}_read") != calls(timed, f"rapier_{key}_decode")
                       for key in ("body", "collider", "joint"))):
            raise ValueError(f"Unmatched CCD probe coverage: {counts}")
        clones += calls(timed, "rapier_space_clone")
        for key, expected in (("body", 53), ("collider", 60)):
            wire = calls(timed, f"rapier_{key}_decode")
            native = calls(timed, f"rapier_{key}_typed_read")
            if (wire, native) != ((0, expected) if optimized else (expected, 0)):
                raise ValueError(f"Unexpected solver decode and lookup path: {counts}")
        if optimized and calls(timed, "typed_projection_decode") != 2:
            raise ValueError(f"Expected to decode only the two reinserted projectile values: {counts}")
        if not optimized and calls(timed, "rapier_space_clone") != 1:
            raise ValueError(f"Expected one baseline Space copy per tick: {counts}")
    if optimized and clones != 15:
        raise ValueError(f"Expected one checkpoint per eight accepted ticks; saw {clones} copies")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--optimized", action="store_true", help="Require named native reads and periodic copies.")
    args = parser.parse_args()
    with (args.output / "summary.json").open("x", encoding="utf-8") as stream:
        json.dump(summarize(args.output, args.optimized), stream, indent=2)
        stream.write("\n")
