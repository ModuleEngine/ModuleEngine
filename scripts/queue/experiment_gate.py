"""Run a declared short eligibility control before a long command on the same executable.

Opt-in helper for queue routes, not a replacement for their scene-specific assertions.
The short command writes JSON to {observation}; both commands run inside the queue job.
"""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

STAND_DRIVE = "E:"


def sha(path):
    with Path(path).open("rb") as stream:
        value = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
    return value.hexdigest()


def require(value, message):
    if not value:
        raise ValueError(message)


def snapshot(plan):
    files = {plan["executable"]: plan["executable_sha256"], **plan["inputs"], **plan["tools"]}
    require(len(files) == 1 + len(plan["inputs"]) + len(plan["tools"]), "Duplicate identity path")
    actual = {}
    for name, expected in files.items():
        path = Path(name)
        require(path.is_absolute() and path.is_file(), f"Missing absolute input: {name}")
        actual[name] = sha(path)
        require(actual[name] == expected, f"Identity mismatch: {name}")
    return actual


def require_stand_volume(path):
    if os.name == "nt":
        require(path.drive.upper() == STAND_DRIVE, f"Queue scratch must remain on {STAND_DRIVE} {path}")


def space(plan):
    volumes = {}
    seen = set()
    for item in plan["storage"]:
        path = Path(item["path"])
        require(path.is_absolute() and path.is_dir(), f"Missing storage path: {path}")
        path = path.resolve(strict=True)
        require_stand_volume(path)
        require(path not in seen, "Duplicate storage allocation")
        seen.add(path)
        # These paths are supplied by the route; inspect their actual filesystems.
        require(type(item["required_bytes"]) is int and item["required_bytes"] > 0,
                "A positive storage reservation is required")
        device = str(path.stat().st_dev)
        volume = volumes.setdefault(device, {"device": device, "paths": [], "required_bytes": 0,
                                             "reserve_bytes": plan["reserve_bytes"],
                                             "free_bytes": shutil.disk_usage(path).free})
        volume["paths"].append(str(path))
        volume["required_bytes"] += item["required_bytes"]
    require(volumes, "Storage paths are required")
    for volume in volumes.values():
        require(volume["free_bytes"] > volume["required_bytes"] + volume["reserve_bytes"],
                f"Insufficient space: {volume}")
    return list(volumes.values())


def exact(left, right):
    if type(left) is not type(right):
        return False
    if isinstance(left, dict):
        return left.keys() == right.keys() and all(exact(left[k], right[k]) for k in left)
    if isinstance(left, list):
        return len(left) == len(right) and all(exact(a, b) for a, b in zip(left, right))
    return left == right


def classify(plan, observed):
    require(isinstance(observed, dict), "Control must write a JSON object")
    # Exact conditions describe branch/mode/input eligibility. Numeric stimulus
    # minima are declared by the experiment, never inferred from timing noise.
    if any(key not in observed or not exact(observed[key], value)
           for key, value in plan["expected"].items()):
        return "unexpected-result"
    for key, minimum in plan["stimulus_minimum"].items():
        value = observed.get(key)
        if type(value) not in (int, float) or not math.isfinite(value):
            return "unexpected-result"
        if value < minimum:
            return "missing-stimulus"
    return "eligible"


def execute(plan, output):
    output.mkdir(parents=True, exist_ok=False)
    report = {"schema": 1, "status": "invalid", "long_started": False,
              "plan": plan, "gate_sha256": sha(Path(__file__)), "started_ns": time.time_ns()}
    try:
        require(plan["schema"] == 1, "Unknown plan schema")
        for field in ("question", "control", "stop_condition", "decision", "queue_release"):
            require(isinstance(plan[field], str) and plan[field].strip(), f"Required: {field}")
        require(plan["expected"] and plan["stimulus_minimum"] and plan["inputs"] and plan["tools"],
                "Explicit expectations, stimulus, inputs and tools are required")
        require(type(plan["reserve_bytes"]) is int and plan["reserve_bytes"] >= (2 * 1024**3 if os.name == "nt" else 0),
                "Invalid emergency reserve")
        release = Path(plan["queue_release"])
        require(release.is_absolute() and release.is_dir(), "Missing absolute queue release")
        for name in ("run.ps1", "checks.json"):
            require(str(release / "scripts/queue" / name) in plan["tools"], "Unpinned queue release: " + name)
        args = plan["common_args"]
        require("short_args" not in plan and "long_args" not in plan, "Separate phase configurations are forbidden")
        require(isinstance(args, list) and all(isinstance(v, str) for v in args), "Invalid common arguments")
        duration = plan["duration_option"]
        destination = plan["output_option"]
        require(isinstance(duration, str) and duration.startswith("--") and
                isinstance(destination, str) and destination.startswith("--") and duration != destination,
                "Explicit duration/output options required")
        require(all(v != option and not v.startswith(option + "=")
                    for v in args for option in (duration, destination)), "Control options in common arguments")
        require(type(plan["short_duration"]) is int and type(plan["long_duration"]) is int
                and 0 < plan["short_duration"] < plan["long_duration"] and plan["duration_unit"],
                "Explicit increasing durations required")
        require(all(type(v) in (int, float) and math.isfinite(v) and v > 0
                    for v in plan["stimulus_minimum"].values()), "Positive stimulus minima required")
        report["identity"] = snapshot(plan)
        report["storage_before"] = space(plan)
        for stage in ("short", "long"):
            observation = output.resolve() / (stage + "-observation.json")
            seconds = plan[stage + "_timeout_seconds"]
            require(type(seconds) in (int, float) and math.isfinite(seconds) and seconds > 0,
                    f"Invalid {stage} timeout")
            snapshot(plan)
            report["storage_" + stage] = space(plan)
            command = [plan["executable"], *args, duration, str(plan[stage + "_duration"]), destination,
                       str(output.resolve() / (stage + "-observation.json"))]
            report[stage + "_command"] = command
            report[stage + "_started_ns"] = time.time_ns()
            if stage == "long":
                report["long_started"] = True
            # The queue's outer JobProcess owns descendants and enforces its
            # deadline. Do not use this helper outside a pinned queue route.
            with (output / (stage + ".stdout.log")).open("xb") as stdout, \
                    (output / (stage + ".stderr.log")).open("xb") as stderr:
                result = subprocess.run(command, stdout=stdout, stderr=stderr, timeout=seconds, check=False)
            report[stage + "_exit_code"] = result.returncode
            require(result.returncode == 0, f"{stage} command failed: {result.returncode}")
            snapshot(plan)
            if stage == "short":
                observed = json.loads(observation.read_bytes())
                report["observed"] = observed
                report["observation_sha256"] = sha(observation)
                report["status"] = classify(plan, observed)
                if report["status"] != "eligible":
                    break
            else:
                # Zero exit without the requested result is not a completed series.
                long_observed = json.loads(observation.read_bytes())
                require(isinstance(long_observed, dict), "Long command must write a JSON object")
                report["long_observed"] = long_observed
                report["long_observation_sha256"] = sha(observation)
                report["status"] = "completed"
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as error:
        report["status"] = "invalid"
        report["error"] = str(error)
    finally:
        report["finished_ns"] = time.time_ns()
        (output / "gate.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    require(os.environ.get("MODULE_ENGINE_QUEUE_WORK"), "Run inside a pinned queue job")
    if os.name == "nt":
        require(args.output.resolve().drive.upper() == "E:", "Gate evidence must remain on E:")
    report = execute(json.loads(args.plan.read_bytes()), args.output)
    print(json.dumps({k: report[k] for k in ("status", "long_started")}))
    return 0 if report["status"] == "completed" else 1


if __name__ == "__main__":
    sys.exit(main())
