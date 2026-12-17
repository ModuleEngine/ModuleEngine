"""Evidence admission, not a mirror of the workspace implementation."""
import unittest

from ci_workspace_pilot import audit_union, inventory, required_executed


class EvidenceTests(unittest.TestCase):
    def test_complete_disjoint_partition(self):
        full = {"editor/test": {"ignored": False}, "core/test": {"ignored": True}}
        audit_union(full, {"editor/test": full["editor/test"]}, {"core/test": full["core/test"]})

    def test_missing_ignored_test_is_not_allowed(self):
        with self.assertRaisesRegex(ValueError, "differs"):
            audit_union({"ignored": {"ignored": True}}, {}, {})

    def test_ignored_status_change_is_not_allowed(self):
        with self.assertRaisesRegex(ValueError, "differs"):
            audit_union({"case": {"ignored": False}}, {"case": {"ignored": True}}, {})

    def test_overlap_is_not_double_counted(self):
        with self.assertRaisesRegex(ValueError, "overlap"):
            audit_union({"case": {}}, {"case": {}}, {"case": {}})

    def test_empty_inventory_fails(self):
        with self.assertRaisesRegex(ValueError, "empty"):
            inventory({"rust-suites": {}})

    def test_missing_historical_case_cannot_be_reported_success(self):
        with self.assertRaisesRegex(ValueError, "historical regression"):
            required_executed("motion", {("module-engine-two-arenas", "some_other_test")})

    def test_nextest_package_and_ignored_inventory(self):
        fixture = {"rust-suites": {
            "module-engine-editor": {"package-name": "module-engine-editor", "testcases": {
                "ignored": {"ignored": True, "filter-match": {"status": "mismatch"}}}},
            "module-engine-core": {"package-name": "module-engine-core", "testcases": {
                "works": {"ignored": False, "filter-match": {"status": "matches"}}}}}}
        full = inventory(fixture)
        editor, rest = inventory(fixture, "editor"), inventory(fixture, "rest")
        audit_union(full, editor, rest)
        self.assertTrue(editor["module-engine-editor/ignored"]["ignored"])


if __name__ == "__main__":
    unittest.main()
