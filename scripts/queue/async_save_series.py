"""Compare two launch modes of the exact same sealed G1 Player in one queue job."""
from pathlib import Path
import ctypes
import json
import os
import shutil
import sys

from async_save_metrics import (DESIGN, GROUPS, TAPE_SHA, analyze, chronology, compare, orders,
                                recording, review_metrics, same_input)
from async_save_package import isolated, inventory, job_paths
from async_save_window import WaitingWindow, monitor
from first_slots import owned_save, saved_win
from mf72_player_ab import digest, git, read, require, verified_manifest, write

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from bench import judge_metric


def delivery(root, work):
    head = git("rev-parse", "HEAD")
    source = os.environ["MODULE_ENGINE_QUEUE_SOURCE"]
    for previous in sorted((d for d in (root / "results").iterdir()
                            if d.name.isdecimal() and int(d.name) < int(work.name)),
                           key=lambda d: int(d.name), reverse=True):
        out = previous / "artifacts/async-save-package"
        if not (out / "summary.json").is_file() or not (previous / "report.json").is_file():
            continue
        r = read(previous / "report.json")
        if r["commit"] != head or r["status"] != "passed" or r["check"] != "async-save-package":
            continue
        req = read(previous / "request.json")
        report = read(out / "summary.json")
        require(out.resolve(strict=True) == out and r["id"] == req["id"] == report["job"] == int(previous.name)
                and r["token"] == req["token"] and r["author"] == req["author"] == "async-saves"
                and req["commit"] == report["commit"] == head and report["passed"]
                and source == r["source_digest_after"] == r["source_digest_before"] == report["source"],
                "Incomplete package binding")
        require(inventory(out / "package") == report["package"] and inventory(out / "quiet") == report["quiet"],
                "Delivery or quiet seed changed")
        verified_manifest(out / "package")
        return out, report
    raise RuntimeError("Require a verified async-save-package on this exact revision")


def eligible_window(report, launch):
    hints = report["window_visible_samples"]
    sims = report["simulation_tick_samples"]
    samples = launch["observations"]
    require(samples and len(hints) == len(sims) == report["measured_completed"]
            and report["focused_frames"] >= sum(61 <= t <= 300 for t in sims)
            and not any(h is False and 61 <= t <= 300 for h, t in zip(hints, sims)),
            "Negative or missing window evidence")
    # Report directory creation precedes the window, which precedes the actor.
    # Advance the conservative lower bound only while the directory is absent.
    last = max(report["window_swapchain"]["samples"][-1]["since_start_ms"],
               report["presentation_samples"][-1]["observed_since_start_ms"])
    latest_origin = launch["report_seen_ms"] - last
    end = report["worker_steps"][299]
    upper = latest_origin + end["start_ms"] + end["duration_ms"]
    lower = launch.get("before_report_dir_ms", 0.) + report["worker_steps"][60]["start_ms"]
    require(samples[0][0] <= lower and samples[-1][0] >= upper
            and all(0 < b[0] - a[0] <= 100 for a, b in zip(samples, samples[1:])),
            "Window ownership observations do not bracket the steps")
    return dict(peak_working_set_bytes=max(r[1] for r in samples),
                peak_private_samples_bytes=max(r[2] for r in samples), os_display_measured=False)


def trial(out, work, source, session, label, background, tracing):
    require(shutil.disk_usage(work).free >= 8 * 1024**3, "Insufficient safety reserve")
    folder = out / label
    folder.mkdir()
    package = source / "package"
    state = folder / "profile"
    shutil.copytree(source / "quiet", state)
    env = isolated(work / label)
    env.update(MODULE_ENGINE_BENCHMARK_REPLAY=str(out / "first-seed.json"),
               MODULE_ENGINE_BENCHMARK_FRAMES="2400", MODULE_ENGINE_BENCHMARK_PROFILING="off",
               MODULE_ENGINE_BENCHMARK_MIN_TICK="315",
               MODULE_ENGINE_BENCHMARK_ARM="automatic",
               MODULE_ENGINE_BENCHMARK_SAVE_TRACE="1" if tracing else "0")
    exe = package / "Player.exe"
    args = [exe, "--benchmark-preset", folder / "report", "--state-root", state]
    if background:
        args.append("--async-saves")
    record = dict(exe=digest(exe), state=inventory(state), recording=digest(out / "first-seed.json"),
                  environment={k: v for k, v in env.items() if k.startswith("MODULE_ENGINE_BENCHMARK_")})
    require(record["recording"] == TAPE_SHA and record["state"] == inventory(source / "quiet")
            and record["exe"] == read(source / "summary.json")["package"]["Player.exe"],
            "Changed executable, input recording or profile")
    monitor(session, args, env, folder, record)
    report = read(folder / "report/native-frame-report.json")
    slot = owned_save(state)
    require(saved_win(read(slot)["data"]), "No published one-move victory")
    data = analyze(report, background, tracing, digest(slot))
    data.update(eligible_window(report, record), parent_start_ns=record["parent_start_ns"],
                exit_seen_ns=record["exit_seen_ns"])
    write(folder / "result.json", data)
    return data


def main(output):
    root, work, out = job_paths(output, "async-save-series", 24)
    source, package = delivery(root, work)
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    (out / "first-seed.json").write_bytes((json.dumps(recording(), indent=2) + "\n").encode())
    require(digest(out / "first-seed.json") == TAPE_SHA, "Recording encoded with unexpected bytes")
    plan = list(orders())
    write(out / "inputs.json", dict(package_job=package["job"], commit=package["commit"],
          source=package["source"], player=package["package"]["Player.exe"], design=DESIGN, orders=plan,
          groups=GROUPS, tape=TAPE_SHA, ticks=[61, 300], minimum_replay_tick=315,
          measurement="Application submissions, no OS scanout"))
    runs = {}
    with WaitingWindow(out, work.name) as session:
        for label, background, tracing in plan:
            print("Starting", label, flush=True)
            data = trial(out, work, source, session, label, background, tracing)
            if runs:
                same_input(runs["pilot-0-left"], data)
            runs[label] = data
            if label == "pilot-0-right":
                write(out / "preflight.json", dict(eligible=True, evidence=list(runs)))
    require(inventory(source / "package") == package["package"] and
            inventory(source / "quiet") == package["quiet"], "Changed sealed inputs")
    metrics = compare(runs, judge_metric)
    write(out / "summary.json", dict(trials=list(runs), metrics=metrics, complete=True,
                                    groups=GROUPS, chronology=chronology(runs),
                                    review=review_metrics(metrics), automatic_acceptance=False))


if __name__ == "__main__":
    main(sys.argv[1])
