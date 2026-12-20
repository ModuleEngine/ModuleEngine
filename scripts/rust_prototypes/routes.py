"""Turn the isolated GameHost/GameSession controls into replayable P0 evidence."""

import hashlib
import json
import os
from pathlib import Path
import subprocess

import p0_journal as journal


def require(ok, name):
    if not ok:
        raise ValueError(name)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def convert(domain, fixture, samples, provenance, initial_files):
    """A storage refusal is a side effect of a *committed* simulation tick."""
    accepted = {"kind": "accepted", "code": "ok"}
    first = samples[0]["before"]
    result = [{
        "schema": journal.SCHEMA, "domain": domain, "fixture_id": fixture,
        "seed": 0, "fixed_dt_ns": 16_666_667, "initial_tick": first["world"]["tick"],
        "initial": {**first, "files": initial_files},
        "capabilities": ["world", "state", "events", "outputs"] + (["files"] if domain == "g1" else []),
        "expected_outcomes": [accepted] * len(samples),
        "provenance": provenance,
    }]
    for index, row in enumerate(samples):
        result.append({
            "seq": index, "tick": row["world"]["tick"], "input": row["input"],
            "before": row["before"], "after": {"world": row["world"], "state": row["state"]},
            "events": row["events"], "outputs": {k: row[k] for k in ("controller", "player", "storage") if k in row},
            "outcome": accepted, "commands": [], "files": row.get("files", {}),
        })
    journal.validate(result)
    return result


def publish(output, left, right, name):
    journal.compare(left, right)
    for records in (left, right):
        path = output / (name + "-" + records[0]["provenance"]["variant"] + ".jsonl")
        path.write_bytes(b"".join((journal.canonical(item) + "\n").encode("utf-8") for item in records))
        journal.compare(records, journal.load(path))
    # Mutate the candidate in memory, never a published file.
    damaged = right[:-1] + [{**right[-1], "events": right[-1]["events"] + ["invented-event"]}]
    try:
        journal.compare(left, damaged)
    except journal.InvalidJournal as exc:
        require("semantic mismatch" in str(exc), "unrelated failure in negative control")
        return {"steps": len(left) - 1, "exact_replay": True, "negative_control": str(exc)}
    raise ValueError("invented event accepted")


def main():
    root = Path.cwd().resolve(strict=True)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve(strict=True)
    output = (root / "outputs/rust-routes").resolve(strict=True)
    require(target == root / "target" and output == root / "outputs/rust-routes"
            and root.drive.upper() == "E:", "expected private E: queue paths")
    test, = (target / "x86_64-pc-windows-msvc/release/deps").glob("rust_prototype_routes-*.exe")
    source = {"profile": "release", "optimization": "cargo release host / shipping Custom defaults",
              "observer_mode": "functional trace", "source_sha": command("git", "rev-parse", "HEAD"),
              "source_digest": os.environ["MODULE_ENGINE_QUEUE_SOURCE"]}
    summary = {"host": {**source, "cargo": command("cargo", "-V"), "rust": command("rustc", "-Vv"),
                        "target": "x86_64-pc-windows-msvc", "exe": test.name, "sha256": sha(test)},
               "scope": "headless simulation; sound events only; no render, physical audio or timing",
               "runs": {}}

    def trace(domain, name, suffix, segment, expected_count, start, stop):
        data = (output / (name + "-" + suffix + ".json")).read_bytes()
        samples = json.loads(data, object_pairs_hook=journal.no_duplicates)
        require(len(samples) == expected_count, f"unexpected input length for {name}")
        initial = {}
        if domain == "g1" and start:
            initial = {"slot": "{bad"} if segment == "corrupt" else samples[start - 1]["files"]
        return convert(domain, segment, samples[start:stop], {**source, "variant": suffix}, initial)

    for name, start, stop in [("play-undo", 0, 4), ("resume-denied-write", 4, 7),
                              ("recover", 7, 8), ("corrupt", 8, 10)]:
        left, right = (trace("g1", "garden", side, name, 10, start, stop) for side in ("a", "b"))
        summary["runs"][name] = publish(output, left, right, name)

    left, right = (trace("arpg", "arena", side, "combat", 60, 0, 60)
                   for side in ("authored", "precompiled"))
    summary["runs"]["combat"] = publish(output, left, right, "combat")
    summary["hits"] = [{"tick": row["tick"], "hit": event["Hit"]}
                       for row in left[1:] for event in row["events"]
                       if isinstance(event, dict) and "Hit" in event]
    summary["sha256"] = {p.relative_to(output).as_posix(): sha(p)
                         for p in sorted(output.rglob("*")) if p.is_file()}
    (output / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print(json.dumps(summary["runs"]))


if __name__ == "__main__":
    main()
