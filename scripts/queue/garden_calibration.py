"""Frame-count R / gated I calibration on one reference Player; pinned Windows queue use only.

Imports the existing launcher lazily so pure schedule/analysis tests need no
Windows desktop. No activation, input, new capture, or baseline modification.
"""
import json
import math
import os
from pathlib import Path
import sys


def schedule():
    return [("warm-R", "R"), ("warm-I", "I")] + [
        (f"pair-{i}-{label}", label)
        for i in range(5) for label in ("RI" if i % 2 == 0 else "IR")]


def percentile(values, fraction):
    if not values or any(not math.isfinite(v) or v <= 0 for v in values):
        raise ValueError("Missing or invalid positive timing samples")
    ordered = sorted(values)
    return ordered[max(0, math.ceil(len(ordered) * fraction) - 1)]


def metrics(report):
    """Only intervals between new completed source frames within ticks 61..300.

    Observation is Player consumption, not OS display. GPU elapsed and full
    worker CPU cost are not inferred from these timestamps.
    """
    rows = report["presentation_samples"]
    ticks = [r["metadata"]["provenance"]["current_tick"] for r in rows]
    if not any(t <= 60 for t in ticks) or not any(t > 300 for t in ticks):
        raise ValueError("Missing completed-frame boundaries around 61..300")
    selected = [r for r, tick in zip(rows, ticks) if 61 <= tick <= 300]
    result = {}
    for key, field in (("producer_interval", "completed_since_start_ms"),
                       ("observation_interval", "observed_since_start_ms")):
        values = [b[field] - a[field] for a, b in zip(selected, selected[1:])]
        result[key] = {name: percentile(values, q) for name, q in
                       (("p50_ms", .5), ("p95_ms", .95), ("p99_ms", .99), ("max_ms", 1))}
        result[key].update(samples=len(values), over_144_fraction=sum(v > 1000/144 for v in values)/len(values),
                           over_60_fraction=sum(v > 1000/60 for v in values)/len(values))
    sims, callbacks = report["simulation_tick_samples"], report["callback_period_samples_ms"]
    if len(sims) != len(callbacks):
        raise ValueError("Unaligned callback samples")
    values = [v for tick, v in zip(sims, callbacks) if 61 <= tick <= 300]
    result["callback_interval"] = {name: percentile(values, q) for name, q in
                                   (("p50_ms", .5), ("p95_ms", .95), ("p99_ms", .99), ("max_ms", 1))}
    return result


def verdict(trials, judge):
    comparisons = {}
    for kind in ("producer_interval", "observation_interval", "callback_interval"):
        for stat in ("p50_ms", "p95_ms", "p99_ms"):
            values = {side: [trials[f"pair-{i}-{side}"]["metrics"][kind][stat] for i in range(5)]
                      for side in "RI"}
            comparisons[f"{kind}.{stat}"] = judge("timing", values["R"], values["I"], True)
    return dict(metrics=comparisons, accepted=all(
        row["verdict"] in ("same", "better") and row.get("borderline") is False
        for row in comparisons.values()))


def execute(stand, bins, base, out, work, summary, session):
    seed = stand.quiet_seed(base / "content", out, stand.isolated(work / "sound"))
    quiet = out / "quiet"
    summary["seed_sha256"] = stand.digest(seed)
    canonical = None
    reports = {}
    for name, side in schedule():
        session.confirm()
        summary["active_trial"] = name
        stand.write(out / "summary.json", summary)
        report, record = stand.benchmark(side, bins, out / name, work / name, quiet)
        # Save returned observations before any eligibility assertion fails.
        summary["trials"][name] = dict(side=side, analysis=record)
        stand.write(out / "summary.json", summary)
        stand.require(record["conditions_met"], "Lost focus, visibility or tempo: " + name)
        rows = report["input_replay"]["committed"][:300]
        stand.check_reactions(rows)
        if canonical is None:
            canonical = report
        comparison = stand.compare(canonical, report, stand.TRACK.read_bytes(), 300)
        summary["trials"][name].update(metrics=metrics(report), comparison=comparison)
        reports[name] = report
        stand.write(out / "summary.json", summary)
    return reports


def main(out):
    import native_garden_stand as stand
    sys.path.insert(0, str(stand.ROOT / "scripts"))
    from bench import judge_metric
    work = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"]).resolve()
    queue, job = work.parent.parent, int(work.name)
    stand.require(work.drive.upper() == "E:" and work.parent.name == "work"
                  and out == queue / "results" / str(job) / "artifacts/native-garden-reference"
                  and not out.exists(), "New isolated queue result on E required")
    head, source = stand.git("rev-parse", "HEAD"), os.environ["MODULE_ENGINE_QUEUE_SOURCE"]
    base = stand.previous(queue / "results", job, "native-garden-package", "native-garden", head, source)
    bins = stand.pair(base)
    stand.C.windll.user32.SetProcessDpiAwarenessContext(stand.C.c_void_p(-4))
    stand.free(work, 12)
    out.mkdir()
    summary = dict(version=1, stage="reference-calibration", head=head, source_digest=source,
                   package_job=int(base.parents[1].name), package_head=stand.read(base / "inputs.json")["commit"],
                   schedule=schedule(), max_player_windows=12, recording_sha256=stand.TAPE,
                   tick_interval=[61, 300], trials={}, completed=False, calibration_accepted=False,
                   original_R_modified=False, transfer_to_IA_accepted=False,
                   scope="R/I clean CPU producer/consumption and callback timing only; no images or OS scanout",
                   unavailable=["OS-displayed FPS", "input-to-display latency", "per-tick full CPU cost", "GPU elapsed", "pixel parity"],
                   stop_on="Any launch, input/outcome, focus/visibility, coverage or tempo failure; no retries",
                   judgement="Existing Bench judge_metric on five run p50/p95/p99; missing, inconclusive or borderline blocks calibration")
    stand.write(out / "inputs.json", summary)
    stand.write(out / "summary.json", summary)
    try:
        with stand.WaitingWindow(out, job) as session:
            execute(stand, bins, base, out, work, summary, session)
        summary["judgement_result"] = verdict(summary["trials"], judge_metric)
        summary["completed"] = True
        summary["calibration_accepted"] = summary["judgement_result"]["accepted"]
        stand.require(summary["calibration_accepted"], "R/I timing calibration worse, missing, inconclusive or borderline")
    except Exception as exc:
        summary["failure"] = str(exc)
        raise
    finally:
        try:
            summary["inputs_unchanged"] = stand.pair(base) == bins
        except Exception as exc:
            summary["inputs_unchanged"] = False
            summary["integrity_failure"] = str(exc)
        if not summary["inputs_unchanged"]:
            summary["calibration_accepted"] = False
        stand.write(out / "summary.json", summary)
        stand.require(summary["inputs_unchanged"], "Calibration package changed")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
