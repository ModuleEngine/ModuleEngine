"""Small source-only checks for independent SDK pins and immutable inventories."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("external_sdk", Path(__file__).with_name("external_sdk.py"))
sdk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sdk)


class FixedSdkTests(unittest.TestCase):
    def package(self, root):
        root.mkdir()
        (root / "Cargo.lock").write_text("fixed dependencies\n")
        sdk.write(root / "sdk-package.json", {"schema_version": 1, "origin_profile": "full", "files": sdk.inventory(root)})

    def test_source_addition_mutation_and_missing_file_reject(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / "sdk"
            self.package(root)
            original = (root / "Cargo.lock").read_bytes()
            pin = sdk.verify(root)
            (root / "Cargo.lock").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)
            (root / "Cargo.lock").write_bytes(original)
            (root / "foreign.rs").write_bytes(b"foreign")
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)
            (root / "foreign.rs").unlink()
            (root / "Cargo.lock").unlink()
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)

    def test_project_update_is_explicit_and_independent(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            template = root / "template"
            template.mkdir()
            (template / "Cargo.toml").write_text("[workspace]\n")
            sdk.write(template / "template-package.json", {"schema_version": 1, "origin_profile": "full", "files": sdk.inventory(template)})
            for side in ("A", "B"):
                parent = root / side
                parent.mkdir()
                self.package(parent / "sdk")
                sdk.create(parent / "sdk", parent / "game", side, template)
            before = sdk.verify_consumer(root / "B/game")
            pin = sdk.read(root / "A/game/sdk.lock.json")
            pin["sdk_sha256"] = "0" * 64
            sdk.write(root / "A/game/sdk.lock.json", pin)
            with self.assertRaisesRegex(ValueError, "pin differs"):
                sdk.verify_consumer(root / "A/game")
            self.assertEqual(before, sdk.verify_consumer(root / "B/game"))

    def test_team_cannot_export_full_native_sdk(self):
        with patch.object(sdk.subprocess, "check_output", return_value=b'{"profile":"team"}'):
            with self.assertRaisesRegex(ValueError, "Full source delivery"):
                sdk.full_source(Path("unused"))

    def test_explicit_valid_sdk_repin_preserves_other_project(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            for side in ("A", "B"):
                parent = root / side
                parent.mkdir()
                self.package(parent / "sdk")
                game = parent / "game"
                game.mkdir()
                sdk.write(game / "sdk.lock.json", {"schema_version": 1, "project_id": side, "sdk_sha256": sdk.verify(parent / "sdk")})
            before = sdk.verify_consumer(root / "B/game")
            manifest = sdk.read(root / "A/sdk/sdk-package.json")
            manifest["package_revision"] = "2"
            sdk.write(root / "A/sdk/sdk-package.json", manifest)
            with self.assertRaisesRegex(ValueError, "pin differs"):
                sdk.verify_consumer(root / "A/game")
            sdk.pin_project(root / "A/game", sdk.verify(root / "A/sdk"))
            self.assertEqual(sdk.verify_consumer(root / "A/game"), sdk.verify(root / "A/sdk"))
            self.assertEqual(before, sdk.verify_consumer(root / "B/game"))

    def test_unsafe_inventory_paths_reject(self):
        for value in ("../outside", "C:/outside", "/absolute", "a//b", "a/./b", "a\\b", ""):
            with self.assertRaises(ValueError, msg=value):
                sdk.relative(value)


if __name__ == "__main__":
    unittest.main()
