"""Contract checks for active UI inventory and retained historical evidence."""
import hashlib
import json
import unittest

import generate


class NativeCatalogueTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.files = generate.generated()

    def test_retired_surfaces_are_unreachable_from_active_atlas(self):
        active = {entry["id"] for entry in generate.DATA["entries"]}
        retired = {entry["id"] for entry in generate.DATA["retired_surfaces"]}
        self.assertTrue(retired)
        self.assertFalse(active & retired)
        atlas = self.files[generate.MEDIA / "index.html"]
        payload = atlas.split("const entries=", 1)[1].split(";\nconst byId", 1)[0]
        self.assertEqual({entry["id"] for entry in json.loads(payload)}, active)

    def test_retired_links_keep_both_language_anchors(self):
        for entry in generate.DATA["retired_surfaces"]:
            for language in ("en", "ru"):
                page, contents = generate.requirements_page(entry["group"], language)
                self.assertIn('<a id="' + entry["id"].lower() + '"></a>', contents)
                self.assertIn("native-game.md", contents)
                self.assertIn(entry["id"].lower() + ".svg", contents)
                self.assertTrue(page.name.endswith(entry["group"] + ".md"))

    def test_historical_artifacts_are_separate_and_hash_bound(self):
        metadata = json.loads(self.files[generate.DOCS / "ui-catalog/artifacts.json"])
        active = {artifact["file"] for artifact in metadata["artifacts"]}
        retired = metadata["retired_artifacts"]
        self.assertEqual(len(retired), 2 * len(generate.DATA["retired_surfaces"]))
        for artifact in retired:
            self.assertNotIn(artifact["file"], active)
            actual = (generate.MEDIA / artifact["file"]).read_bytes()
            self.assertEqual(hashlib.sha256(actual).hexdigest(), artifact["sha256"])

    def test_window_and_area_routes_match_the_live_menu(self):
        dock = (generate.ROOT / "crates/editor/src/dock.rs").read_text(encoding="utf-8")
        active = {row["id"]: row for row in generate.DATA["entries"]}
        coverage = json.loads((generate.DOCS / "editor-ui-coverage.json").read_text(encoding="utf-8"))
        checked = {row["id"]: row for row in coverage["entries"]}
        for key in ("M06", "S02"):
            entry = active[key]
            self.assertEqual(entry["status"], "current_surface")
            self.assertEqual(entry["actions"], checked[key]["command_routes"])
            self.assertIn("Move to new window", entry["actions"])
            for caption in entry["actions"]:
                self.assertIn(json.dumps(caption, ensure_ascii=False), dock)
        for language in ("en", "ru"):
            _, page = generate.requirements_page("windows", language)
            self.assertIn("archive/release-042-area-hosts-verification.md", page)
            self.assertNotIn("Return to Main Window", page)

    def test_coverage_and_source_paths_match_active_inventory(self):
        coverage = json.loads((generate.DOCS / "editor-ui-coverage.json").read_text(encoding="utf-8"))
        self.assertEqual({entry["id"] for entry in coverage["entries"]},
                         {entry["id"] for entry in generate.DATA["entries"]})
        for entry in generate.DATA["entries"]:
            for source in entry["sources"]:
                self.assertTrue((generate.ROOT / source.split("::", 1)[0]).is_file(), source)


if __name__ == "__main__":
    unittest.main()
