import copy
import hashlib
import json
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
        (self.root/"recording").write_bytes(b"fixed inputs")
        self.inputs = {"replay": hashlib.sha256(b"fixed inputs").hexdigest()}
        context["inputs_sha256"] = hashlib.sha256(json.dumps(self.inputs, sort_keys=True).encode()).hexdigest()
        self.m = dict(frame_id="tick60", width=4, height=4, baseline=["a", "b"], candidate=["c", "d"],
                      contexts=dict(baseline=context, candidate=copy.deepcopy(context)),
                      input_files=dict(baseline={"replay":"recording"}, candidate={"replay":"recording"}),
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
        self.assertEqual(g.analyse(self.m, self.root)["status"], "whole_frame_change")
        self.m["limits"].update(changed_pixels=16, changed_fraction=1, largest_cluster_pixels=16)
        self.assertEqual(g.analyse(self.m, self.root)["status"], "whole_frame_change")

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

    def test_minimal_preapproved_change_finishes_without_new_decision(self):
        self.change([0])
        scope = dict(frame_id="tick60", width=4, height=4, format="RGBA8",
                     layout="top_left_row_major_tightly_packed", context=self.m["contexts"]["baseline"])
        self.m["limits"] = dict(approval="prior decision", risk="bounded_color_change",
            context_sha256=hashlib.sha256(json.dumps(scope, sort_keys=True).encode()).hexdigest(),
            max_channel_delta=[1,0,0,0], changed_pixels=1, changed_fraction=1/16, largest_cluster_pixels=1)
        self.assertEqual(g.analyse(self.m,self.root)["status"],"within_approved_scope")
        self.assertTrue(g.analyse(self.m,self.root)["accepted"])
        self.m.update(width=8, height=2)
        self.assertFalse(g.analyse(self.m,self.root)["accepted"])
        scope.update(width=8, height=2)
        self.m["limits"]["context_sha256"] = hashlib.sha256(json.dumps(scope, sort_keys=True).encode()).hexdigest()
        self.assertTrue(g.analyse(self.m,self.root)["accepted"])
        self.m["frame_id"]="another frame"
        self.assertFalse(g.analyse(self.m,self.root)["accepted"])
        self.m["frame_id"]="tick60"
        self.m["format"]="BGRA8"
        with self.assertRaises(ValueError):g.analyse(self.m,self.root)
        self.m.pop("format")
        self.m["limits"]["context_sha256"] = "another scope"
        self.assertFalse(g.analyse(self.m,self.root)["accepted"])

    def test_wrong_recording_reused_paths_and_failed_artifact(self):
        (self.root/"recording").write_bytes(b"changed inputs")
        self.assertEqual(g.analyse(self.m,self.root)["status"],"incomparable")
        (self.root/"recording").write_bytes(b"fixed inputs")
        self.m["artifact_review"]["visibility"]="failed"
        self.assertEqual(g.analyse(self.m,self.root)["status"],"artifact_failure")
        self.m["candidate"]=["a","b"]
        with self.assertRaises(ValueError):g.analyse(self.m,self.root)


if __name__ == "__main__":
    unittest.main()
