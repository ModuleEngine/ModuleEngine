"""Offline checks. A new simulation frame and a successful present are distinct events."""
from pathlib import Path
import math
import sys

SCRIPTS = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(SCRIPTS))
import bench
from rust_prototypes.async_game.trials.evidence import distribution, require

WIDTH, HEIGHT = 1920, 1080
SIZE = WIDTH * HEIGHT * 4
PROTOCOL = "moduleengine.native_scene.v1"


def ticks_to_ms(delta, frequency):
    require(frequency > 0 and delta >= 0, "Non-monotone QPC or missing frequency")
    return delta * 1000 / frequency


def intervals(rows, field, frequency):
    """Use only strictly newer frame IDs. Repaints are not output frames."""
    accepted = []
    for row in rows:
        seq = row["frame_seq"]
        require(not accepted or seq >= accepted[-1]["frame_seq"], "Frame sequence regressed")
        if not accepted or seq > accepted[-1]["frame_seq"]:
            accepted.append(row)
    require(len(accepted) >= 3, "Insufficient distinct frames")
    delta = [b[field] - a[field] for a, b in zip(accepted, accepted[1:])]
    require(all(x > 0 for x in delta), "Invalid presentation clock")
    times = [ticks_to_ms(n, frequency) for n in delta]
    return dict(distribution(times, "ms"), frames=len(accepted), duplicates=len(rows) - len(accepted),
                skipped_ids=accepted[-1]["frame_seq"] - accepted[0]["frame_seq"] + 1 - len(accepted),
                over_144=sum(x * 144 > frequency for x in delta) / len(delta),
                over_60=sum(x * 60 > frequency for x in delta) / len(delta))


def check_identity(reference, actual):
    for key in ("fixture", "tape", "input", "state", "ticks"):
        require(reference[key] and reference[key] == actual[key], f"Different {key}")


def score(pairs, fields):
    """Report paired series with Bench's current timing and memory tolerances."""
    require(len(pairs) in (5, 10), "Incomplete pairs")
    results = {}
    for group, metric in fields:
        kind = "memory" if group == "rss" else "timing"
        values = [[pair[which][group][metric] for pair in pairs] for which in (0, 1)]
        require(all(math.isfinite(x) and x > 0 for x in values[0]+values[1]),
                "Missing measurement")
        results[group + "." + metric] = bench.judge_metric(kind, *values, True)
    return results


def compare_frames(source, observed):
    require(source.size == observed.size == (WIDTH, HEIGHT), "Expected a complete 1080p frame")
    a = source.convert("RGB").tobytes()
    b = observed.convert("RGB").tobytes()
    if a == b:
        return {"matched": WIDTH * HEIGHT, "different": 0, "max_delta": 0}
    # Detailed diagnostics only for a mismatch, outside the timed path.
    count = sum(a[i:i+3] != b[i:i+3] for i in range(0, len(a), 3))
    return {"matched": WIDTH * HEIGHT - count, "different": count,
            "max_delta": max(abs(x-y) for x, y in zip(a, b))}
