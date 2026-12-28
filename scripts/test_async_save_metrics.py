"""Offline negative controls for save comparisons, also discovered on Linux."""
from collections import Counter
import hashlib
import importlib.util
import json
from pathlib import Path
import unittest

path = Path(__file__).parent / "queue/async_save_metrics.py"
spec = importlib.util.spec_from_file_location("save_metrics", path)
metrics = importlib.util.module_from_spec(spec)
spec.loader.exec_module(metrics)


class SaveSeries(unittest.TestCase):
    def test_player_appearing_during_enumeration_needs_fresh_ownership(self):
        def launch(handles, scans):
            return metrics.launching_window(1, iter(handles).__next__, iter(scans).__next__)

        self.assertIsNone(launch([1, 1], [[]]))
        self.assertEqual(launch([1, 2], [[], [2]]), 2)
        self.assertEqual(launch([2, 2], [[2]]), 2)
        for handles, scans in (([3, 1], [[2]]), ([1, 3], [[], [2]]), ([1, 2], [[], []]),
                               ([1, 2], [[2], [2, 4]]), ([2, 2], [[2, 4]])):
            with self.assertRaisesRegex(ValueError, "foreground|Ambiguous"):
                launch(handles, scans)

    def test_service_polls_distinguish_the_final_drain_and_missing_ticks(self):
        ticks = [dict(tick=i, epoch=1, cumulative_calls=2*i, cumulative_ms=i/4)
                 for i in range(1, 302)]
        row = dict(final_game_tick=301, is_full_worker_cpu=False,
                   trace=dict(dropped_ticks=0, calls=606, elapsed_ms=77, committed_ticks=ticks))
        report = dict(worker_service_polls=row)
        result = metrics.service_polls(report, True)
        self.assertEqual((result["measured_ms"], result["calls"]), (60., 480))
        self.assertEqual((result["final_tail_ms"], result["final_tail_calls"]), (1.75, 4))
        with self.assertRaises(ValueError):
            metrics.service_polls(report, False)
        ticks[9]["tick"] += 1
        with self.assertRaises(ValueError):
            metrics.service_polls(report, True)

    def test_opposite_move_and_restart_costs_do_not_cancel(self):
        runs = {}
        for label, background, trace in metrics.orders():
            shift = int(background)
            saves = {tick: dict(step_ms=3 + (shift if i % 2 else -shift), longest_overlap_ms=1)
                     for i, tick in enumerate(metrics.TICKS)}
            runs[label] = dict(saves=saves, phases=[dict(serialize_ms=.1, accepted_to_publication_ms=12)]*8)
        pairs = metrics.event_pairs(runs, lambda *args: {})
        self.assertEqual(pairs[61]["ab"]["step_ms"]["paired_change_ms"], [-1]*50)
        self.assertEqual(pairs[91]["ab"]["step_ms"]["paired_change_ms"], [1]*50)
        self.assertTrue(pairs[61]["ab"]["step_ms"]["outside_control"])
        self.assertFalse(pairs[91]["ab"]["step_ms"]["outside_control"])

    def test_plan_and_stimulus_are_fixed(self):
        data = metrics.recording()
        digest = hashlib.sha256((json.dumps(data, indent=2) + "\n").encode()).hexdigest()
        self.assertEqual(metrics.TAPE_SHA, digest)
        clock = 0
        ticks = []
        for segment in data["segments"]:
            if "actions" in segment:
                ticks.append(clock + 1)
            clock += segment["ticks"]
        self.assertEqual(tuple(ticks), metrics.TICKS)
        plan = list(metrics.orders())
        self.assertEqual(len(plan), 252)
        self.assertEqual(len({row[0] for row in plan}), len(plan))
        self.assertEqual(plan[:2], [("pilot-0-left", False, True), ("pilot-0-right", True, True)])
        roles = {"a1": (False, False), "a2": (False, False), "b": (True, False),
                 "at": (False, True), "bt": (True, True)}
        expected = {"aa": ("a1", "a2"), "ab": ("a1", "b"), "observe-a": ("a2", "at"),
                    "observe-b": ("b", "bt"), "traced": ("at", "bt")}
        labels = {label: label for label, *_ in plan}
        self.assertEqual(metrics.GROUPS, expected)
        uses = Counter()
        for group, pair in expected.items():
            left, right = metrics.sides(labels, group)
            self.assertEqual(left, [f"{pair[0]}-{i}" for i in range(50)])
            self.assertEqual(right, [f"{pair[1]}-{i}" for i in range(50)])
            uses.update(left+right)
        self.assertEqual(uses, Counter({label: 2 for label, *_ in plan[2:]}))
        for cycle in range(5):
            positions, neighbours, before = Counter(), Counter(), Counter()
            for i in range(10*cycle, 10*cycle+10):
                slots = []
                for j, (label, bg, trace) in enumerate(plan[2+5*i:7+5*i]):
                    role, index = label.split("-")
                    self.assertEqual((index, bg, trace), (str(i), *roles[role]))
                    positions[role, j] += 1
                    before.update((other, role) for other in slots)
                    slots.append(role)
                self.assertEqual(set(slots), set(roles))
                neighbours.update(zip(slots, slots[1:]))
            self.assertEqual((len(positions), set(positions.values())), (25, {2}))
            self.assertEqual((len(neighbours), set(neighbours.values())), (20, {2}))
            self.assertEqual((len(before), set(before.values())), (20, {5}))

    def test_parent_clock_rejects_overlap_even_if_roles_match(self):
        runs = {label: dict(background=bg, trace=trace, parent_start_ns=10*i+1,
                            exit_seen_ns=10*i+8, other_step={"p95": i}, new_frames={"p95": 2*i})
                for i, (label, bg, trace) in enumerate(metrics.orders())}
        timeline = metrics.chronology(runs)
        self.assertEqual([entry["label"] for entry in timeline], list(runs))
        self.assertIsNone(timeline[0]["gap_before_ns"])
        self.assertEqual(timeline[-1]["gap_before_ns"], 3)
        self.assertEqual(timeline[-1]["submission_interval_p95_ms"], 502)
        runs[timeline[-1]["label"]]["parent_start_ns"] = timeline[-2]["exit_seen_ns"]
        with self.assertRaisesRegex(ValueError, "Overlapping"):
            metrics.chronology(runs)

    def test_review_keeps_all_groups_and_rejects_late_or_mislabelled_pairs(self):
        def judge(kind, a, b, blocking):
            return dict(kind=kind, baseline=a, candidate=b, blocking=blocking,
                        verdict="same", borderline=False)

        runs = {}
        for label, background, trace in metrics.orders():
            value = 2 if label == "b-49" else 1
            by_tick = {t: dict(step_ms=value, longest_overlap_ms=1) for t in metrics.TICKS}
            runs[label] = dict(background=background, trace=trace, saves=by_tick,
                               phases=[dict(serialize_ms=.1, accepted_to_publication_ms=12)]*8,
                               **{k: metrics.stats([value]*8) for k in metrics.METRICS})
        result = metrics.compare(runs, judge)
        summary = metrics.review_metrics(result)
        self.assertFalse(summary["blocked"])
        self.assertEqual(sum(c["required"] for c in summary["comparisons"].values()), 60)
        self.assertEqual(result["ab"]["save_step_p95"]["candidate"], [1]*49+[2])
        self.assertEqual(result["by_tick"][61]["ab"]["step_ms"]["paired_change_ms"], [0]*49+[1])
        self.assertEqual(result["observe-b"]["save_step_p95"]["baseline"], [1]*49+[2])
        self.assertEqual(result["traced"]["save_step_p95"]["baseline"], [1]*50)
        for group, verdict, borderline, category in (
                ("ab", "worse", False, "game"), ("traced", "same", True, "game"),
                ("aa", "inconclusive", False, "repeatability"),
                ("observe-a", "missing", False, "instrumentation"),
                ("observe-b", "inconclusive", False, "instrumentation")):
            with self.subTest(group=group):
                row = result[group]["save_step_p95"]
                row.update(verdict=verdict, borderline=borderline)
                review = metrics.review_metrics(result)
                self.assertTrue(review["blocked"])
                self.assertEqual(review["comparisons"][category]["issues"][0]["group"], group)
                row.update(verdict="same", borderline=False)
        del result["ab"]["step_p99"]
        with self.assertRaises(ValueError):
            metrics.review_metrics(result)
        shuffled = dict(runs)
        shuffled["a1-0"] = shuffled.pop("a1-0")
        with self.assertRaises(ValueError):
            metrics.compare(shuffled, judge)
        runs["b-49"]["background"] = False
        with self.assertRaises(ValueError):
            metrics.compare(runs, judge)
        del runs["b-49"]
        with self.assertRaises(ValueError):
            metrics.compare(runs, judge)

    def test_save_tail_is_one_maximum_per_process(self):
        row = metrics.stats([.5]*7 + [15.])
        self.assertEqual((row["n"], row["p95"], row["p99"], row["maximum"]), (8, 15., 15., 15.))

    def test_old_progress_or_stale_ticket_cannot_substitute_for_completion(self):
        status = dict(mode="background", enabled=True, requests=8, writes=8, pending=False,
                      unsaved=False, queue_len=0, running=None, current_revision=8,
                      published_revision=8, published_ticket=8, latest_ticket=8,
                      last_error=None, write_blocked=False)
        self.assertEqual(metrics.saved(status, True, False, None), [])
        for key, value in (("published_ticket", 7), ("unsaved", True), ("writes", 7),
                           ("last_error", "stale"), ("published_revision", 7), ("pending", True)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                metrics.saved({**status, key: value}, True, False, None)

    def test_all_serializations_match_even_when_final_files_match(self):
        a = dict(trace=True, first_300=[{}], final="file", saved=list(range(8)))
        metrics.same_input(a, a)
        with self.assertRaises(ValueError):
            metrics.same_input(a, {**a, "saved": [42] + list(range(1, 8))})
        with self.assertRaises(ValueError):
            metrics.same_input(a, {**a, "first_300": []})

    def test_submissions_need_both_boundaries_and_exclude_retained_frames(self):
        samples = [dict(since_start_ms=n, new_game_frame=n != 23)
                   for n in (10, 20, 23, 40, 50)]
        _, result = metrics.frame_gaps(samples, 19, 42)
        self.assertEqual((result["n"], result["p50"]), (1, 20))
        with self.assertRaises(ValueError):
            metrics.frame_gaps(samples[:-1], 19, 42)
        with self.assertRaises(ValueError):
            metrics.frame_gaps(samples[1:], 19, 42)
