"""CPU-only evidence and scoped criteria for one matched RGBA8 frame."""
import argparse
import hashlib
import json
import math
from pathlib import Path


def delta(before, after, width, height):
    if width <= 0 or height <= 0 or len(before) != width * height * 4 or len(after) != len(before):
        raise ValueError("Expected complete, equally sized RGBA8 buffers")
    channels = [max((abs(a - b) for a, b in zip(before[c::4], after[c::4])), default=0) for c in range(4)]
    changed = {i for i in range(width * height) if before[4*i:4*i+4] != after[4*i:4*i+4]}
    count = len(changed)
    bounds = None
    if changed:
        bounds = [min(i % width for i in changed), min(i // width for i in changed),
                  max(i % width for i in changed), max(i // width for i in changed)]
    largest = 0
    while changed:
        pending = [changed.pop()]
        size = 0
        while pending:
            i = pending.pop()
            size += 1
            neighbors = [i-width, i+width]
            if i % width:
                neighbors.append(i-1)
            if i % width != width-1:
                neighbors.append(i+1)
            for n in neighbors:
                if n in changed:
                    changed.remove(n)
                    pending.append(n)
        largest = max(largest, size)
    return dict(max_channel_delta=channels, changed_pixels=count,
                changed_fraction=count/(width*height), largest_cluster_pixels=largest,
                bounds_xy_inclusive=bounds)


def limits_match(metrics, limits):
    if not isinstance(limits, dict) or not isinstance(limits.get("approval"), str) or not limits["approval"].strip():
        raise ValueError("Limits require a prior approval reference")
    channel = limits["max_channel_delta"]
    if len(channel) != 4 or any(type(v) is not int or not 0 <= v <= 255 for v in channel):
        raise ValueError("Four integer channel limits required")
    for key in ("changed_pixels", "largest_cluster_pixels"):
        if type(limits[key]) is not int or limits[key] < 0:
            raise ValueError("Nonnegative integer pixel limits required")
    fraction = limits["changed_fraction"]
    if type(fraction) not in (int, float) or not math.isfinite(fraction) or not 0 <= fraction <= 1:
        raise ValueError("Finite fraction in [0,1] required")
    return (all(a <= b for a, b in zip(metrics["max_channel_delta"], channel))
            and all(metrics[k] <= limits[k] for k in ("changed_pixels", "changed_fraction", "largest_cluster_pixels")))


def analyse(manifest, root):
    width, height = manifest["width"], manifest["height"]
    if type(width) is not int or type(height) is not int or width <= 0 or height <= 0:
        raise ValueError("Positive integer dimensions required")
    if not isinstance(manifest.get("frame_id"), str) or not manifest["frame_id"].strip():
        raise ValueError("Recorded frame identity required")
    if manifest.get("format", "RGBA8") != "RGBA8" or manifest.get("layout", "top_left_row_major_tightly_packed") != "top_left_row_major_tightly_packed":
        raise ValueError("Only tightly packed top-left row-major RGBA8 is supported")
    groups = {}
    hashes = {}
    for role in ("baseline", "candidate"):
        paths = [(root / p).resolve() for p in manifest[role]]
        if len(paths) < 2 or len(set(paths)) != len(paths):
            raise ValueError("Two distinct recorded repeat files per version required")
        groups[role] = [p.read_bytes() for p in paths]
        if any(len(b) != width * height * 4 for b in groups[role]):
            raise ValueError("Missing or incomplete raw RGBA8 data")
        hashes[role] = [hashlib.sha256(b).hexdigest() for b in groups[role]]
    if set((root/p).resolve() for p in manifest["baseline"]) & set((root/p).resolve() for p in manifest["candidate"]):
        raise ValueError("Baseline and candidate must use separate recorded files")
    stable = {k: all(b == v[0] for b in v) for k, v in groups.items()}
    metrics = [delta(b, groups["candidate"][0], width, height) for b in groups["baseline"]]
    contexts = manifest.get("contexts", {})
    required = ("stand", "tick", "camera", "state", "history_reset", "inputs_sha256")
    comparable = all(isinstance(contexts.get(k), dict) and all(
        field in contexts[k] and contexts[k][field] not in (None, "", {}, [])
        for field in required) for k in ("baseline", "candidate"))
    comparable = comparable and contexts["baseline"] == contexts["candidate"]
    inputs = {}
    for role in ("baseline", "candidate"):
        files = manifest.get("input_files", {}).get(role, {})
        if not isinstance(files, dict):
            raise ValueError("Named input files required")
        inputs[role] = {name: hashlib.sha256((root/path).read_bytes()).hexdigest()
                        for name, path in files.items()}
        recorded = hashlib.sha256(json.dumps(inputs[role], sort_keys=True).encode()).hexdigest()
        comparable = comparable and bool(files) and recorded == contexts.get(role, {}).get("inputs_sha256")
    comparable = comparable and inputs["baseline"] == inputs["candidate"]
    scope = dict(frame_id=manifest["frame_id"], width=width, height=height, format="RGBA8",
                 layout="top_left_row_major_tightly_packed", context=contexts.get("baseline"))
    context_sha = hashlib.sha256(json.dumps(scope, sort_keys=True).encode()).hexdigest()
    review = manifest.get("artifact_review", {})
    reviewed = all(review.get(k) == "passed" for k in ("visibility", "ghosting", "flicker"))
    failed = any(review.get(k) == "failed" for k in ("visibility", "ghosting", "flicker"))
    limits = manifest.get("limits")
    bounded = [limits_match(m, limits) for m in metrics] if limits is not None else None
    if not comparable:
        status = "incomparable"
    elif not stable["candidate"]:
        status = "candidate_unstable"
    elif not stable["baseline"]:
        status = "baseline_unstable"
    elif failed:
        status = "artifact_failure"
    elif any(m["changed_fraction"] == 1 for m in metrics):
        status = "whole_frame_change"
    elif not reviewed:
        status = "artifact_review_required"
    elif any(m["changed_pixels"] for m in metrics):
        if bounded is not None and not all(bounded):
            status = "outside_limits"
        elif bounded and limits.get("context_sha256") == context_sha and limits.get("risk") == "bounded_color_change":
            status = "within_approved_scope"
        else:
            status = "review_required"
    else:
        status = "exact"
    return dict(schema_version=1, frame_id=manifest["frame_id"], status=status,
                accepted=status in ("exact", "within_approved_scope"), comparable=comparable, repeatable=stable,
                hashes=hashes, input_hashes=inputs, approval_scope=scope, context_sha256=context_sha, differences=metrics, declared_limits=limits,
                within_declared_limits=bounded, artifact_review=review,
                scope="One matched frame under declared evidence; not complete graphics-route acceptance")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        report = analyse(json.loads(args.manifest.read_text(encoding="utf-8")), args.manifest.resolve().parent)
        with args.output.open("x", encoding="utf-8") as stream:
            json.dump(report, stream, indent=2, allow_nan=False)
            stream.write("\n")
        return 0 if report["accepted"] else 1
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(2, str(error) + "\n")


if __name__ == "__main__":
    raise SystemExit(main())
