from pathlib import Path
import sys
import types
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "queue"))
import garden_calibration as calibration


def report():
    return dict(presentation_samples=[dict(metadata=dict(provenance=dict(current_tick=tick)),
                                          completed_since_start_ms=tick*10., observed_since_start_ms=tick*10.+2)
                                      for tick in (60, 61, 62, 300, 301)],
                simulation_tick_samples=[60, 61, 300, 301], callback_period_samples_ms=[1000, 2, 3, 1000])


class CalibrationTests(unittest.TestCase):
    def test_exact_twelve_window_schedule_and_alternating_pairs(self):
        rows = calibration.schedule()
        self.assertEqual(rows[:2], [("warm-R", "R"), ("warm-I", "I")])
        self.assertEqual(len(rows), 12)
        self.assertEqual(len(set(name for name, _ in rows)), 12)
        self.assertEqual(["".join(v for _, v in rows[2+i*2:4+i*2]) for i in range(5)],
                         ["RI", "IR", "RI", "IR", "RI"])

    def test_timing_uses_only_measured_tick_interval_and_requires_brackets(self):
        data = report()
        values = calibration.metrics(data)
        self.assertEqual(values["callback_interval"]["max_ms"], 3)
        self.assertEqual(values["producer_interval"]["samples"], 2)
        for index in (0, -1):
            invalid = report()
            invalid["presentation_samples"].pop(index)
            with self.assertRaises(ValueError):
                calibration.metrics(invalid)
        invalid = report()
        invalid["presentation_samples"][2]["completed_since_start_ms"] = 600
        with self.assertRaises(ValueError):
            calibration.metrics(invalid)

    def test_missing_inconclusive_and_worse_never_pass(self):
        values = calibration.metrics(report())
        trials = {f"pair-{i}-{side}": dict(metrics=values) for i in range(5) for side in "RI"}
        for status in ("missing", "inconclusive", "worse"):
            self.assertFalse(calibration.verdict(trials, lambda *args: dict(verdict=status))["accepted"])
        self.assertTrue(calibration.verdict(trials, lambda *args: dict(verdict="same", borderline=False))["accepted"])

    def test_borderline_same_leaves_calibration_open(self):
        from bench import judge_metric

        trials = {f"pair-{i}-{side}": dict(metrics=calibration.metrics(report()))
                  for i in range(5) for side in "RI"}
        self.assertTrue(calibration.verdict(trials, judge_metric)["accepted"])
        for i in range(5):
            trials[f"pair-{i}-I"]["metrics"]["producer_interval"]["p50_ms"] *= 1.048
        result = calibration.verdict(trials, judge_metric)
        metric = result["metrics"]["producer_interval.p50_ms"]
        self.assertEqual(metric["verdict"], "same")
        self.assertTrue(metric["borderline"])
        self.assertFalse(result["accepted"])

    def test_first_original_failure_stops_without_instrumented_launch_or_transfer(self):
        launched = []
        class Stand:
            @staticmethod
            def quiet_seed(*args): return Path("seed")
            @staticmethod
            def isolated(*args): return {}
            @staticmethod
            def digest(*args): return "seed-sha"
            @staticmethod
            def write(*args): pass
            @staticmethod
            def benchmark(side, *args):
                launched.append(side)
                raise RuntimeError("Insufficient common replay coverage")
        session = types.SimpleNamespace(confirm=lambda: None)
        summary = dict(trials={}, calibration_accepted=False, transfer_to_IA_accepted=False)
        with self.assertRaisesRegex(RuntimeError, "coverage"):
            calibration.execute(Stand, {}, Path("base"), Path("out"), Path("work"), summary, session)
        self.assertEqual(launched, ["R"])
        self.assertEqual(summary["active_trial"], "warm-R")
        self.assertFalse(summary["calibration_accepted"])
        self.assertFalse(summary["transfer_to_IA_accepted"])


if __name__ == "__main__":
    unittest.main()
