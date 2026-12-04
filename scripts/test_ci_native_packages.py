"""Check the single declaration against concrete Cargo and installer drift."""
import contextlib
import io
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import ci_native_packages as packages


class NativePackageGenerationTests(unittest.TestCase):
    def setUp(self):
        owned = packages.ROOT / "work/verification-tests"
        owned.mkdir(parents=True, exist_ok=True)
        scratch = tempfile.TemporaryDirectory(prefix="native-packages-", dir=owned)
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        files = [packages.SOURCE, *(name for name, _, _ in packages.outputs(packages.ROOT))]
        for name in files:
            target = self.root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(packages.ROOT / name, target)
        override = patch.object(packages, "ROOT", self.root)
        override.start()
        self.addCleanup(override.stop)

    def test_a_new_optional_game_generates_the_full_chain_and_shared_cfg(self):
        authority = self.root / packages.SOURCE
        rows = json.loads(authority.read_bytes())
        rows.append({
            "feature": "extra-game",
            "game": {
                "package": "module-engine-extra-game",
                "directory": "extra-game",
                "manifest": "MANIFEST",
                "authoring": {"install": "editor_ui::install", "diagnostic": "Unique extra game registrations"},
            },
        })
        authority.write_text(json.dumps(rows), encoding="utf-8")
        self.assertEqual(packages.main([]), 0)
        self.assertEqual(packages.main(["--check"]), 0)

        editor = (self.root / "crates/editor/Cargo.toml").read_text(encoding="utf-8")
        composition = (self.root / "crates/editor-composition/Cargo.toml").read_text(encoding="utf-8")
        player = (self.root / "crates/player/Cargo.toml").read_text(encoding="utf-8")
        self.assertIn('extra-game = ["module-engine-editor-composition/extra-game"]', editor)
        self.assertIn('extra-game = ["dep:module-engine-extra-game", "module-engine-player/extra-game"]', composition)
        self.assertIn('extra-game = ["dep:module-engine-extra-game"]', player)
        self.assertIn("module-engine-extra-game?/ui", player)
        self.assertNotIn("module-engine-extra-game?/verification", composition)
        for manifest in (editor, composition, player):
            default = next(line for line in manifest.splitlines() if line.startswith("default = "))
            self.assertNotIn("extra-game", default)

        install = (self.root / "crates/player/src/install.rs").read_text(encoding="utf-8")
        gate = install.split("// BEGIN native packages: game adapter gate\n", 1)[1]
        gate = gate.split("// END native packages: game adapter gate\n", 1)[0]
        self.assertIn('feature = "extra-game"', gate)
        self.assertIn("module_engine_extra_game::MANIFEST", install)
        installers = install.split("const NATIVE_INSTALLERS:", 1)[1]
        self.assertLess(installers.index('("rapier-physics"'), installers.index('("vulkan"'))
        authoring = (self.root / "crates/editor-composition/src/lib.rs").read_text(encoding="utf-8")
        self.assertIn("extra_game::editor_ui::install", authoring)

    def test_check_reports_a_changed_generated_cargo_feature_without_writing(self):
        editor = self.root / "crates/editor/Cargo.toml"
        original = editor.read_bytes()
        drifted = original.replace(b"module-engine-editor-composition/arpg", b"module-engine-editor-composition/g1")
        self.assertNotEqual(drifted, original)
        editor.write_bytes(drifted)
        with contextlib.redirect_stderr(io.StringIO()) as output:
            self.assertEqual(packages.main(["--check"]), 1)
        self.assertIn("crates/editor/Cargo.toml differs", output.getvalue())
        self.assertEqual(editor.read_bytes(), drifted)
        self.assertEqual(packages.main([]), 0)
        self.assertEqual(editor.read_bytes(), original)
