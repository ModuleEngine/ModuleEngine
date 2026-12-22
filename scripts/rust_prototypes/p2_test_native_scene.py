"""Fast CPU-only regressions for the full-resolution prototype's evidence checks."""
import json
from pathlib import Path
import tempfile
import unittest

from native_scene.metrics import WIDTH, HEIGHT, check_identity, compare_frames, intervals, score

from native_scene.verify import copy_fixture, digest, fixture_seal, inventory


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
    def test_window_reuses_the_sealed_project_and_rejects_changed_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = Path(tmp).resolve()
            prior = job / "artifacts/native-scene"
            source = prior / "fixture"
            (source / "assets").mkdir(parents=True)
            project, asset = source / "project.json", source / "assets/test.bin"
            project.write_bytes(b'{"asset":"a-unique"}')
            asset.write_bytes(b"pixels")
            expected = inventory(source)
            protocol = prior / "protocol.json"
            protocol.write_text(json.dumps(dict(stage="contracts", stimulus=expected)),
                                encoding="utf8")
            log = job / "log.txt"
            log.write_bytes(fixture_seal(protocol) + b"\r\n")
            hashes = digest(log), digest(project)
            target = job / "window"
            self.assertEqual(copy_fixture(prior, target, *hashes), digest(protocol))
            self.assertEqual(inventory(target), expected)
            with self.assertRaises(FileExistsError):
                copy_fixture(prior, target, *hashes)
            with self.assertRaisesRegex(ValueError, "Changed preflight"):
                copy_fixture(prior, job / "other-project", hashes[0], "0" * 64)
            asset.write_bytes(b"wrong")
            with self.assertRaisesRegex(ValueError, "Changed preflight"):
                copy_fixture(prior, job / "changed-asset", *hashes)
            protocol.write_text(json.dumps(dict(stage="contracts", stimulus=inventory(source))),
                                encoding="utf8")
            with self.assertRaisesRegex(ValueError, "Unsealed"):
                copy_fixture(prior, job / "changed-index", *hashes)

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
