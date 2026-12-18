"""Exercise the gate with one real executable; no engine/GPU acceptance is implied."""
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent / "queue"))
import experiment_gate as gate


class ExperimentGate(unittest.TestCase):
    def setUp(self):
        base = os.environ.get("MODULE_ENGINE_QUEUE_WORK")
        self.volume_patch = None
        # Hosted CI has no E: stand. Algorithm tests still execute real commands
        # on its temporary filesystem; only the stand's drive-letter policy is
        # configured to its actual drive. The path-resolution/comparison checks
        # stay active. Queue runs exercise the unchanged E: production policy.
        if os.name == "nt" and not base:
            from unittest.mock import patch
            self.volume_patch = patch.object(gate, "STAND_DRIVE", Path(tempfile.gettempdir()).resolve().drive.upper())
            self.volume_patch.start()
            self.addCleanup(self.volume_patch.stop)
        self.temp = tempfile.TemporaryDirectory(dir=base)
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.script = self.root / "fixture.py"
        self.script.write_text(
            "import argparse, json, pathlib\n"
            "p=argparse.ArgumentParser();p.add_argument('scene');p.add_argument('--ticks',type=int);p.add_argument('--output');a=p.parse_args()\n"
            "data=json.loads(pathlib.Path(a.scene).read_bytes()); changed=0\n"
            "for _ in range(a.ticks): changed+=sum(v=='red' for v in data['values']) if data['mode']=='transform' else 0\n"
            "pathlib.Path(a.output).write_text(json.dumps({'mode':data['mode'],'changed':changed}))\n", encoding="utf-8")
        self.scene = self.root / "scene.json"
        self.scene.write_text(json.dumps({"mode": "transform", "values": ["red"] * 32}), encoding="utf-8")
        release = self.root / "release/scripts/queue"
        release.mkdir(parents=True)
        for name in ("run.ps1", "checks.json"):
            (release / name).write_bytes(b"fixture queue version")
        self.plan = {
            "schema": 1, "question": "Does the scene exercise rejection?",
            "control": "Same binary/scene, short recorded interval",
            "stop_condition": "Missing stimulus or unexpected mode stops before the long series",
            "decision": "Only an eligible scene can measure rejection benefit",
            "queue_release": str(release.parent.parent), "executable": str(Path(sys.executable).resolve()),
            "executable_sha256": gate.sha(sys.executable), "inputs": {str(self.scene): gate.sha(self.scene)},
            "tools": {str(p): gate.sha(p) for p in (self.script, release / "run.ps1", release / "checks.json")},
            "expected": {"mode": "transform"}, "stimulus_minimum": {"changed": 1},
            "reserve_bytes": 2 * 1024**3,
            "storage": [{"path": str(self.root), "required_bytes": 1}],
            "common_args": [str(self.script), str(self.scene)], "duration_option": "--ticks",
            "output_option": "--output", "short_duration": 1, "long_duration": 3, "duration_unit": "iterations",
            "short_timeout_seconds": 10, "long_timeout_seconds": 10}

    def run_gate(self):
        return gate.execute(self.plan, self.root / "result")

    def change_scene(self, value):
        self.scene.write_text(json.dumps(value), encoding="utf-8")
        self.plan["inputs"][str(self.scene)] = gate.sha(self.scene)

    def test_positive_same_executable(self):
        result = self.run_gate()
        self.assertEqual(result["status"], "completed")
        self.assertEqual(result["short_command"][0], result["long_command"][0])
        self.assertTrue((self.root / "result/long-observation.json").exists())
        self.assertIn("free_bytes", result["storage_before"][0])

    def test_absent_stimulus_preserves_control_only(self):
        self.change_scene({"mode": "transform", "values": ["green"] * 32})
        result = self.run_gate()
        self.assertEqual(result["status"], "missing-stimulus")
        self.assertFalse(result["long_started"])
        self.assertTrue((self.root / "result/short-observation.json").exists())
        self.assertFalse((self.root / "result/long-observation.json").exists())

    def test_unexpected_result_stops(self):
        self.change_scene({"mode": "copy", "values": ["red"] * 32})
        self.assertEqual(self.run_gate()["status"], "unexpected-result")
        self.assertFalse((self.root / "result/long-observation.json").exists())

    def test_negative_wrong_identity(self):
        self.plan["executable_sha256"] = "0" * 64
        result = self.run_gate()
        self.assertEqual(result["status"], "invalid")
        self.assertNotIn("short_command", result)

    def test_low_space_stops_without_process(self):
        self.plan["storage"][0]["required_bytes"] = 2**63
        self.assertEqual(self.run_gate()["status"], "invalid")
        self.assertFalse((self.root / "long.marker").exists())

    def test_short_failure_stops(self):
        self.plan["common_args"] = ["-c", "raise SystemExit(2)"]
        result = self.run_gate()
        self.assertEqual(result["status"], "invalid")
        self.assertEqual(result["short_exit_code"], 2)
        self.assertFalse(result["long_started"])

    def test_release_is_not_just_a_label(self):
        self.plan["queue_release"] = "unverified label"
        self.assertEqual(self.run_gate()["status"], "invalid")

    def test_bool_does_not_equal_one(self):
        self.assertEqual(gate.classify({"expected": {"ready": 1}, "stimulus_minimum": {"work": 1}},
                                       {"ready": True, "work": 4}), "unexpected-result")

    def test_nested_object_boolean_mismatch_blocks_long_phase(self):
        self.plan["expected"]["readiness"] = {"eligible": 1}
        self.script.write_text(self.script.read_text().replace("'changed':changed", "'changed':changed,'readiness':{'eligible':True}"))
        self.plan["tools"][str(self.script)] = gate.sha(self.script)
        result = self.run_gate()
        self.assertEqual(result["status"], "unexpected-result")
        self.assertFalse(result["long_started"])

    def test_nested_array_boolean_mismatch(self):
        self.assertFalse(gate.exact({"value": [1, {"nested": [False]}]},
                                    {"value": [True, {"nested": [0]}]}))
        self.assertTrue(gate.exact({"value": [1, {"nested": [False]}]},
                                   {"value": [1, {"nested": [False]}]}))

    def test_zero_exit_missing_long_output_is_invalid(self):
        self.script.write_text(self.script.read_text().replace("pathlib.Path(a.output).write_text", "if a.ticks==1: pathlib.Path(a.output).write_text"))
        self.plan["tools"][str(self.script)] = gate.sha(self.script)
        result = self.run_gate()
        self.assertEqual(result["status"], "invalid")
        self.assertTrue(result["long_started"])
        self.assertEqual(result["long_exit_code"], 0)

    def test_budget_sums_same_volume_and_counts_reserve_once(self):
        from unittest.mock import patch
        second = self.root / "second"
        second.mkdir()
        self.plan["storage"].append({"path": str(second), "required_bytes": 2})
        budget = gate.space(self.plan)
        self.assertEqual(len(budget), 1)
        self.assertEqual(budget[0]["required_bytes"], 3)
        from collections import namedtuple
        usage = namedtuple("usage", "total used free")
        with patch.object(gate.shutil, "disk_usage", return_value=usage(100, 0, self.plan["reserve_bytes"] + 3)):
            with self.assertRaisesRegex(ValueError, "Insufficient space"):
                gate.space(self.plan)

    def test_override_duration_cannot_change_shared_configuration(self):
        self.plan["common_args"].extend(["--ticks", "99"])
        self.assertEqual(self.run_gate()["status"], "invalid")

    def test_separate_long_project_is_rejected(self):
        self.plan["long_args"] = ["another-scene.json"]
        self.assertEqual(self.run_gate()["status"], "invalid")

    def test_storage_junction_uses_destination_volume(self):
        if os.name != "nt":
            self.skipTest("Windows drive isolation")
        if self.volume_patch:
            self.volume_patch.stop()
        import subprocess
        link = self.root / "junction"
        destination = Path(sys.executable).resolve().parent
        # The normal shared Windows runner can create a directory junction;
        # no write or deletion is made through it into the installed runtime.
        subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command",
                        "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_DEST | Out-Null"],
                       env=dict(os.environ, TEST_LINK=str(link), TEST_DEST=str(destination)), check=True)
        self.addCleanup(link.rmdir)
        self.plan["storage"] = [{"path": str(link), "required_bytes": 1}]
        with self.assertRaisesRegex(ValueError, "must remain on E"):
            gate.space(self.plan)

    def test_real_windows_volume_policy(self):
        if os.name != "nt":
            self.skipTest("Windows drive isolation")
        if self.volume_patch:
            self.volume_patch.stop()
        gate.require_stand_volume(Path("E:/owned-fixture"))
        with self.assertRaisesRegex(ValueError, "must remain on E"):
            gate.require_stand_volume(Path("C:/owned-fixture"))

    def test_input_or_executable_change_between_phases_stops(self):
        from unittest.mock import patch
        real = gate.subprocess.run
        def change(*args, **kwargs):
            result = real(*args, **kwargs)
            self.scene.write_text("changed", encoding="utf-8")
            return result
        with patch.object(gate.subprocess, "run", change):
            result = self.run_gate()
        self.assertEqual(result["status"], "invalid")
        self.assertIn("Identity mismatch", result["error"])
        self.assertFalse(result["long_started"])
