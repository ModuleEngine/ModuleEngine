import copy
import importlib.util
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("visibility_route", ROOT / "scripts/queue/visibility_route.py")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def evidence():
    rows = []
    for variant, indices in [("opaque", range(13)), ("mixed", range(13)), ("mask", [0,3,6,9]),
                             ("blend", [0,3,6,9]), ("single_sided", [0,3,6,9]), ("zero", [0])]:
        for sample in indices:
            for round_index in range(3):
                for mode in ("off", "frustum", "hi_z"):
                    actual = "frustum" if variant == "mixed" and mode == "hi_z" else mode
                    work = {"culling_mode": actual, "culling_stats": None if mode == "off" else
                            {"frustum_candidates": 10, "occluders": 10, "visible": 10},
                            "occluder_draw_calls": 0, "scene_draw_calls": 1, "cpu_record_ms": 0.1, "resident_scene": True}
                    rows.append({"variant": variant, "sample": {"sample_index": sample, "tick": 240 + sample * 10}, "round": round_index,
                                 "pose_hashes": {str(1000 + i): f"{sample + i:064x}" for i in range(6)},
                                 "requested_mode": mode, "different_pixels_from_off": 0, "rgba_sha256": "0" * 64,
                                 "different_pixel_samples": [0] * 12,
                                 "scene_objects": 10, "eligible_depth_seed_objects": 10, "image": "capture.png",
                                 "samples": [{"work": work, "synchronous_ms": 1., "timings": {"gpu": None}}] * 12})
    return {"schema": "visibility-route-v1", "records": rows}


class RouteEvidenceTests(unittest.TestCase):
    def test_reserve_defaults_to_sixteen_plus_unchanged_stage_allowance(self):
        self.assertEqual(MODULE.required_space_reserve({}, 0),26*1024**3)
        self.assertEqual(MODULE.required_space_reserve({},3*1024**3),23*1024**3)

    def test_isolated_reserve_twelve_keeps_fixed_stage_allowance(self):
        config={"other_tasks_reserve_gib":12}
        self.assertEqual(MODULE.required_space_reserve(config,0),22*1024**3)
        self.assertEqual(MODULE.required_space_reserve(config,3*1024**3),19*1024**3)
        self.assertEqual(MODULE.required_space_reserve(config,10*1024**3),12*1024**3)

    def test_reserve_cannot_be_disabled_or_coerced_below_bound(self):
        for value in [0,-1,11,False,True,None,12.0,"12"]:
            with self.subTest(value=value), self.assertRaisesRegex(ValueError,"at least 12"):
                MODULE.required_space_reserve({"other_tasks_reserve_gib":value},0)

    def test_measured_additional_reserve_covers_shared_cas_and_overhead(self):
        config={"other_tasks_reserve_gib":12,"additional_stage_reserve_bytes":4*1024**3}
        self.assertEqual(MODULE.required_space_reserve(config,2*1024**3),16*1024**3)
        config["additional_stage_reserve_bytes"]=3*1024**3
        self.assertEqual(MODULE.required_space_reserve(config,2*1024**3,1024**3),15*1024**3)

    def test_additional_reserve_cannot_drop_overhead_or_exceed_stage(self):
        for estimate in [0,True,None,"4294967296",3*1024**3,9*1024**3]:
            with self.subTest(estimate=estimate),self.assertRaisesRegex(ValueError,"CAS plus 1 GiB"):
                MODULE.required_space_reserve({"additional_stage_reserve_bytes":estimate},2*1024**3)

    def test_fallback_does_not_claim_occlusion_benefit(self):
        result = MODULE.summarize(evidence())
        mixed = [r for r in result["rows"] if r["variant"] == "mixed" and r["requested_mode"] == "hi_z"]
        self.assertTrue(mixed)
        self.assertTrue(all(not r["occlusion_eligible"] for r in mixed))
        self.assertTrue(all(r["gpu_graph_ms"] == [] for r in mixed))

    def test_missing_index_is_rejected(self):
        result = evidence()
        result["records"].pop()
        with self.assertRaisesRegex(ValueError, "incomplete"):
            MODULE.summarize(result)

    def test_duplicate_index_is_rejected(self):
        result = evidence()
        result["records"].append(copy.deepcopy(result["records"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            MODULE.summarize(result)

    def test_changed_pixel_cannot_report_success(self):
        result = evidence()
        result["records"][-1]["different_pixels_from_off"] = 1
        with self.assertRaisesRegex(ValueError, "pixel mismatch"):
            MODULE.summarize(result)

    def test_invalid_counter_cannot_report_saved_work(self):
        result = evidence()
        result["records"][-1]["samples"][0]["work"]["culling_stats"]["visible"] = -1
        with self.assertRaisesRegex(ValueError, "invalid culling counters"):
            MODULE.summarize(result)

    def test_nonfinal_pixel_mismatch_is_rejected(self):
        result = evidence()
        result["records"][-1]["different_pixel_samples"][0] = 1
        with self.assertRaisesRegex(ValueError, "pixel mismatch"):
            MODULE.summarize(result)

    def test_visual_failure_keeps_metric_rows_in_diagnostic_mode(self):
        result=evidence()
        result["records"][0]["different_pixel_samples"][1]=2
        result["records"][0]["different_pixels_from_off"]=2
        summary=MODULE.summarize(result,allow_visual_failure=True)
        self.assertEqual(len(summary["rows"]),351)
        self.assertIn("cpu_record_ms",summary["rows"][0])

    def test_zero_removal_control_rejects_a_hidden_object(self):
        result = evidence()
        result["records"][-1]["samples"][0]["work"]["culling_stats"]["visible"] = 9
        with self.assertRaisesRegex(ValueError, "zero-removal control"):
            MODULE.summarize(result)

    def test_static_poses_cannot_claim_animated_route(self):
        result = evidence()
        for row in result["records"]:
            row["pose_hashes"] = {str(1000 + i): "0" * 64 for i in range(6)}
        with self.assertRaisesRegex(ValueError, "animation did not continue"):
            MODULE.summarize(result)

    def test_route_is_monotonic_and_returns_to_initial_view(self):
        route = json.loads((ROOT / "examples/bench/visibility/camera-route-v1.json").read_text())["cameras"]
        self.assertEqual([r["sample_index"] for r in route], list(range(13)))
        self.assertEqual([r["tick"] for r in route], list(range(240, 361, 10)))
        self.assertEqual(route[0]["camera"], route[-1]["camera"])
        self.assertTrue({"open", "street", "interior", "reveal", "open_return"} <= {r["phase"] for r in route})


if __name__ == "__main__":
    unittest.main()
