"""Run or re-summarize the MF-3b.1 matched S2 probe."""
import argparse
import hashlib
import json
import math
import platform
import statistics
import subprocess
from pathlib import Path


WORKLOADS = ("idle", "combat")
MODES = ("off", "tare", "timed")
ORDERS = (
    ("off", "tare", "timed"),
    ("tare", "timed", "off"),
    ("timed", "off", "tare"),
)
PHASES = ("tick", "host_overhead", "render")
ARPG_COMPONENTS = {"arpg_actor", "arpg_health", "arpg_ai", "arpg_melee", "arpg_obstacle", "arpg_portal"}
DENOMINATOR = {"tick": "tick_ns", "host_overhead": "host_step_ns", "render": "render_ns"}


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def run(editor, output):
    receipt = {
        "editor_sha256": sha256(editor),
        "source_head": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "rustc": subprocess.check_output(["rustc", "-vV"], text=True).strip(),
        "order": [],
    }
    for index, order in enumerate(ORDERS, 1):
        for workload in WORKLOADS:
            for mode in order:
                name = f"{workload}-{index}-{mode}"
                receipt["order"].append(name)
                print(name, flush=True)
                with (output / f"{name}.log").open("x", encoding="utf-8") as log:
                    subprocess.run(
                        [str(editor), "--mf-hot-path-probe", str(output / name), workload, mode],
                        stdout=log, stderr=subprocess.STDOUT, check=True,
                    )
    (output / "protocol.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


def load(output, workload, index, mode):
    path = output / f"{workload}-{index}-{mode}" / "probe.json"
    data = json.loads(path.read_text(encoding="utf-8"))
    assert data["workload"] == workload and data["mode"] == mode, path
    assert len(data["samples"]) == 240, path
    assert len(data["enemy_ids"]) == 20, path
    assert all(sample["sampled_objects"] == 20 for sample in data["samples"]), path
    return data


def stats(values):
    return {
        "mean": statistics.mean(values),
        "p95": sorted(values)[math.ceil(len(values) * 0.95) - 1],
    }


def counts(data, phase):
    return [
        {site: (item["calls"], item.get("payloads", 0)) for site, item in row[phase].items()}
        for row in data["samples"]
    ]


def section(rounds, phase, site):
    def means(run, item):
        return statistics.mean(
            row[phase].get(site, {}).get(item, 0) for row in run["samples"]
        )

    pairs = []
    for runs in rounds:
        calls = means(runs["timed"], "calls")
        tare = means(runs["tare"], "ns")
        measured = means(runs["timed"], "ns")
        adjusted = measured - tare
        denom = statistics.mean(row[DENOMINATOR[phase]] for row in runs["off"]["samples"])
        pair = {
            "calls_per_tick_or_frame": calls,
            "tare_ns": tare,
            "timed_ns": measured,
            "adjusted_ns": adjusted,
            "share_percent": 100 * adjusted / denom,
        }
        if site in ARPG_COMPONENTS:
            pair["serde_payloads_per_tick_or_frame"] = means(runs["timed"], "payloads")
        pairs.append(pair)

    adjusted = [pair["adjusted_ns"] for pair in pairs]
    tare = [pair["tare_ns"] for pair in pairs]
    floor = max(max(adjusted) - min(adjusted), max(tare) - min(tare))
    return {
        "rounds": pairs,
        "median_adjusted_ns": statistics.median(adjusted),
        "median_share_percent": statistics.median(pair["share_percent"] for pair in pairs),
        "empirical_floor_ns": floor,
        "above_empirical_floor": min(adjusted) > floor,
    }


def summarize(output):
    result = {}
    identity_fields = (
        "fixture_sha256", "model_sha256", "adapter", "state_sha256", "system_states_sha256",
        "event_trace_sha256", "events", "rapier_rows_at_end", "presentation", "enemy_ids", "resolution",
        "timestep_hz", "startup_warmup_frames",
    )
    for workload in WORKLOADS:
        rounds = [
            {mode: load(output, workload, index, mode) for mode in MODES}
            for index in range(1, len(ORDERS) + 1)
        ]
        reference = rounds[0]["off"]
        for runs in rounds:
            for mode, run in runs.items():
                for field in identity_fields:
                    assert run[field] == reference[field], (workload, mode, field)
            for phase in PHASES:
                assert counts(runs["tare"], phase) == counts(runs["timed"], phase), (workload, phase)
                assert all(not row for row in counts(runs["off"], phase)), (workload, phase)

        result[workload] = {
            **{field: reference[field] for field in identity_fields},
            "whole_phase_ns": [
                {
                    mode: {
                        key: stats([row[key] for row in run["samples"]])
                        for key in ("tick_ns", "host_step_ns", "render_ns", "animation_enrich_ns")
                    }
                    for mode, run in runs.items()
                }
                for runs in rounds
            ],
            "sections": {
                phase: {
                    site: section(rounds, phase, site)
                    for site in sorted({site for row in reference_rows(rounds, phase) for site in row})
                }
                for phase in PHASES
            },
        }
    return result


def reference_rows(rounds, phase):
    return (row[phase] for runs in rounds for row in runs["timed"]["samples"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--editor", type=Path, help="Omit to only summarize existing samples.")
    args = parser.parse_args()
    output = args.output.resolve(strict=True)
    if args.editor:
        run(args.editor.resolve(strict=True), output)
    result = summarize(output)
    (output / "summary.json").write_text(
        json.dumps(result, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
