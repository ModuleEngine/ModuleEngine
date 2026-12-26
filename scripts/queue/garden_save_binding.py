"""Pure validation of a save diagnostic's job/case/launch identity."""
import re
from pathlib import PureWindowsPath


def demand(ok, message):
    if not ok:
        raise ValueError(message)


def safe_path(value):
    demand(isinstance(value, str) and not any(p in (".", "..") for p in value.replace("\\", "/").split("/")), "Unsafe path")
    path = PureWindowsPath(value)
    demand(path.is_absolute() and path.drive.casefold() == "e:", "Only absolute E paths")
    demand(not str(path).startswith("\\\\"), "No UNC/verbatim aliases")
    return path


def validate_binding(launch, trace, folder=None):
    token = r"[A-Za-z0-9_-]{1,128}"
    job, nonce, case = (launch.get(k) for k in ("job_id", "launch_id", "case"))
    demand(isinstance(job, str) and bool(re.fullmatch(r"[0-9]+", job)), "Invalid numeric job")
    demand(isinstance(nonce, str) and 16 <= len(nonce) <= 128 and bool(re.fullmatch(token, nonce)), "Invalid launch identity")
    demand(isinstance(case, str) and bool(re.fullmatch(token, case)), "Invalid case identity")
    results = safe_path(launch["result_root"])
    demand(results == PureWindowsPath("E:/ModuleEngine-queue/results") / job, "Wrong result root")
    artifact = safe_path(launch["artifact_root"])
    demand(artifact.parent == results / "artifacts" and bool(re.fullmatch(token, artifact.name)), "Wrong artifact family")
    root = artifact / case
    demand(safe_path(launch["profile_root"]) == root / "state", "Wrong state root")
    demand(safe_path(launch["output"]) == root / "save-trace.json", "Wrong trace output")
    if folder is not None:
        demand(safe_path(str(folder)) == root, "Evidence loaded from another case")
    for key in ("job_id", "launch_id", "case", "mode", "observation"):
        demand(trace.get(key) == launch.get(key), "Trace identity mismatch: " + key)
    for key in ("result_root", "artifact_root", "profile_root", "output"):
        demand(safe_path(trace.get(key)) == safe_path(launch[key]), "Trace path mismatch: " + key)
    demand(launch["mode"] in ("disk", "memory") and type(launch["observation"]) is bool, "Invalid modes")
    return root
