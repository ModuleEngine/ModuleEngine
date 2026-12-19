import copy
from pathlib import Path
import tempfile
import unittest
import graphics_acceptance as g


class Acceptance(unittest.TestCase):
    def setUp(self):
        fixtures = Path(__file__).resolve().parents[1]/"work/graphics-acceptance-tests"
        fixtures.mkdir(parents=True, exist_ok=True)
        self.tmp = tempfile.TemporaryDirectory(dir=fixtures)
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for name in ("a", "b", "c", "d"):
            (self.root/name).write_bytes(bytes([10, 20, 30, 255])*16)
        context = dict(stand="fixed GPU/driver", tick=60, camera="hash", state="hash", history_reset="sequence hash")
        self.m = dict(frame_id="tick60", width=4, height=4, baseline=["a", "b"], candidate=["c", "d"],
                      contexts=dict(baseline=context, candidate=copy.deepcopy(context)),
                      artifact_review=dict(visibility="passed", ghosting="passed", flicker="passed"))

    def change(self, pixels):
        b = bytearray((self.root/"c").read_bytes())
        for p in pixels:
            b[4*p] += 1
        for n in ("c", "d"):
            (self.root/n).write_bytes(b)

    def test_exact(self):
        self.assertTrue(g.analyse(self.m, self.root)["accepted"])

    def test_unknown_reset_and_unreviewed_temporal_effect_block(self):
        self.m["contexts"]["candidate"].pop("history_reset")
        self.assertEqual(g.analyse(self.m, self.root)["status"], "incomparable")
        self.m["contexts"]["candidate"] = copy.deepcopy(self.m["contexts"]["baseline"])
        self.m["artifact_review"]["flicker"] = "unverified"
        self.assertFalse(g.analyse(self.m, self.root)["accepted"])

    def test_no_limits_never_accept_changed_hash(self):
        self.change([0])
        self.assertEqual(g.analyse(self.m, self.root)["status"], "review_required")

    def test_one_level_everywhere_exceeds_small_limits(self):
        self.change(range(16))
        self.m["limits"] = dict(approval="approved fixture policy", max_channel_delta=[1,1,1,0],
                                changed_pixels=2, changed_fraction=.125, largest_cluster_pixels=1)
        self.assertEqual(g.analyse(self.m, self.root)["status"], "outside_limits")

    def test_local_hole_not_excused_by_fraction(self):
        self.change([0,1])
        self.m["limits"] = dict(approval="approved fixture policy", max_channel_delta=[1,1,1,0],
                                changed_pixels=16, changed_fraction=1, largest_cluster_pixels=1)
        self.assertEqual(g.analyse(self.m, self.root)["status"], "outside_limits")

    def test_old_instability_separate_from_candidate(self):
        (self.root/"a").write_bytes(bytes([0])*64)
        self.assertEqual(g.analyse(self.m, self.root)["status"], "baseline_unstable")
        (self.root/"d").write_bytes(bytes([1])*64)
        self.assertEqual(g.analyse(self.m, self.root)["status"], "candidate_unstable")

    def test_hash_without_data_and_unapproved_limits_fail(self):
        self.m["baseline"] = ["hash-only", "b"]
        with self.assertRaises(OSError):
            g.analyse(self.m, self.root)
        with self.assertRaises(ValueError):
            g.limits_match({}, {})

    def test_clusters_do_not_wrap_rows(self):
        b=bytes(32);a=bytearray(b);a[12]=a[16]=1
        self.assertEqual(g.delta(b,a,4,2)["largest_cluster_pixels"],1)


if __name__ == "__main__":
    unittest.main()
