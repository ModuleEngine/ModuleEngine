"""Pure checks of the diagnostic launcher. No desktop or native executable."""
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent / "queue"))
import garden_save_run as driver


class SaveRunTests(unittest.TestCase):
    def test_predeclared_treatments(self):
        trials = list(driver.orders())
        self.assertEqual(len({name for name, _, _ in trials}), 22)
        self.assertEqual(trials[:2], [("pilot-disk", "disk", True), ("pilot-memory", "memory", True)])
        for i in range(5):
            first = 2 + 2*i
            pair = trials[first:first+2]
            observation = trials[first+10:first+12]
            self.assertEqual([x[1:] for x in pair],
                             [("disk", True), ("memory", True)][::(-1 if i % 2 else 1)])
            self.assertEqual([x[1:] for x in observation],
                             [("disk", False), ("disk", True)][::(-1 if i % 2 else 1)])

    def test_only_verified_isolated_binary_allowed(self):
        fixture = Path(__file__).resolve()
        folder = fixture.parents[0]
        binary = folder / "NativeGarden.exe"
        receipt = dict(path=fixture.name, sha256=driver.digest(fixture))
        evidence = dict(status="built", commit="current", source_digest="checked",
                        output=str(folder), job_id=folder.parents[1].name,
                        native_game=dict(path=str(binary), sha256="diagnostic"),
                        gate=dict.fromkeys(("raw_git_verified", "patch_scope_verified", "locks_unchanged",
                                            "exe_copy_verified", "no_execution"), True),
                        source_receipt=receipt, patch_receipt=receipt, source_files_sha256=receipt)
        bins = {"A": (folder / "Player.exe", folder)}
        hashes = {binary: "diagnostic", bins["A"][0]: "stock", fixture: receipt["sha256"]}
        with patch.object(driver, "read", return_value=evidence), patch.object(driver, "no_reparse"), \
             patch.object(driver, "digest", side_effect=hashes.__getitem__), \
             patch.object(Path, "resolve", lambda p, strict=True: p):
            self.assertEqual(driver.verified_build(folder, bins, "current", "checked"), (binary, "diagnostic"))
            for head, source in [("other", "checked"), ("current", "wrong")]:
                with self.assertRaises(ValueError):
                    driver.verified_build(folder, bins, head, source)
            hashes[bins["A"][0]] = "diagnostic"
            with self.assertRaises(ValueError):
                driver.verified_build(folder, bins, "current", "checked")
            hashes[bins["A"][0]] = "stock"
            hashes[fixture] = "bad"
            with self.assertRaises(ValueError):
                driver.verified_build(folder, bins, "current", "checked")

    def test_jobs_are_distinct(self):
        checks = json.loads((Path(__file__).resolve().parent / "queue/checks.json").read_bytes())
        for stage, opens in (("save", True), ("save-build", False), ("reference", True)):
            check = checks["native-garden-" + stage]
            self.assertEqual(check["group"], "gpu")
            self.assertEqual(check.get("interactive", False), opens)
            self.assertEqual(check["render"], "window" if opens else "offscreen")
        self.assertEqual(checks["native-garden-save-build"]["timeout_seconds"], 1800)
