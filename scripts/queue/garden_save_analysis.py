"""Fail-closed paired save-cost analysis. No acceptance or causality by itself."""
import argparse
import bisect
import hashlib
import json
import math
from pathlib import Path
from garden_save_binding import validate_binding
from garden_save_probe import no_reparse

SAVE_TICKS = [61, 91, 121, 151, 181, 211, 241, 271]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def percentile(values, fraction):
    values = sorted(values)
    return values[max(0, math.ceil(len(values) * fraction) - 1)] if values else None


def stats(values):
    return {"count": len(values), "p50_ms": percentile(values, .5),
            "p95_ms": percentile(values, .95), "p99_ms": percentile(values, .99),
            "max_ms": max(values) if values else None}


def validate(trace, schedule):
    require(trace.get("schema") == 1 and trace.get("observation") is True
            and trace.get("overflow") is False, "Missing/disabled/overflowed trace")
    require(trace.get("mode") in ("disk", "memory"), "Unknown diagnostic mode")
    saves = [r for r in trace["rows"] if r.get("kind") == "save_bytes"]
    require(len(schedule) == len(saves) == 8, "Exactly eight individually validated saves required")
    output = []
    for i, (row, expected) in enumerate(zip(saves, schedule)):
        require(row["tick"] == expected["tick"] and row["events"] == expected["events"],
                f"Save {i}: action/tick mismatch")
        require(isinstance(row["bytes"], list) and row["bytes"] and
                all(type(b) is int and 0 <= b <= 255 for b in row["bytes"]), "Invalid raw save bytes")
        raw = bytes(row["bytes"])
        envelope = json.loads(raw)
        require(envelope.get("format_version") == 1 and "data" in envelope, "Invalid envelope")
        output.append({"index": i, "tick": row["tick"], "events": row["events"],
                       "sha256": hashlib.sha256(raw).hexdigest(), "byte_count": len(raw)})
    publications = [r["tick"] for r in trace["rows"] if r.get("kind") == "publication"]
    require(publications == [r["tick"] for r in output], "Missing/reordered publication acknowledgments")
    for r in trace["rows"]:
        if r.get("kind") == "span":
            require(type(r["start_ns"]) is int and type(r["end_ns"]) is int
                    and 0 <= r["start_ns"] <= r["end_ns"], "Invalid interval")
    steps = [r for r in trace["rows"] if r.get("kind") == "step"]
    require(all(r["ok"] is True and r["tick"] == r["before_tick"] + 1 for r in steps),
            "Failed or unconfirmed worker step")
    ticks = [r["tick"] for r in steps]
    require(ticks and 1 <= ticks[0] <= 61 and ticks[-1] >= 300
            and all(tick == ticks[0] + i for i, tick in enumerate(ticks)),
            "Missing/reordered/repeated confirmed step in 61–300")
    return output


def phase_rows(trace):
    result = {}
    for r in trace["rows"]:
        if r.get("kind") == "span":
            result.setdefault((r["tick"], r["phase"]), []).append(r)
    return result


def exclusive_ms(parent, children):
    """Subtract the UNION of contained child intervals, never nested totals twice."""
    intervals = sorted((max(parent["start_ns"], r["start_ns"]), min(parent["end_ns"], r["end_ns"]))
                       for r in children if parent["start_ns"] <= r["start_ns"] <= r["end_ns"] <= parent["end_ns"])
    used, end = 0, parent["start_ns"]
    for a, b in intervals:
        used += max(0, b - max(a, end))
        end = max(end, b)
    return (parent["end_ns"] - parent["start_ns"] - used) / 1e6


def analyze_pair(disk, memory, schedule, disk_file=None, completed_frame_ticks=None):
    d, m = validate(disk, schedule), validate(memory, schedule)
    require(disk["mode"] == "disk" and memory["mode"] == "memory", "Reversed pair")
    require(d == m, "Serialized bytes differ at one or more save events")
    if disk_file is not None:
        require(hashlib.sha256(Path(disk_file).read_bytes()).hexdigest() == d[-1]["sha256"],
                "Physical final save differs from captured publication bytes")
    dr, mr = phase_rows(disk), phase_rows(memory)
    physical = {"write_all", "sync_all", "close", "rename", "candidate_prepare", "candidate_cleanup"}
    # UI shutdown can follow a different number of committed idle ticks.
    # Validate the full save stream but pair only the predeclared interval.
    def paired_calls(rows):
        return {k: len(v) for k, v in rows.items() if 61 <= k[0] <= 300 and k[1] not in physical}

    require(paired_calls(dr) == paired_calls(mr), "Unexpected phase shape change")
    require(all(t in SAVE_TICKS for t, phase in dr if phase in physical),
            "Unexpected physical IO outside a save tick")
    require(not any(k[1] in physical for k in mr), "Physical IO executed in memory control")
    required_save = {"save_total", "ownership_validation", "publication_lock_wait", "observe_save",
                     "envelope_prepare", "serialize"}
    unresolved_locks = {}
    for t in [r["tick"] for r in d]:
        for side, source in (("disk", dr), ("memory", mr)):
            full = source.get((t, "worker_full_step"), [])
            require(len(full) == 1 and full[0]["end_ns"] > full[0]["start_ns"], "Missing/nonpositive confirmed full step")
            for phase in required_save | (physical if side == "disk" else set()):
                rows = source.get((t, phase), [])
                if (phase == "publication_lock_wait" and len(rows) == 1
                        and rows[0]["start_ns"] == rows[0]["end_ns"]):
                    # An uncontended acquisition can fit in one clock reading.
                    # Preserve the raw tie. Only adjacent, measured boundaries
                    # in this very save can delimit the unknown wait.
                    prev = source.get((t, "ownership_validation"), [])
                    follow = source.get((t, "observe_save"), [])
                    total = source.get((t, "save_total"), [])
                    require(len(prev) == len(follow) == len(total) == 1,
                            "Missing clock boundary for publication lock")
                    start, end = prev[0]["end_ns"], follow[0]["start_ns"]
                    require(total[0]["start_ns"] <= prev[0]["start_ns"] < start
                            <= rows[0]["start_ns"] <= end < follow[0]["end_ns"]
                            <= total[0]["end_ns"] and start < end,
                            "Unbounded publication lock reading")
                    unresolved_locks[t, side] = dict(start_ns=start, end_ns=end,
                                                    enclosing_ms=(end - start) / 1e6)
                    continue
                require(len(rows) == 1 and full[0]["start_ns"] <= rows[0]["start_ns"]
                        < rows[0]["end_ns"] <= full[0]["end_ns"], "Missing/empty/outside-step phase: " + side + "/" + phase)
    ticks = []
    for tick in range(61, 301):
        item = {"tick": tick, "save_indices": [r["index"] for r in d if r["tick"] == tick], "phases": {}}
        for phase in sorted({p for t, p in dr.keys() | mr.keys() if t == tick}):
            left, right = dr.get((tick, phase), []), mr.get((tick, phase), [])
            item["phases"][phase] = {"disk_ms": sum(r["end_ns"]-r["start_ns"] for r in left)/1e6,
                                    "memory_ms": sum(r["end_ns"]-r["start_ns"] for r in right)/1e6,
                                    "disk_calls": len(left), "memory_calls": len(right)}
        require(item["phases"].get("worker_full_step", {}).get("disk_calls") == 1
                and item["phases"]["worker_full_step"]["memory_calls"] == 1,
                f"Ambiguous full step for tick {tick}")
        for mode, source in (("disk", dr), ("memory", mr)):
            if (tick, mode) in unresolved_locks:
                wait = item["phases"]["publication_lock_wait"]
                wait[mode + "_ms"] = None
                wait[mode + "_clock_bounds"] = unresolved_locks[tick, mode]
            parent = source[(tick, "worker_full_step")][0]
            children = [row for (t, p), rows in source.items() if t == tick and p != "worker_full_step" for row in rows]
            item[mode + "_unattributed_ms"] = exclusive_ms(parent, children)
        item["completed_frame"] = ({mode: tick in completed_frame_ticks[mode] for mode in ("disk", "memory")}
                                   if completed_frame_ticks is not None else {"disk": None, "memory": None})
        ticks.append(item)
    return {"schema": 1, "scope": "diagnostic; paired elapsed differences are not isolated disk proof alone",
            "paired_ticks": [61, 300],
            "lock_wait_fully_resolved": not unresolved_locks,
            "unresolved_lock_waits": len(unresolved_locks),
            "last_confirmed_tick": {side: max(r["tick"] for r in trace["rows"] if r["kind"] == "step")
                                    for side, trace in (("disk", disk), ("memory", memory))},
            "saves": d, "ticks": ticks, "physical_final_bytes_verified": disk_file is not None,
            "limits": ["Tied clock readings leave lock time unknown inside the measured envelope. Never impute zero or add the envelope.",
                       "Memory control removes observe_save read and publication IO, retains serialization/state preparation.",
                       "Close timing does not imply durability; sync_all and rename are distinct.",
                       "Nested phase durations must not be summed; unattributed uses interval union.",
                       "Missing completed frame is unknown, never inferred from successful game step."]}


def read(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def event_names(row):
    names = row["events"]
    return names.split() if isinstance(names, str) else names


def load_case(folder, observation=True):
    folder = Path(folder)
    for path in (folder, folder / "report/native-frame-report.json", folder / "launch.json", folder / "save-trace.json", folder / "state"):
        no_reparse(path)
    report = read(folder / "report/native-frame-report.json")
    launch = read(folder / "launch.json")
    trace = read(folder / "save-trace.json")
    validate_binding(launch, trace, folder)
    claim = folder / ".save-probe-claim"
    no_reparse(claim)
    require(type(trace.get("pid")) is int and trace["pid"] > 0 and claim.read_text(encoding="utf-8") ==
            f"{launch['launch_id']}\n{trace['pid']}", "Missing/mismatched one-shot process claim")
    require(trace.get("observation") is observation and not trace.get("overflow", True), "Wrong observation mode")
    require(launch["mode"] == trace["mode"] and launch["observation"] is observation, "Launch/trace mismatch")
    require(report["input_replay"]["through_tick"] >= 300, "Incomplete replay coverage")
    require(report["input_replay"]["sha256"] == launch["replay_sha256"], "Actual replay bytes differ from launch")
    committed = [r for r in report["input_replay"]["committed"] if 1 <= r["tick"] <= 300]
    require([r["tick"] for r in committed] == list(range(1, 301)), "Missing/repeated committed tick")
    schedule = [{"tick": r["tick"], "events": event_names(r)} for r in committed if "g1.save" in event_names(r)]
    require([r["tick"] for r in schedule] == SAVE_TICKS, "Wrong save stimulus")
    series = [r for r in report["input_replay"]["worker"]["steps"] if 61 <= r["tick"] <= 300]
    steps = {r["tick"]: r["duration_ms"] for r in series}
    require(len(series) == len(steps) == 240 and list(steps) == list(range(61, 301))
            and all(math.isfinite(v) and v >= 0 for v in steps.values()), "Missing/invalid full worker timing")
    initial = launch["profile"]
    require(initial and all(isinstance(v, str) and len(v) == 64 for v in initial.values()), "Unpinned profile input")
    profile = folder / "state"
    for name in initial:
        require(not Path(name).is_absolute() and not any(p in ("", ".", "..") for p in name.replace("\\", "/").split("/")), "Unsafe profile inventory entry")
        no_reparse(profile / name)
    for item in profile.rglob("*"):
        no_reparse(item)
    slots = list(profile.rglob("slot-*.json"))  # first_slots.owned_save's exact ownership rule.
    require(len(slots) == 1, "Expected exactly one owned G1 slot")
    final = slots[0]
    if trace["mode"] == "memory":
        actual = {p.relative_to(profile).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                  for p in profile.rglob("*") if p.is_file() and p.name != ".garden-save-profile"}
        relative_lock = final.relative_to(profile).as_posix() + ".lock"
        if relative_lock not in initial and relative_lock in actual:
            require(actual[relative_lock] == hashlib.sha256(b"").hexdigest(), "Unexpected lease bytes")
            del actual[relative_lock]
        require(actual == initial, "Memory control changed physical profile input")
    frame_ticks = {r["metadata"]["provenance"]["current_tick"] for r in report["presentation_samples"]
                   if r.get("completed_since_start_ms") is not None}
    return {"report": report, "launch": launch, "trace": trace, "committed": committed,
            "schedule": schedule, "steps": steps, "final": final, "frame_ticks": frame_ticks}


def same_inputs(left, right):
    for key in ("diagnostic_exe_sha256", "replay_sha256", "profile"):
        require(left["launch"][key] == right["launch"][key], "Input provenance mismatch: " + key)
    require(left["committed"] == right["committed"], "Different accepted game outcomes")
    for key in ("effective_present_mode", "framebuffer_pixels_last", "renderer_device", "gui_graphics"):
        require(left["report"][key] == right["report"][key], "Different environment: " + key)


def submission_windows(report):
    """Associate worker steps with new submissions without inventing a display time."""
    if "window_swapchain" not in report:
        return None
    window = report["window_swapchain"]
    bindings = window["gpu_path_evidence"]["bindings"]
    times, sequences, exact = [], [], {}
    for sample in window["samples"]:
        if not sample["new_game_frame"]:
            continue
        key, seq, at = (sample[k] for k in ("payload_binding_id", "queue_present_seq", "since_start_ms"))
        require(type(key) is int and 0 < key <= len(bindings)
                and bindings[key-1]["binding_id"] == key, "Invalid frame binding")
        require(type(seq) is int and math.isfinite(at) and at >= 0
                and (not times or (seq > sequences[-1] and at >= times[-1])), "Invalid submission order")
        tick = bindings[key-1]["identity"]["provenance"]["current_tick"]
        exact.setdefault(tick, []).append(at)
        times.append(at)
        sequences.append(seq)

    windows = {}
    for step in report["input_replay"]["worker"]["steps"]:
        tick = step["tick"]
        if not 61 <= tick <= 300:
            continue
        start = step["start_ms"]
        end = start + step["duration_ms"]
        require(math.isfinite(start) and 0 <= start <= end and math.isfinite(end), "Invalid worker timing")
        hits = exact.get(tick, [])
        first, last = bisect.bisect_right(times, start), bisect.bisect_left(times, end)
        row = dict(exact_new_submissions=len(hits), first_exact_after_start_ms=hits[0]-start if hits else None,
                   longest_intersecting_gap_ms=None, gap_end_sequence=None)
        # A single gap can span several steps. Its sequence identifies it, so
        # callers can count it once. Do not assign its full length to an action.
        if 0 < first <= last < len(times):
            index = max(range(first, last + 1), key=lambda i: times[i] - times[i-1])
            row.update(longest_intersecting_gap_ms=times[index] - times[index-1],
                       gap_end_sequence=sequences[index])
        windows[str(tick)] = row
    return windows


def validate_pair(disk_folder, memory_folder):
    disk, memory = load_case(disk_folder), load_case(memory_folder)
    same_inputs(disk, memory)
    require(disk["schedule"] == memory["schedule"], "Different save actions")
    result = analyze_pair(disk["trace"], memory["trace"], disk["schedule"], disk["final"],
                          {"disk": disk["frame_ticks"], "memory": memory["frame_ticks"]})
    result["folders"] = {"disk": str(disk_folder), "memory": str(memory_folder)}
    result["submission_windows"] = {name: submission_windows(case["report"])
                                    for name, case in (("disk", disk), ("memory", memory))}
    result["worker_step_deltas_ms"] = {str(t): disk["steps"][t] - memory["steps"][t] for t in range(61, 301)}
    return result


def analyze(out):
    """Read five predeclared pairs per group; write diagnostic analysis.json."""
    out = Path(out)
    pilot = validate_pair(out / "pilot-disk", out / "pilot-memory")
    pairs, observation, observation_windows = [], [], []
    baseline = load_case(out / "pilot-disk")
    for i in range(5):
        d, m = out / f"pair-{i}-disk", out / f"pair-{i}-memory"
        same_inputs(baseline, load_case(d))
        pairs.append(validate_pair(d, m))
        off, on = load_case(out / f"probe-{i}-off", False), load_case(out / f"probe-{i}-on", True)
        same_inputs(baseline, off)
        same_inputs(off, on)
        require(off["trace"]["mode"] == on["trace"]["mode"] == "disk", "Wrong observation control")
        require(off["trace"]["rows"] == [], "Disabled observer emitted rows")
        saves = validate(on["trace"], on["schedule"])
        require(hashlib.sha256(on["final"].read_bytes()).hexdigest() == saves[-1]["sha256"],
                "Observation-on physical publication differs from serialized bytes")
        require(off["final"].read_bytes() == on["final"].read_bytes(), "Observation changed final save")
        observation.append({str(t): on["steps"][t] - off["steps"][t] for t in range(61, 301)})
        observation_windows.append({"off": submission_windows(off["report"]),
                                    "on": submission_windows(on["report"])})
    by_tick = []
    for t in range(61, 301):
        deltas = [p["worker_step_deltas_ms"][str(t)] for p in pairs]
        overhead = [p[str(t)] for p in observation]
        by_tick.append({"tick": t, "saves": t in SAVE_TICKS,
                        "disk_minus_memory_ms": deltas, "paired_difference": stats(deltas),
                        "observation_on_minus_off_ms": overhead, "observation_difference": stats(overhead)})
    result = {"schema": 1, "status": "observations_only", "pilot": pilot, "pairs": pairs,
              "by_tick": by_tick, "observation_windows": observation_windows, "limitations": [
                  "An intersecting interval may include multiple steps. Count each gap_end_sequence once per run.",
                  "No automatic causal/performance acceptance: inspect stages, variability and observation effect.",
                  "Write/sync elapsed intervals include scheduling/OS waits; not physical disk active time.",
                  "A disk-minus-memory difference cannot by itself identify sync_all: read, candidate, write, close, publication and waits must be inspected separately across repeated matched ticks.",
                  "Both modes retain diagnostic ownership checks; trace-off controls raw-observer work, not all diagnostic overhead relative to the shipping executable.",
                  "Logic includes preparation/history; nested spans isolate only named call sites.",
                  "Completed producer frame is not OS-visible frame or scanout.",
                  "Memory mode exists only in a disposable diagnostic build, not a shipping mode."]}
    (out / "analysis.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    return result


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("disk", "memory", "schedule", "output"):
        p.add_argument(name, type=Path)
    p.add_argument("--disk-file", type=Path)
    a = p.parse_args()
    a.output.write_text(json.dumps(analyze_pair(read(a.disk), read(a.memory), read(a.schedule), a.disk_file), indent=2) + "\n", encoding="utf-8")
