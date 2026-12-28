"""Admit complete workspace-pilot evidence, then compare costs (not acceptance)."""
import argparse
from datetime import datetime
import json
import re
from pathlib import Path
import xml.etree.ElementTree as ET

from ci_workspace_pilot import SCOPES, audit_union, load_helper

# The workflow selects these exact commit/tree pairs.
COMBINED = ("d6fe183c3320b8d78d9cf2d6d726286add72fd69", "5978b1dd7f1f02cd7321697ab8da85ecc96633fb")
SOURCES = dict.fromkeys(("full", "editor", "rest"), COMBINED)
SOURCES.update(health=("3ed01abdbd5fb8276cda785158a1bbf3e8419bf1", "a23c074acbd5afebba01cca453906cf0c6b001ee"),
               merge=("d5ca0ff3bc89af9e7c32b1778e52b3d98629b384", "bffc538c5d8d9f5638beeb5724d18c80f0e02163"),
               motion=("750f6f36bff57e7636935562c665a5cdffdf52ce", "5978b1dd7f1f02cd7321697ab8da85ecc96633fb"))

# A report must belong to one history in its entirety. Archived inputs never select a checkout.
ARCHIVED_COMBINED = ("27d8137e5e6b07682e333211aab6f5e3f659e0ef", "16427c34da1ef29728f65b8845d33219cc7ee9f4")
ARCHIVED_SOURCES = dict.fromkeys(("full", "editor", "rest"), ARCHIVED_COMBINED)
ARCHIVED_SOURCES.update(health=("0f21a129165c08a6791f0de3fe90ba9d329c4951", "7ed554d3f8d1cd0357c45e2a08f57c895e615920"),
               merge=("c7b18eda623bd76acb9bb65dee4e821c616217f3", "e5af8f94847fcbd706c98fd3234b14a47610cfaa"),
               motion=("815a08adf02cf2a00f9d6798548ed9aa67683541", "16427c34da1ef29728f65b8845d33219cc7ee9f4"))


def timestamp(value):
    return datetime.fromisoformat(value.replace("Z", "+00:00"))


def audit_execution(directory, row, planned):
    required_stages = ["rustc", "nextest-version", "build-list"] + (["workspace"] if row["scope"] == "full" else ["tests", "docs"])
    if [stage.get("label") for stage in row.get("stages", [])] != required_stages or any(stage.get("exit") != 0 for stage in row["stages"]):
        raise ValueError("missing or unsuccessful measurement steps")
    helper = load_helper()
    counts = {name: dict(passed=0, failed=0, ignored=0, capability_skips={}) for name in row["packages"]}
    helper.nextest_results(directory/"workspace.xml", counts, set())
    actual, cases = {}, {}
    for suite in ET.parse(directory/"workspace.xml").getroot().findall("testsuite"):
        for case in suite.findall("testcase"):
            actual[suite.attrib["name"]+"/"+case.attrib["name"]] = case.find("skipped") is not None
            captured = "\n".join(case.findtext(tag) or "" for tag in ("system-out", "system-err"))
            skipped = helper.nextest_skips(captured, case.attrib["name"])
            state = "ignored" if case.find("skipped") is not None else "capability_skip" if skipped else "executed"
            cases[suite.attrib["name"]+"/"+case.attrib["name"]] = dict(state=state, reason=skipped.get(case.attrib["name"]))
    if actual != {name: value["ignored"] for name, value in planned.items()}:
        raise ValueError("JUnit ignored or test identity differs from inventory")
    label = "workspace" if row["scope"] == "full" else "tests"
    raw = "\n".join((directory/f"{label}.{stream}.log").read_text(encoding="utf-8") for stream in ("stdout", "stderr"))
    passed = sum(len(re.findall(r"^\s*PASS \[", raw, re.M)) for _ in [0])
    failed = len(re.findall(r"^\s*(?:FAIL|TIMEOUT|CRASH|ABORT) \[", raw, re.M))
    junit_failed = sum(value["failed"] for value in counts.values())
    junit_passed = sum(value["passed"]+len(value["capability_skips"]) for value in counts.values())
    if (passed, failed) != (junit_passed, junit_failed):
        raise ValueError("raw Nextest verdicts differ from JUnit")
    # Doc-test --show-output can replay inner summaries. Only the final
    # summary of each Doc-tests suite belongs to its enclosing suite.
    doc_path = directory/"workspace/workspace.log" if row["scope"] == "full" else directory/"docs.stdout.log"
    docs = [0, 0, 0]
    for section in re.split(r"(?m)^\s*Doc-tests \S+\s*$", doc_path.read_text(encoding="utf-8"))[1:]:
        matches = re.findall(r"(?m)^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;", section)
        if matches:
            docs = [left+int(right) for left, right in zip(docs, matches[-1])]
    observed = [sum(value[field] for value in counts.values())+docs[index]
                for index, field in enumerate(("passed", "failed", "ignored"))]
    reported = [sum(value[field] for value in row["packages"].values()) for field in ("passed", "failed", "ignored")]
    if observed != reported:
        raise ValueError("reported result counts differ from JUnit plus doc-tests")
    if {name: value["capability_skips"] for name, value in counts.items()} != {name: value["capability_skips"] for name, value in row["packages"].items()}:
        raise ValueError("reported capability skips differ from JUnit markers")
    if junit_failed or docs[1]:
        raise ValueError("regular or doc-test failures cannot be admitted as passed")
    return dict(regular_passed=sum(value["passed"] for value in counts.values()),
                nextest_reported_passed=junit_passed, failed=junit_failed,
                ignored=sum(value["ignored"] for value in counts.values()),
                capability_skips=sum(len(value["capability_skips"]) for value in counts.values()),
                doc_passed=docs[0], doc_failed=docs[1], doc_ignored=docs[2], cases=cases)


def summarize(root, *, archived=False):
    sources = ARCHIVED_SOURCES if archived else SOURCES
    rows, inventories = {}, {}
    for path in sorted(root.rglob("result.json")):
        row = json.loads(path.read_text(encoding="utf-8-sig"))
        if "harness_head" not in row or "scope" not in row:
            continue
        key = (row["runner_os"], row["scope"])
        if row["scope"] not in sources or (row.get("source_head"), row.get("source_tree")) != sources[row["scope"]]:
            raise ValueError(f"unexpected historical source {key}")
        if key in rows:
            raise ValueError(f"duplicate evidence {key}; never choose a favorable retry")
        if row["status"] != "passed":
            raise ValueError(f"failed measurement {key}: {row.get('error')}")
        rows[key] = row
        inventories[key] = json.loads(path.with_name("inventory.json").read_text(encoding="utf-8"))
        row["execution_audit"] = audit_execution(path.parent, row, inventories[key])
    expected = {(system, scope) for system in ("Windows", "Linux") for scope in SCOPES}
    if rows.keys() != expected:
        raise ValueError(f"incomplete evidence: missing={sorted(expected-rows.keys())}, extra={sorted(rows.keys()-expected)}")
    if len({row["harness_head"] for row in rows.values()}) != 1:
        raise ValueError("mixed harness versions")
    comparisons = {}
    for system in ("Windows", "Linux"):
        full, editor, rest = (rows[(system, scope)] for scope in ("full", "editor", "rest"))
        if len({row["source_tree"] for row in (full, editor, rest)}) != 1:
            raise ValueError("full/shard source trees differ")
        audit_union(*(inventories[(system, scope)] for scope in ("full", "editor", "rest")))
        # Compare actual dispositions and exact capability reasons, not just
        # planned identities. A fast capability skip is not equivalent work.
        audit_union(*(rows[(system, scope)]["execution_audit"]["cases"] for scope in ("full", "editor", "rest")))
        durations = {scope: row["executor_seconds"] for (os_name, scope), row in rows.items() if os_name == system}
        # Independent-executor operation times; actual scheduling is separate.
        shard_wall = (max(timestamp(row["ended"]) for row in (editor, rest)) -
                      min(timestamp(row["started"]) for row in (editor, rest))).total_seconds()
        comparisons[system] = {
            "source_tree": full["source_tree"], "inventory_count": len(inventories[(system, "full")]),
            "full_operation_seconds": durations["full"],
            "shard_operation_critical_seconds": max(durations["editor"], durations["rest"]),
            "shard_operation_sum_seconds": durations["editor"] + durations["rest"],
            "observed_shard_span_seconds": shard_wall,
            "targeted_operation_sum_seconds": sum(durations[scope] for scope in ("health", "merge", "motion")),
            "operation_seconds_by_scope": durations,
            "doc_tests_duplicated_between_executors": True,
            "coverage_audit": full["execution_audit"],
        }
    return {"acceptance": False, "repetitions": 1, "source_history": "archived" if archived else "current",
            "limitations": ["Single run, no speed confidence interval", "Hosted VM and queue differences",
                            "All workspace compilation and all doc-tests repeated per executor",
                            "Does not replace any required CI, native or package job"],
            "harness_head": next(iter(rows.values()))["harness_head"], "comparisons": comparisons,
            "pilot_operation_executor_seconds": sum(row["executor_seconds"] for row in rows.values())}


def job_costs(payload):
    # Rerun APIs can return a new ID for an old execution. Deduplicate only
    # identical name, execution bounds and complete step records, never IDs.
    unique = {}
    for job in payload["jobs"]:
        key = json.dumps([job["name"], job.get("started_at"), job.get("completed_at"),
                          job.get("steps")], sort_keys=True)
        unique.setdefault(key, job)
    jobs = list(unique.values())
    completed = [job for job in jobs if job.get("started_at") and job.get("completed_at")]
    if len(completed) != len(jobs):
        raise ValueError("unfinished jobs cannot give final costs")
    # GitHub can fill job.started_at while a matrix leg is still queued. Use
    # its first actual step to separate scheduling from executor occupancy.
    starts = []
    for job in completed:
        step_starts = [timestamp(step["started_at"]) for step in job.get("steps", [])
                       if step.get("started_at") and not step["started_at"].startswith("0001-")]
        if not step_starts:
            raise ValueError("missing actual step start")
        starts.append(min(step_starts))
    return {"job_count": len(jobs), "api_job_records": len(payload["jobs"]),
            "executor_minutes": sum((timestamp(job["completed_at"])-start).total_seconds()
                                    for job, start in zip(completed, starts))/60,
            "observed_jobs_span_minutes": (max(timestamp(job["completed_at"]) for job in completed)-min(starts)).total_seconds()/60,
            "reported_start_to_first_step_minutes": sum((start-timestamp(job["started_at"])).total_seconds()
                                                       for job, start in zip(completed, starts))/60,
            "note": "Executor occupancy includes setup and upload; full wall time includes matrix scheduling"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("--jobs", type=Path)
    parser.add_argument("--archived", action="store_true",
                        help="Audit only the original, pre-migration commit/tree pairs")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    code = 0
    try:
        result = summarize(args.artifacts, archived=args.archived)
        result["comparison_status"] = "complete"
    except ValueError as error:
        result = {"acceptance": False, "comparison_status": "blocked", "error": str(error)}
        code = 1
    if args.jobs:
        result["hosted_jobs"] = job_costs(json.loads(args.jobs.read_text(encoding="utf-8-sig")))
    args.output.write_text(json.dumps(result, indent=2)+"\n", encoding="utf-8")
    return code


if __name__ == "__main__":
    raise SystemExit(main())
