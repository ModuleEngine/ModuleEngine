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
    args = parser.parse_args()
    try:
        result = compare(json.loads(args.left.read_bytes()), json.loads(args.right.read_bytes()),
                         args.recording.read_bytes(), args.through)
    except (KeyError, TypeError, ValueError, OSError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))
