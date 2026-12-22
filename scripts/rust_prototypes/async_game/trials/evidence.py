"""Offline evidence helpers for the isolated async Game experiment."""
import hashlib
import json
import math
import statistics
from pathlib import Path


class EvidenceError(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise EvidenceError(message)


def sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=False, allow_nan=False).encode("utf8")


def value_sha256(value):
    return hashlib.sha256(canonical(value)).hexdigest()


def save_json(path, value):
    """Exclusive creation prevents replacing an earlier series."""
    with Path(path).open("x", encoding="utf8", newline="\n") as stream:
        json.dump(value, stream, ensure_ascii=False, indent=2, allow_nan=False)
        stream.write("\n")


def distribution(values, unit="ns"):
    """Median uses the midpoint; p95/p99 use nearest rank, as P2."""
    require(bool(values), "No samples")
    require(all(type(v) in (int, float) and math.isfinite(v) and v >= 0
                for v in values), "Invalid timing or size sample")
    ordered = sorted(values)
    return dict(count=len(values), unit=unit, mean=statistics.mean(values),
                p50=statistics.median(values),
                p95=ordered[math.ceil(len(values) * .95) - 1],
                p99=ordered[math.ceil(len(values) * .99) - 1],
                minimum=ordered[0], maximum=ordered[-1])


def paced_evidence(intervals, baseline_mean=None):
    """Existing 5% cadence boundary; tail observations remain explicit."""
    row = distribution(intervals)
    target = 1e9 / 60
    row["target_mean_ns"] = target
    row["actual_hz"] = 1e9 / row["mean"] if row["mean"] else None
    row["nominal_mean_change_percent"] = 100 * (row["mean"] / target - 1)
    require(abs(row["nominal_mean_change_percent"]) <= 5,
            "Paced control outside original 5% mean-step boundary")
    if baseline_mean is not None:
        row["baseline_mean_ns"] = baseline_mean
        row["baseline_mean_change_percent"] = 100 * (row["mean"] / baseline_mean - 1)
        require(abs(row["baseline_mean_change_percent"]) <= 5,
                "Reader changed mean paced step beyond original 5% boundary")
    return row


def equal_tick_stream(reference, candidate):
    """Compare complete semantics, including rejected steps.

    Records come from Game's evidence channel, not lossy Editor observation.
    Callers separate timing and transport fields explicitly.
    """
    require(len(reference) == len(candidate), "Different tick stream length")
    for index, (left, right) in enumerate(zip(reference, candidate)):
        require(left == right, f"Semantic mismatch at record {index}")
    return dict(records=len(reference), sha256=value_sha256(reference))


def mutation_controls(stream):
    """Ensure verification rejects loss, duplication and changed state."""
    require(bool(stream), "Empty stream cannot establish semantic admission")
    import copy
    altered = copy.deepcopy(stream)
    altered[-1] = {"injected_corrupt_record": altered[-1]}
    probes = {"missing": stream[:-1], "duplicate": [*stream, stream[-1]],
              "state_corruption": altered}
    result = {}
    for name, probe in probes.items():
        try:
            equal_tick_stream(stream, probe)
        except EvidenceError:
            result[name] = "rejected"
        else:
            raise EvidenceError(f"Accepted negative control {name}")
    return result
