"""Offline negative controls for save comparisons, also discovered on Linux."""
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
            shift = 1 if label.startswith("ab-") and background else 0
            saves = {tick: dict(step_ms=3 + (shift if i % 2 else -shift), longest_overlap_ms=1)
                     for i, tick in enumerate(metrics.TICKS)}
            runs[label] = dict(saves=saves, phases=[dict(serialize_ms=.1, accepted_to_publication_ms=12)]*8)
        pairs = metrics.event_pairs(runs, lambda *args: {})
        self.assertEqual(pairs[61]["ab"]["step_ms"]["paired_change_ms"], [-1]*5)
        self.assertEqual(pairs[91]["ab"]["step_ms"]["paired_change_ms"], [1]*5)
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
        self.assertEqual(len(plan), 52)
        self.assertEqual(len({row[0] for row in plan}), len(plan))
        self.assertEqual([row[1] for row in plan if row[0].startswith("ab-")],
                         [False, True, True, False, False, True, True, False, False, True])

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
