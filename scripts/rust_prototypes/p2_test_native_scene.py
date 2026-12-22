"""Fast CPU-only regressions for the full-resolution prototype's evidence checks."""
import unittest

from native_scene.metrics import WIDTH, HEIGHT, check_identity, compare_frames, intervals, score


class FlatFrame:
    size = WIDTH, HEIGHT

    def __init__(self, data):
        self.data = data

    def convert(self, mode):
        assert mode == "RGB"
        return self

    def tobytes(self):
        return self.data


class TestNativeScene(unittest.TestCase):
    def test_timing_rejects_a_repaint_or_regression_as_new_work(self):
        rows = [dict(frame_seq=k, shown=t) for k, t in [(4, 3), (4, 4), (5, 8), (7, 20)]]
        result = intervals(rows, "shown", 720)
        self.assertEqual((result["frames"], result["duplicates"], result["skipped_ids"]), (3, 1, 1))
        self.assertEqual((result["over_144"], result["over_60"]), (.5, 0))
        for data in (rows[:2], rows+[rows[0]], rows+[dict(frame_seq=8, shown=20)]):
            with self.assertRaises(ValueError):
                intervals(data, "shown", 720)

    def test_comparison_includes_last_pixel(self):
        rgb = bytes(WIDTH * HEIGHT * 3)
        self.assertEqual(compare_frames(FlatFrame(rgb), FlatFrame(rgb))["different"], 0)
        result = compare_frames(FlatFrame(rgb), FlatFrame(rgb[:-1]+b"\x01"))
        self.assertEqual((result["different"], result["max_delta"]), (1, 1))

    def test_missing_or_changed_stimulus(self):
        good = dict(fixture="project", tape="loop", input="east", state="moved", ticks=90)
        check_identity(good, good.copy())
        for key in good:
            with self.assertRaises(ValueError):
                check_identity(good, {**good, key: "different"})
        with self.assertRaises(ValueError):
            check_identity({**good, "input": ""}, {**good, "input": ""})

    def test_noisy_reference_never_turns_into_an_automatic_pass(self):
        data = [({"tick": {"p95": base}}, {"tick": {"p95": 1.5}}) for base in (1, 1, 1, 1, 1.6)]
        self.assertEqual(score(data, [("tick", "p95")])["tick.p95"]["verdict"], "inconclusive")


if __name__ == "__main__":
    unittest.main()
