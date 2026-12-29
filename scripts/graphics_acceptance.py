"""CPU-only evidence and scoped criteria for one matched RGBA8 frame."""
import argparse
from array import array
import hashlib
import json
import math
from pathlib import Path
import stat


def unique_object(pairs):
    obj = {}
    for name, value in pairs:
        if name in obj:
            raise ValueError(f"Duplicate evidence key: {name}")
        obj[name] = value
    return obj


def encoded(value):
    return json.dumps(value, sort_keys=True, allow_nan=False).encode()


def recorded_frames(root, names, size, identities):
    if not isinstance(names, list) or len(names) < 2:
        raise ValueError("Two distinct recorded repeat files per version required")
    for name in names:
        if not isinstance(name, str) or not name.strip():
            raise ValueError("Recorded image path required")
        path = root / name
        info = path.stat()
        if not stat.S_ISREG(info.st_mode) or info.st_size != size:
            raise ValueError("Missing or incomplete raw RGBA8 data")
        identity = (info.st_dev, info.st_ino)
        if identity in identities:
            raise ValueError("Each recorded frame must use a distinct file")
        identities.add(identity)
        data = path.read_bytes()
        after = path.stat()
        if (len(data) != size or identity != (after.st_dev, after.st_ino)
                or info.st_mtime_ns != after.st_mtime_ns):
            raise ValueError("Recorded image changed during reading")
        yield data


def has_evidence(value):
    if isinstance(value, str):
        return bool(value.strip())
    return isinstance(value, (list, dict)) and bool(value)


def delta(before, after, width, height):
    if width <= 0 or height <= 0 or len(before) != width * height * 4 or len(after) != len(before):
        raise ValueError("Expected complete, equally sized RGBA8 buffers")
    if before == after:
        return dict(max_channel_delta=[0]*4, changed_pixels=0, changed_fraction=0.0,
                    largest_cluster_pixels=0, bounds_xy_inclusive=None)
    channels = [max((abs(a - b) for a, b in zip(before[c::4], after[c::4])), default=0) for c in range(4)]
    # A dense change must not allocate a Python set of millions of integers.
    changed = bytearray(before[i:i+4] != after[i:i+4] for i in range(0, len(before), 4))
    count = changed.count(1)
    if count == len(changed):
        return dict(max_channel_delta=channels, changed_pixels=count, changed_fraction=1.0,
                    largest_cluster_pixels=count, bounds_xy_inclusive=[0, 0, width-1, height-1])
    left, right = width, 0
    top, bottom = changed.index(1) // width, changed.rindex(1) // width
    largest = 0
    pending = array("Q")
    for start, active in enumerate(changed):
        if not active:
            continue
        pending.append(start)
        changed[start] = 0
        size = 0
        while pending:
            i = pending.pop()
            size += 1
            x = i % width
            left, right = min(left, x), max(right, x)
            neighbors = [i-width, i+width]
            if x:
                neighbors.append(i-1)
            if x != width-1:
                neighbors.append(i+1)
            for n in neighbors:
                if 0 <= n < len(changed) and changed[n]:
                    changed[n] = 0
                    pending.append(n)
        largest = max(largest, size)
    return dict(max_channel_delta=channels, changed_pixels=count,
                changed_fraction=count/(width*height), largest_cluster_pixels=largest,
                bounds_xy_inclusive=[left, top, right, bottom])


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
    if type(fraction) not in (int, float) or not 0 <= fraction <= 1 or not math.isfinite(fraction):
        raise ValueError("Finite fraction in [0,1] required")
    return (all(a <= b for a, b in zip(metrics["max_channel_delta"], channel))
            and all(metrics[k] <= limits[k] for k in ("changed_pixels", "changed_fraction", "largest_cluster_pixels")))


def analyse(manifest, root):
    if not isinstance(manifest, dict):
        raise ValueError("Expected a frame evidence object")
    width, height = manifest["width"], manifest["height"]
    if type(width) is not int or type(height) is not int or width <= 0 or height <= 0:
        raise ValueError("Positive integer dimensions required")
    if not isinstance(manifest.get("frame_id"), str) or not manifest["frame_id"].strip():
        raise ValueError("Recorded frame identity required")
    if manifest.get("format", "RGBA8") != "RGBA8" or manifest.get("layout", "top_left_row_major_tightly_packed") != "top_left_row_major_tightly_packed":
        raise ValueError("Only tightly packed top-left row-major RGBA8 is supported")
    groups = {}
    hashes = {}
    identities = set()
    for role in ("baseline", "candidate"):
        groups[role] = list(recorded_frames(root, manifest[role], width * height * 4, identities))
        hashes[role] = [hashlib.sha256(b).hexdigest() for b in groups[role]]
    stable = {k: all(b == v[0] for b in v) for k, v in groups.items()}
    repeats = {role: [delta(frames[0], frame, width, height) for frame in frames[1:]]
               for role, frames in groups.items()}
    baseline = groups["baseline"]
    metrics = [delta(b, groups["candidate"][0], width, height)
               for b in (baseline[:1] if stable["baseline"] else baseline)]
    if stable["baseline"]:
        metrics *= len(baseline)
    contexts = manifest.get("contexts", {})
    if not all(isinstance(item, dict) for item in
               (contexts, manifest.get("input_files", {}), manifest.get("artifact_review", {}))):
        raise ValueError("Expected named contexts, input files and artifact checks")
    required = ("stand", "camera", "state", "history_reset", "inputs_sha256")
    comparable = all(isinstance(contexts.get(k), dict)
                     and type(contexts[k].get("tick")) is int and contexts[k]["tick"] >= 0
                     and all(has_evidence(contexts[k].get(field)) for field in required)
                     for k in ("baseline", "candidate"))
    # Match the exact representation used for approval. Python equality alone
    # accepts true == 1 and equates an integer to its floating-point value.
    comparable = comparable and encoded(contexts["baseline"]) == encoded(contexts["candidate"])
    inputs = {}
    for role in ("baseline", "candidate"):
        files = manifest.get("input_files", {}).get(role, {})
        if not isinstance(files, dict) or any(not name.strip() for name in files):
            raise ValueError("Named input files required")
        inputs[role] = {name: hashlib.sha256((root/path).read_bytes()).hexdigest()
                        for name, path in files.items()}
        recorded = hashlib.sha256(encoded(inputs[role])).hexdigest()
        comparable = comparable and bool(files) and recorded == contexts[role]["inputs_sha256"]
    comparable = comparable and inputs["baseline"] == inputs["candidate"]
    scope = dict(frame_id=manifest["frame_id"], width=width, height=height, format="RGBA8",
                 layout="top_left_row_major_tightly_packed", context=contexts.get("baseline"))
    context_sha = hashlib.sha256(encoded(scope)).hexdigest()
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
                hashes=hashes, input_hashes=inputs, approval_scope=scope, context_sha256=context_sha,
                differences=metrics, repeat_differences=repeats, declared_limits=limits,
                within_declared_limits=bounded, artifact_review=review,
                scope="One matched frame under declared evidence; not complete graphics-route acceptance")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        manifest = json.loads(args.manifest.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
        report = analyse(manifest, args.manifest.resolve().parent)
        payload = json.dumps(report, indent=2, allow_nan=False)
        with args.output.open("x", encoding="utf-8") as stream:
            stream.write(payload + "\n")
        return 0 if report["accepted"] else 1
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(2, str(error) + "\n")


if __name__ == "__main__":
    raise SystemExit(main())
