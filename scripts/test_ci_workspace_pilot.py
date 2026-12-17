"""Evidence admission, not a mirror of the workspace implementation."""
import unittest

from ci_workspace_pilot import audit_union, inventory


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


if __name__ == "__main__":
    unittest.main()
