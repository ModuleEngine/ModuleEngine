"""Account wall-time spans without treating overlaps as additive CPU time."""
from collections import defaultdict


class InvalidTimeline(ValueError):
    pass


def union_ns(intervals):
    total = 0
    end = None
    for begin, stop in sorted(intervals):
        if end is None or begin > end:
            total += stop - begin
            end = stop
        else:
            total += max(0, stop - end)
            end = max(end, stop)
    return total


def account(snapshot, begin_ns, end_ns):
    if snapshot.get("dropped") != 0 or end_ns <= begin_ns:
        raise InvalidTimeline("incomplete trace or invalid measurement window")
    rows = snapshot.get("spans")
    if not isinstance(rows, list) or not rows:
        raise InvalidTimeline("missing observed spans")
    ids = {}
    for row in rows:
        if row["id"] in ids or row["end_ns"] < row["begin_ns"]:
            raise InvalidTimeline("duplicate id or inverted span")
        ids[row["id"]] = row
    for row in rows:
        if row["parent"] is not None:
            parent = ids.get(row["parent"])
            if parent is None or parent["thread"] != row["thread"] or not (
                parent["begin_ns"] <= row["begin_ns"] <= row["end_ns"] <= parent["end_ns"]
            ):
                raise InvalidTimeline("missing parent, thread mismatch or invalid containment")
    selected = []
    for row in rows:
        lo, hi = row["begin_ns"], row["end_ns"]
        if hi <= begin_ns or lo >= end_ns:
            continue
        if lo < begin_ns or hi > end_ns:
            raise InvalidTimeline("span crosses measurement boundary")
        selected.append(row)
    if not selected:
        raise InvalidTimeline("no spans in measurement window")
    by_thread = defaultdict(list)
    siblings = defaultdict(list)
    inclusive = defaultdict(int)
    occurrences = defaultdict(int)
    exclusive = defaultdict(int)
    child_intervals = defaultdict(list)
    for child in selected:
        child_intervals[child["parent"]].append((child["begin_ns"], child["end_ns"]))
    for row in selected:
        lo, hi = row["begin_ns"], row["end_ns"]
        by_thread[row["thread"]].append((lo, hi))
        siblings[(row["thread"], row["parent"])].append((lo, hi))
        inclusive[row["label"]] += hi - lo
        occurrences[row["label"]] += 1
        exclusive[row["label"]] += hi - lo - union_ns(child_intervals[row["id"]])
    for group in siblings.values():
        prior = None
        for lo, hi in sorted(group):
            if prior is not None and lo < prior:
                raise InvalidTimeline("overlapping siblings on one thread")
            prior = hi
    covered = union_ns([(row["begin_ns"], row["end_ns"]) for row in selected])
    thread_sum = sum(union_ns(group) for group in by_thread.values())
    return {
        "wall_ns": end_ns - begin_ns,
        "covered_union_ns": covered,
        "unattributed_ns": end_ns - begin_ns - covered,
        "cross_thread_overlap_ns": thread_sum - covered,
        "inclusive_by_label_ns": dict(inclusive),
        "occurrences_by_label": dict(occurrences),
        "exclusive_by_label_ns": dict(exclusive),
        "unattributed_is_cpu_idle": False,
        "spans": len(selected),
    }
