"""Read-only validation of a completed queue job's retained Cargo evidence."""
import argparse
import json
from pathlib import Path
import re
import sys
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from retire_builds import digest, read, require, sha


def audit(result):
    report = read(result / "report.json")
    req = read(result / "request.json")
    cleanup = report["storage"]["cleanup"]
    require(report["id"] == req["id"] and report["token"] == req["token"]
            and report["commit"] == req["commit"] and report["finished_at"], "Job identity mismatch")
    if cleanup["state"] != "retired":
        return {"state": cleanup["state"], "verified_members": 0,
                "reason": cleanup.get("reason", cleanup.get("detail", "Owner review required"))}
    manifest = result / "retained-builds.json"
    archive = result / "retained-builds.zip"
    require(sha(manifest) == cleanup["manifest_sha256"], "Retention manifest changed")
    require(sha(archive) == cleanup["archive_sha256"], "Retention archive changed")
    receipt = read(manifest)
    require(receipt["id"] == req["id"] and receipt["token"] == req["token"]
            and receipt["commit"] == req["commit"]
            and receipt["archive_sha256"] == cleanup["archive_sha256"], "Retention identity mismatch")
    for name, expected in receipt["proof"].items():
        require(name in ("request.json", "source.json", "log.txt", "completed-check.json"),
                "Unexpected proof path")
        require(sha(result / name) == expected, f"Retained proof changed: {name}")
    require(set(receipt["proof"]) == {"request.json", "source.json", "log.txt", "completed-check.json"},
            "Incomplete retained proof")
    roots = list(map(Path, receipt["roots"]))
    members = set(receipt["retained"].values())
    require(all(isinstance(v, str) and re.fullmatch("[a-f0-9]{64}", v) for v in members),
            "Invalid retention member")
    require(all(Path(p).is_absolute() and any(Path(p).is_relative_to(root) and Path(p) != root for root in roots)
                for p in receipt["retained"]), "Retained path outside retired roots")
    with ZipFile(archive) as z:
        require(len(z.namelist()) == len(members) and set(z.namelist()) == members,
                "Missing or unexpected retained members")
        for member in members:
            with z.open(member) as stream:
                require(digest(stream) == member, f"Retained member changed: {member}")
    return {"state": "retired", "verified_members": len(members),
            "retained_paths": len(receipt["retained"]), "preserved": cleanup.get("preserved", [])}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("result", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.result)))
