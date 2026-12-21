"""Strict semantic journals shared by the isolated Rust prototypes (stdlib only)."""
from __future__ import annotations

import argparse
import json
import re
from pathlib import Path

SCHEMA = "moduleengine.rust-prototype.journal.v1"
SEMANTIC_HEADER = ("schema", "domain", "fixture_id", "seed", "fixed_dt_ns", "initial_tick",
                   "capabilities", "initial", "expected_outcomes")
ROW_KEYS = {"seq", "tick", "input", "outcome", "before", "after", "commands", "events", "outputs", "files"}
REJECTIONS = {"late_failure", "stale_inputs", "artifact_changed", "unverifiable", "compile_failed",
              "timeout", "size_limit", "cancelled", "permission_denied", "invalid_command", "worker_crash"}


class InvalidJournal(ValueError):
    pass


def canonical(value):
    # No float rounding, array sorting, or int/float coercion.
    return json.dumps(value, sort_keys=True, ensure_ascii=False, allow_nan=False,
                      separators=(",", ":"))


def require(condition, detail):
    if not condition:
        raise InvalidJournal(detail)


def exact(left, right):
    return canonical(left) == canonical(right)


def integer(value):
    return type(value) is int and value >= 0


def outcome(value):
    require(isinstance(value, dict) and set(value) == {"kind", "code"}, "invalid outcome fields")
    require(value["kind"] in ("accepted", "rejected"), "unknown outcome kind")
    require(isinstance(value["code"], str) and bool(value["code"].strip()), "missing outcome code")
    require(value["kind"] != "accepted" or value["code"] == "ok", "accepted outcome must be ok")
    require(value["kind"] != "rejected" or value["code"] in REJECTIONS, "unknown rejection code")


def validate(records):
    require(isinstance(records, list) and len(records) >= 2, "insufficient journal: header and steps required")
    header = records[0]
    require(isinstance(header, dict), "header must be an object")
    require(set(SEMANTIC_HEADER) <= header.keys(), "missing semantic header")
    require(set(header) <= set(SEMANTIC_HEADER) | {"provenance", "observations"}, "unknown header fields")
    require(header["schema"] == SCHEMA, "unsupported journal schema")
    for key in ("domain", "fixture_id"):
        require(isinstance(header[key], str) and bool(header[key].strip()), f"missing {key}")
    require(integer(header["seed"]) and integer(header["initial_tick"]), "invalid seed/tick")
    require(integer(header["fixed_dt_ns"]) and header["fixed_dt_ns"] > 0, "invalid fixed dt")
    caps = header["capabilities"]
    require(isinstance(caps, list) and caps and len(set(caps)) == len(caps), "missing/duplicate capabilities")
    require(set(caps) <= {"world", "state", "commands", "events", "outputs", "files"}, "unknown capability")
    initial = header["initial"]
    require(isinstance(initial, dict) and set(initial) == {"world", "state", "files"}, "invalid initial state")
    require(isinstance(initial["files"], dict), "initial files must be an object")
    expected = header["expected_outcomes"]
    require(isinstance(expected, list) and len(expected) == len(records) - 1, "missing/extra steps")
    for value in expected:
        outcome(value)
    provenance = header.get("provenance")
    require(isinstance(provenance, dict), "missing provenance")
    for key in ("source_sha", "source_digest", "variant", "profile", "optimization", "observer_mode"):
        require(isinstance(provenance.get(key), str) and bool(provenance[key].strip()), f"missing provenance {key}")
    for key, width in (("source_sha", 40), ("source_digest", 64)):
        require(re.fullmatch(f"[0-9a-f]{{{width}}}", provenance[key]) is not None, f"invalid {key}")
    previous = {key: initial[key] for key in ("world", "state")}
    files = initial["files"]
    tick = header["initial_tick"]
    for seq, row in enumerate(records[1:]):
        require(isinstance(row, dict), f"step {seq}: not an object")
        require(ROW_KEYS <= row.keys() and set(row) <= ROW_KEYS | {"observations"}, f"step {seq}: fields")
        require(type(row["seq"]) is int and row["seq"] == seq, f"step {seq}: sequence gap/duplicate")
        outcome(row["outcome"])
        require(exact(row["outcome"], expected[seq]), f"step {seq}: unexpected outcome")
        for key in ("before", "after"):
            require(isinstance(row[key], dict) and set(row[key]) == {"world", "state"}, f"step {seq}: {key}")
        require(exact(row["before"], previous), f"step {seq}: broken state chain")
        for key in ("commands", "events"):
            require(isinstance(row[key], list), f"step {seq}: {key} must be a list")
        require(isinstance(row["outputs"], dict) and isinstance(row["files"], dict), f"step {seq}: invalid outputs/files")
        if row["outcome"]["kind"] == "accepted":
            tick += 1
        else:
            require(exact(row["after"], row["before"]), f"step {seq}: rejected state changed")
            require(exact(row["files"], files), f"step {seq}: rejected files changed")
            require(not row["commands"] and not row["events"] and not row["outputs"], f"step {seq}: rejection published effects")
        require(integer(row["tick"]) and row["tick"] == tick, f"step {seq}: invalid committed tick")
        previous, files = row["after"], row["files"]
    canonical(records)  # Also rejects non-finite values anywhere, including observations.
    return {"valid": True, "steps": len(records) - 1, "accepted_tick": tick,
            "capabilities": caps, "domain": header["domain"]}


def compare(reference, candidate):
    validate(reference)
    validate(candidate)
    require(exact({k: reference[0][k] for k in SEMANTIC_HEADER},
                  {k: candidate[0][k] for k in SEMANTIC_HEADER}), "incompatible scenario/inputs/header")
    for seq, (left, right) in enumerate(zip(reference[1:], candidate[1:])):
        require(exact({k: left[k] for k in ROW_KEYS}, {k: right[k] for k in ROW_KEYS}),
                f"step {seq}: semantic mismatch (input/state/outcome/effects/files)")
    return {"equivalent": True, "steps": len(reference) - 1,
            "scope": reference[0]["capabilities"]}


def no_duplicates(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def load(path):
    def bad_constant(value):
        raise InvalidJournal(f"non-finite JSON number: {value}")
    lines = Path(path).read_text(encoding="utf-8").splitlines()
    require(all(line.strip() for line in lines), "empty journal line")
    return [json.loads(line, object_pairs_hook=no_duplicates, parse_constant=bad_constant) for line in lines]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("validate").add_argument("journal", type=Path)
    cmp = sub.add_parser("compare")
    cmp.add_argument("reference", type=Path)
    cmp.add_argument("candidate", type=Path)
    args = parser.parse_args(argv)
    try:
        result = validate(load(args.journal)) if args.command == "validate" else compare(load(args.reference), load(args.candidate))
        print(canonical(result))
        return 0
    except (OSError, ValueError, TypeError, KeyError) as error:
        print(canonical({"valid": False, "equivalent": False, "error": str(error)}))
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
