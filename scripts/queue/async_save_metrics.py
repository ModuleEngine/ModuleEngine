"""Read-only comparison of real synchronous and acknowledged background saves."""
import hashlib
import json
import math
from statistics import median

TICKS = tuple(range(61, 272, 30))
TAPE_SHA = "fc238fef9888efc28cf62b14c155e66e5396373a99585fec39c9a2451bd5a03f"
SYNC, BACKGROUND = (False, False), (True, False)
SYNC_TRACE, BACKGROUND_TRACE = (False, True), (True, True)
ROLES = {"a1": SYNC, "a2": SYNC, "b": BACKGROUND, "at": SYNC_TRACE, "bt": BACKGROUND_TRACE}
# Each physical run belongs to exactly two comparisons. A1 and A2 are
# independent launches, never two labels on a shared baseline process.
GROUPS = {
    "aa": ("a1", "a2"),
    "ab": ("a1", "b"),
    "observe-a": ("a2", "at"),
    "observe-b": ("b", "bt"),
    "traced": ("at", "bt"),
}
METRICS = ("step", "save_step", "other_step", "new_frames")
PERCENTILES = ("p50", "p95", "p99")
PAIRS = 50
DESIGN = "first-seed-blocks-v2"


def require(value, message):
    if not value:
        raise ValueError(message)


def launching_window(waiting, foreground, find):
    """Compare each foreground sample against a fresh enumeration, never a stale list."""
    initial = foreground()
    matches = find()
    require(len(matches) <= 1, "Ambiguous benchmark window")
    require(initial in (waiting, None, 0, *matches), "Unexpected foreground before enumeration")
    latest = foreground()
    if latest != initial:
        # A new Player can become visible during EnumWindows. Keep both
        # checks, including a second PID and title check after that handoff.
        matches = find()
        require(len(matches) <= 1, "Ambiguous benchmark window after handoff")
        require(latest in (waiting, None, 0, *matches), "Unexpected foreground after handoff")
    return matches[0] if matches else None


def recording():
    segments = [{"ticks": 60}]
    for i, _ in enumerate(TICKS):
        action = "g1.play" if i == 0 else "g1.north" if i % 2 else "g1.restart"
        segments.extend([{"ticks": 1, "actions": [action]}, {"ticks": 29}])
    segments.append({"ticks": 3300})
    return dict(version=1, entity=900001, segments=segments)


def orders():
    """One excluded pilot pair followed by complete, time-local five-run blocks."""
    yield "pilot-0-left", *SYNC_TRACE
    yield "pilot-0-right", *BACKGROUND_TRACE
    roles = tuple(ROLES)
    # Ten Williams rows per cycle. Rotate the starting role across cycles.
    for block in range(PAIRS):
        row = (0, 1, 4, 2, 3)
        start = block + block // (2 * len(roles))
        for offset in (reversed(row) if block % 2 else row):
            role = roles[(start + offset) % len(roles)]
            yield f"{role}-{block}", *ROLES[role]


def sides(trials, group):
    return tuple([trials[f"{role}-{i}"] for i in range(PAIRS)] for role in GROUPS[group])


def chronology(trials):
    """Expose time drift without rescaling, dropping or regrouping any measurements."""
    timeline = []
    previous = None
    for label, background, trace in orders():
        run = trials[label]
        begin, end = run["parent_start_ns"], run["exit_seen_ns"]
        require((run["background"], run["trace"]) == (background, trace)
                and 0 < begin < end and (previous is None or previous < begin),
                "Overlapping, mislabelled or reordered Player observations")
        timeline.append(dict(label=label, parent_start_ns=begin, exit_seen_ns=end,
                             gap_before_ns=None if previous is None else begin-previous,
                             other_step_p95_ms=run["other_step"]["p95"],
                             submission_interval_p95_ms=run["new_frames"]["p95"]))
        previous = end
    return timeline


def stats(values):
    values = sorted(values)
    n = len(values)
    require(n and all(math.isfinite(v) and v >= 0 for v in values), "Invalid metric")
    return dict(n=n, p50=median(values), p95=values[math.ceil(.95 * n)-1],
                p99=values[math.ceil(.99 * n)-1], maximum=values[-1],
                over144=sum(v*144 > 1000 for v in values)/n,
                over60=sum(v*60 > 1000 for v in values)/n)


def saved(status, background, trace, final_sha):
    require(status["mode"] == ("background" if background else "sync") and status["enabled"]
            and status["requests"] == status["writes"] == len(TICKS)
            and not status["last_error"] and not status["write_blocked"], "Wrong publication result")
    if background:
        require(not status["pending"] and not status["unsaved"] and not status["queue_len"]
                and status["running"] is None
                and status["published_revision"] == status["current_revision"] == len(TICKS)
                and status["published_ticket"] == status["latest_ticket"] == len(TICKS),
                "Only a current published revision is a valid result")
    if not trace:
        require("save_trace" not in status, "Unexpected observer")
        return []
    rows = status["save_trace"]
    require(len(rows) == len(TICKS), "Missing save records")
    hashes = []
    for i, row in enumerate(rows, 1):
        duration = row["accepted_to_publication_ms"]
        require(duration is not None and math.isfinite(duration) and duration >= 0
                and row["attempt"] == 1 and not row["retry"]
                and math.isfinite(row["serialize_ms"]) and row["serialize_ms"] >= 0,
                "Missing first-attempt save measurements")
        require(row["ticket"] == i and row["revision"] == i and row["bytes_complete"]
                and row["snapshot_count"] == 1
                and row["outcome"] == "published", "Missing or stale recorded publication")
        data = bytes.fromhex(row["bytes_hex"])
        require(len(data) == row["snapshot_bytes"] and json.loads(data)["format_version"] == 1,
                "Invalid versioned G1 payload")
        hashes.append(hashlib.sha256(data).hexdigest())
    require(hashes[-1] == final_sha, "Final profile differs from last serialized bytes")
    return hashes


def frame_gaps(samples, start, end):
    times = [s["since_start_ms"] for s in samples if s["new_game_frame"]]
    require(times and times[0] < start < end < times[-1] and
            all(b > a for a, b in zip(times, times[1:])), "Cannot bracket the comparison")
    inside = [t for t in times if start <= t <= end]
    require(len(inside) >= 2, "No fresh frame intervals")
    return times, stats([b-a for a, b in zip(inside, inside[1:])])


def service_polls(report, trace):
    """Elapsed inside poll_services only. No addition to the step_budget interval."""
    if not trace:
        require("worker_service_polls" not in report, "Unexpected service observer")
        return None
    measure = report["worker_service_polls"]
    data = measure["trace"]
    rows = data["committed_ticks"]
    require(measure["is_full_worker_cpu"] is False and data["dropped_ticks"] == 0
            and len(rows) >= 300 and measure["final_game_tick"] == len(rows)
            and len({r["epoch"] for r in rows}) == 1, "Missing poll coverage or changed epoch")
    calls, elapsed = 0, 0.0
    costs = []
    for i, row in enumerate(rows, 1):
        n, ms = row["cumulative_calls"], row["cumulative_ms"]
        require(row["tick"] == i and n > calls and math.isfinite(ms) and ms >= elapsed,
                "Non-monotonic service report")
        costs.append(ms - elapsed)
        calls, elapsed = n, ms
    require(math.isfinite(data["elapsed_ms"]) and data["elapsed_ms"] >= elapsed
            and data["calls"] >= calls, "Invalid final poll counters")
    return dict(measured_ms=sum(costs[60:300]), by_step=stats(costs[60:300]),
                calls=rows[299]["cumulative_calls"] - rows[59]["cumulative_calls"],
                final_tail_ms=data["elapsed_ms"] - elapsed, final_tail_calls=data["calls"] - calls)


def analyze(report, background, trace, final_sha):
    win = report["window_swapchain"]
    progress = report["simulation_progress"]
    require(report["complete"] and report["measurement_valid"] and report["timing_data_valid"]
            and report["preset_output_valid"] and report["physical_resolution_met"]
            and report["measured_requested"] == 2400 and report["warmup_completed"] == 30
            and report["user_input_frames"] == report["error_frames"] == 0
            and report["effective_present_mode"] == "Immediate"
            and report["presentation_pacing"] == "uncapped" and not report["native_vsync_requested"]
            and not report["frame_profiling"] and not win["software_present_worker_requests"]
            and report["gui_graphics"]["backend"] == "Vulkan"
            and "4080 SUPER" in report["gui_graphics"]["adapter_name"]
            and "4080 SUPER" in report["vulkan_device"], "Invalid hardware, input or run")
    replay = report["input_replay"]
    require(replay["sha256"] == TAPE_SHA and replay["complete_prefix"]
            and report["minimum_replay_tick"] == 315 and replay["through_tick"] >= 315
            and abs(progress["fixed_step_seconds"] - 1/60) < 1e-9
            and .95 <= progress["game_seconds_per_wall_second"] <= 1.05, "Replay coverage or pace")
    events = replay["committed"][:300]
    require([r["tick"] for r in events] == list(range(1, 301)) and
            [r["tick"] for r in events if "g1.save" in r["events"]] == list(TICKS),
            "Unexpected accepted steps or save ticks")
    services = report["service_diagnostics_final"]
    audio = services["audio.wav"]
    require(audio["played"] > 0 and audio["rendered_blocks"] > 0 and not audio["output_error"]
            and audio["music_volume"] == audio["sfx_volume"] == 0, "Unexpected test mixer")
    status = services["persistence.json"]
    hashes = saved(status, background, trace, final_sha)
    steps = report["worker_steps"][60:300]
    require(len(steps) == 240 and all(s and s["tick"] == tick and s["duration_ms"] > 0
            for tick, s in enumerate(steps, 61)), "Incomplete full worker measurements")
    start, end = steps[0]["start_ms"], steps[-1]["start_ms"] + steps[-1]["duration_ms"]
    require(.95 <= 1000*(239/60)/(end-start) <= 1.05, "Incorrect fixed-step pace in measured interval")
    times, intervals = frame_gaps(win["samples"], start, end)
    frames = report["presentation_samples"]
    ticks = [p["metadata"]["provenance"]["current_tick"] for p in frames]
    require(ticks and min(ticks) < 61 and max(ticks) > 300, "Missing completed frames around interval")
    groups = {}
    for s in steps:
        if s["tick"] not in TICKS:
            continue
        lo = s["start_ms"]
        hi = lo + s["duration_ms"]
        gaps = [b-a for a, b in zip(times, times[1:]) if a < hi and b > lo]
        groups[s["tick"]] = dict(step_ms=s["duration_ms"], longest_overlap_ms=max(gaps, default=None),
                                 observed_completions=ticks.count(s["tick"]))
    return dict(background=background, trace=trace, first_300=events, saved=hashes, final=final_sha,
                game_seconds_per_wall_second=progress["game_seconds_per_wall_second"],
                new_frames=intervals, saves=groups, poll_services=service_polls(report, trace),
                step=stats([r["duration_ms"] for r in steps]),
                save_step=stats([r["step_ms"] for r in groups.values()]),
                other_step=stats([r["duration_ms"] for r in steps if r["tick"] not in TICKS]),
                phases=status.get("save_trace") and
                [{k: v for k, v in row.items() if k != "bytes_hex"} for row in status["save_trace"]])


def same_input(reference, run):
    require(run["first_300"] == reference["first_300"] and run["final"] == reference["final"],
            "Outcomes or final profile differ")
    if run["trace"]:
        require(run["saved"] == reference["saved"] and len(run["saved"]) == 8,
                "Different serialization at a matched tick")


def event_pairs(trials, judge_metric):
    """Keep a Play, each restart, and each move separate even when all write one slot."""
    results = {}
    for index, tick in enumerate(TICKS):
        pairs = results[tick] = {}
        for group in GROUPS:
            a, b = sides(trials, group)
            values = {}
            for key in ("step_ms", "longest_overlap_ms"):
                x = [r["saves"][tick][key] for r in a]
                y = [r["saves"][tick][key] for r in b]
                require(all(v is not None for v in x+y), "Unbracketed step")
                delta = [right-left for left, right in zip(x, y)]
                values[key] = dict(judge_metric("time", x, y, True),
                                   paired_change_ms=delta, median_change_ms=median(delta))
            if group == "traced":
                for key in ("serialize_ms", "accepted_to_publication_ms"):
                    x = [r["phases"][index][key] for r in a]
                    y = [r["phases"][index][key] for r in b]
                    values[key] = dict(sync_ms=x, background_ms=y,
                                       paired_change_ms=[right-left for left, right in zip(x, y)])
            pairs[group] = values
        for key in ("step_ms", "longest_overlap_ms"):
            noise = max(abs(d) for group in ("aa", "observe-a", "observe-b")
                        for d in pairs[group][key]["paired_change_ms"])
            pairs["ab"][key]["largest_control_ms"] = noise
            pairs["ab"][key]["outside_control"] = all(
                d < -noise for d in pairs["ab"][key]["paired_change_ms"])
    return results


def compare(trials, judge_metric):
    require([(label, run["background"], run["trace"]) for label, run in trials.items()]
            == list(orders()), "Incomplete, reordered or mislabelled series")
    result = {}
    for group in GROUPS:
        result[group] = metrics = {}
        left, right = sides(trials, group)
        for key in METRICS:
            for pct in PERCENTILES:
                a = [v[key][pct] for v in left]
                b = [v[key][pct] for v in right]
                diff = [y-x for x, y in zip(a, b)]
                metrics[key+"_"+pct] = dict(judge_metric("time", a, b, True),
                    change_ms=median(b)-median(a), paired_median_ms=median(diff),
                    paired_change_ms=diff, spread_ms=[max(a)-min(a), max(b)-min(b)],
                    resolution_ms=max(map(abs, diff)) if group == "aa" else
                    result["aa"][key+"_"+pct]["resolution_ms"])
    result["by_tick"] = event_pairs(trials, judge_metric)
    return result


def review_metrics(metrics):
    """Explain the gate. A valid run or an empty issue list cannot authorize a merge."""
    categories = {"game": ("ab", "traced"), "repeatability": ("aa",),
                  "instrumentation": ("observe-a", "observe-b")}
    keys = {f"{metric}_{pct}" for metric in METRICS for pct in PERCENTILES}
    require(set(metrics) == set(GROUPS) | {"by_tick"}, "Missing comparison group")
    summary = {}
    for category, groups in categories.items():
        issues = []
        for group in groups:
            require(set(metrics[group]) == keys, "Missing comparison metric")
            for name, row in metrics[group].items():
                require(row["blocking"] and len(row["baseline"]) == len(row["candidate"]) == PAIRS,
                        "Unexpected metric scope or sample count")
                if row["verdict"] not in ("same", "better") or row["borderline"]:
                    issues.append(dict(group=group, metric=name, verdict=row["verdict"],
                                       borderline=row["borderline"], change_ms=row["change_ms"],
                                       paired_median_ms=row["paired_median_ms"]))
        summary[category] = dict(required=len(groups)*len(keys), issues=issues)
    return dict(design=DESIGN, pairs_per_group=PAIRS, comparisons=summary,
                blocked=any(item["issues"] for item in summary.values()),
                save_events_per_run=len(TICKS), save_step_p95_p99_are_maxima=True)
