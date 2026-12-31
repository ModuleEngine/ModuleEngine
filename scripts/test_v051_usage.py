import copy
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).with_name("queue")))
import v051_usage as usage


class OperationEvidenceTests(unittest.TestCase):
    def test_full_and_team_shader_inventory_roles_and_conflicting_duplicates(self):
        with tempfile.TemporaryDirectory() as temporary:
            full, team = Path(temporary) / "full", Path(temporary) / "team"
            key = "assets/gpu/fixture.hlsl"
            shader = b"fixture shader input"
            expected = hashlib.sha256(shader).hexdigest()
            for root in (full, team):
                (root / "assets/gpu").mkdir(parents=True)
                (root / key).write_bytes(shader)
            (full / "ModuleEngine.exe").write_bytes(b"fixture-executable-identity")
            usage.write(full / ".module-engine-package.json", {"files": {key: expected}, "backend_files": {}})
            usage.write(team / ".module-engine-package.json", {"files": {}, "backend_files": {key: expected}})
            self.assertEqual(usage.shader_reference_before(full, full)["inputs"], {key: expected})
            self.assertEqual(usage.shader_reference_before(full, team)["inputs"], {key: expected})
            usage.write(team / ".module-engine-package.json", {"files": {key: expected}, "backend_files": {key: "conflicting-hash"}})
            with self.assertRaises(RuntimeError):
                usage.shader_reference_before(full, team)
            usage.write(team / ".module-engine-package.json", {"files": {}, "backend_files": {key: expected}})
            (team / key).write_bytes(shader + b"changed")
            with self.assertRaises(RuntimeError):
                usage.shader_reference_before(full, team)

    def test_shader_additions_require_exact_prior_control_key_and_bytes(self):
        key = ".work/shader-cache/v1-" + "a" * 64 + ".spv"
        check = lambda after, reference: usage.verify_operation_files({}, after, reference)["passed"]
        self.assertTrue(check({key: "correct-bytes"}, {key: "correct-bytes"}))
        self.assertFalse(check({key: "one-wrong-byte"}, {key: "correct-bytes"}))
        self.assertFalse(check({key: "correct-bytes"}, {key.replace("v1-a", "v1-b"): "correct-bytes"}))
        self.assertFalse(check({key: "correct-bytes", ".work/unexpected": "extra"}, {key: "correct-bytes"}))
        self.assertFalse(check({key: "correct-bytes"}, {}))

    def test_unexpected_compilation_files_and_changed_authored_bytes_are_rejected(self):
        before = {"project.json": "original"}
        for extra in ("source.rs", "target/program.exe", ".work/game-scripts/obsolete/build.log"):
            with self.subTest(path=extra):
                self.assertFalse(usage.verify_operation_files(before, {**before, extra: "hash"})["passed"])
        self.assertTrue(usage.verify_operation_files(before, before)["passed"])
        for after in [{}, {"project.json": "changed"}]:
            self.assertFalse(usage.verify_operation_files(before, after)["passed"])

    def test_detail_requires_current_identity_relationships_rights_frame_and_full_body(self):
        audio = {"provider": {"id": "audio.wav"}, "consumers": [{"record": {"id": "arpg.presentation"}}]}
        detail = dict(audio, origin="actual expanded audio usage body", can_author_engine=False,
                      frame=12, process_id=44, content_rect=[10, 10, 90, 90], clip_rect=[0, 0, 100, 100])
        capture = {"frame": 12, "process_id": 44, "map": {"frame": 12, "process_id": 44, "can_author_engine": False}, "detail": detail}
        usage.verify_detail(capture, audio)
        for key, invalid in [("provider", {"id": "foreign"}), ("consumers", []), ("can_author_engine", True),
                             ("frame", 11), ("process_id", 45), ("content_rect", [10, 10, 90, 101]),
                             ("content_rect", [10, 10, 10, 90]), ("clip_rect", [10, 10, 10, 90])]:
            changed = copy.deepcopy(capture)
            changed["detail"][key] = invalid
            with self.assertRaises(RuntimeError, msg=key):
                usage.verify_detail(changed, audio)


if __name__ == "__main__":
    unittest.main()
