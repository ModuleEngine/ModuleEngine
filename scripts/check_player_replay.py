"""Compare tick-indexed evidence from two Player preset runs, never their FPS."""
import argparse
import hashlib
import json
import math
from pathlib import Path


def require(value, message):
    if not value:
        raise ValueError(message)


def prefix(report, recording, through):
    require(report.get("measurement_valid") is True and report.get("complete") is True,
            "Player measurement is incomplete")
    require(report.get("criterion_applicable") is False and report.get("target_met") is False
            and report.get("criterion_status") == "not_applicable", "Replay used a stock criterion")
    replay = report["input_replay"]
    document = json.loads(recording)
    require(replay["sha256"] == hashlib.sha256(recording).hexdigest()
            and replay["entity"] == document["entity"]
            and replay["version"] == document["version"] == 1, "Recording identity mismatch")
    rows = replay["committed"]
    require(replay["complete_prefix"] is True
            and len(rows) == replay["through_tick"] >= through >= 1, "Insufficient tick coverage")
    index = 0
    for segment, item in enumerate(document["segments"]):
        ticks = item["ticks"]
        require(type(ticks) is int and 0 < ticks <= 36_000 - index, "Invalid segment duration")
        for i in range(index, min(index + ticks, through)):
            row = rows[i]
            require(row["tick"] == i + 1 and row["segment"] == segment,
                    f"Unexpected input segment or tick at {i + 1}")
            pos = row["position"]
            require(isinstance(pos, list) and len(pos) == 3
                    and all(type(v) in (float, int) and math.isfinite(v) for v in pos),
                    f"Missing observed position at {i + 1}")
        index += ticks
    require(index == replay["available_ticks"] >= len(rows), "Impossible track length")
    return rows[:through]


def direct_gpu(report):
    """Check the two ends of the replay. No claim about display by the OS."""
    replay = report["input_replay"]
    worker = replay["worker"]
    window = report["window_swapchain"]
    path = window["gpu_path_evidence"]
    require(worker["all_produced_gpu"] is True and worker["first_invalid_serial"] is None
            and worker["through_serial"] > 0, "Missing or invalid producer frames")
    require(worker["step_series_complete"] is True
            and len(worker["steps"]) == replay["through_tick"], "Incomplete worker samples")
    for tick, row in enumerate(worker["steps"], 1):
        require(row["tick"] == tick and math.isfinite(row["duration_ms"])
                and row["duration_ms"] >= 0, "Invalid step sample")
    require(path["observed_ui_gpu_path_verified"] is True
            and path["cpu_upload_frames"] == path["cpu_upload_bytes"] == 0
            and path["unsuccessful_binding_attempts"] == path["queue_present_unlinked_samples"] == 0,
            "CPU upload, failed binding or missing GPU evidence")
    bindings = path["bindings"]
    serial = 0
    for index, binding in enumerate(bindings, 1):
        identity = binding["identity"]
        require(binding["binding_id"] == index and binding["gpu_payload"] is True
                and binding["rgba_bytes"] == binding["renderer_snapshot_cpu_readback_bytes"] == 0
                and serial < identity["serial"] <= worker["through_serial"]
                and binding["renderer_snapshot_gpu_presentation_frames"] >= identity["serial"],
                "Discontinuous GPU evidence or CPU payload")
        serial = identity["serial"]
        tick = identity["provenance"]["current_tick"]
        if tick > 0:
            require(tick <= len(replay["committed"]), "Frame beyond observed input")
            link = binding["input"]
            row = replay["committed"][tick - 1]
            require(link["committed"] is True and link["tick"] == row["tick"] == tick
                    and link["entity"] == replay["entity"] and link["segment"] == row["segment"]
                    and link["position"] == row["position"] and link["replay_sha256"] == replay["sha256"],
                    "Frame and committed input differ")
    samples = window["samples"]
    require(len(samples) == path["queue_present_linked_samples"] == window["queue_presented_frames"]
            and samples, "No complete queue of submissions")
    previous = distinct = 0
    for index, sample in enumerate(samples, 1):
        current = sample["payload_binding_id"]
        require(sample["queue_present_seq"] == index and type(current) is int
                and 0 < current <= len(bindings) and current >= previous
                and sample["new_game_frame"] is (current != previous), "Unlinked frame submission")
        distinct += int(current != previous)
        previous = current
    require(distinct == window["distinct_game_frames"] >= 2, "Insufficient new frames")
    return {"through_serial": serial, "distinct_submitted": distinct, "os_displayed": None}


def compare(a, b, recording, through):
    left, right = (prefix(r, recording, through) for r in (a, b))
    require(a["project_evidence"]["accepted_document_sha256"]
            == b["project_evidence"]["accepted_document_sha256"], "Different project documents")
    require(a["frame_profiling"] == b["frame_profiling"], "Different profiling modes")
    for x, y in zip(left, right):
        require(x == y, f"Different observed state at tick {x['tick']}")
    return {"through_tick": through, "input_sha256": hashlib.sha256(recording).hexdigest(),
            "position_changes": sum(x["position"] != y["position"] for x, y in zip(left, left[1:])),
            "event_count": sum(len(x["events"]) for x in left),
            "halted_ticks": sum(x["halted"] for x in left)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path)
    parser.add_argument("left", type=Path)
    parser.add_argument("right", type=Path)
    parser.add_argument("--through", required=True, type=int)
    parser.add_argument("--direct-gpu", action="store_true",
                        help="Also require replay worker and GPU submission receipts on both sides")
    args = parser.parse_args()
    try:
        reports = [json.loads(path.read_bytes()) for path in (args.left, args.right)]
        result = compare(*reports, args.recording.read_bytes(), args.through)
        if args.direct_gpu:
            result["direct_gpu"] = [direct_gpu(report) for report in reports]
    except (KeyError, TypeError, ValueError, OSError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))
