import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from ci_workspace_pilot import SCOPES
from ci_workspace_pilot_report import summarize, job_costs, SOURCES, audit_execution


class ReportAdmissionTests(unittest.TestCase):
    def setUp(self):
        mocked = patch("ci_workspace_pilot_report.audit_execution", return_value={})
        mocked.start()
        self.addCleanup(mocked.stop)
    def write_fixture(self, root):
        for system in ("Windows", "Linux"):
            for scope in SCOPES:
                directory = root / system / scope
                directory.mkdir(parents=True)
                inventory = {"editor/test": {"ignored": False}, "core/test": {"ignored": True}}
                if scope == "editor":
                    inventory.pop("core/test")
                elif scope == "rest":
                    inventory.pop("editor/test")
                row = dict(harness_head="a"*40, source_head=SOURCES[scope][0], source_tree=SOURCES[scope][1], scope=scope,
                           runner_os=system, status="passed", executor_seconds=2,
                           started="2026-12-17T00:00:00Z", ended="2026-12-17T00:00:02Z")
                (directory/"result.json").write_text(json.dumps(row))
                (directory/"inventory.json").write_text(json.dumps(inventory))

    def test_complete_evidence_has_no_acceptance(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            result = summarize(root)
            self.assertFalse(result["acceptance"])
            self.assertEqual(result["comparisons"]["Windows"]["shard_operation_sum_seconds"], 4)

    def test_failed_executor_blocks_comparison(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            path = root/"Windows/full/result.json"
            row = json.loads(path.read_text())
            row["status"] = "failed"
            path.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "failed measurement"):
                summarize(root)

    def test_missing_scope_blocks_comparison(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            (root/"Linux/full/result.json").unlink()
            with self.assertRaisesRegex(ValueError, "incomplete evidence"):
                summarize(root)

    def test_mixed_tree_blocks_comparison(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            path = root/"Windows/editor/result.json"
            row = json.loads(path.read_text())
            row["source_tree"] = "c"*40
            path.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "historical source"):
                summarize(root)

    def test_wrong_historical_head_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            path = root/"Windows/health/result.json"
            row = json.loads(path.read_text())
            row["source_head"] = "f"*40
            path.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "historical source"):
                summarize(root)

    def test_shared_wrong_tree_on_both_platforms_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            for system in ("Windows", "Linux"):
                for scope in ("full", "editor", "rest"):
                    path = root/system/scope/"result.json"
                    row = json.loads(path.read_text())
                    row["source_tree"] = "f"*40
                    path.write_text(json.dumps(row))
            with self.assertRaisesRegex(ValueError, "historical source"):
                summarize(root)

    def test_new_id_for_same_execution_does_not_double_cost(self):
        row = dict(id=1, name="workspace", started_at="2026-12-17T00:00:00Z",
                   completed_at="2026-12-17T00:02:00Z",
                   steps=[dict(started_at="2026-12-17T00:01:00Z")])
        duplicate = dict(row, id=2)
        result = job_costs({"jobs": [row, duplicate]})
        self.assertEqual(result["executor_minutes"], 1)
        self.assertEqual(result["api_job_records"], 2)

    def test_unfinished_jobs_have_no_final_cost(self):
        with self.assertRaisesRegex(ValueError, "unfinished"):
            job_costs({"jobs": [{"name": "workspace", "started_at": "2026-12-17T00:00:00Z"}]})


class ExecutionAuditTests(unittest.TestCase):
    def fixture(self, root):
        (root/"workspace.xml").write_text('<testsuites><testsuite name="module-engine-core"><testcase name="case" /></testsuite></testsuites>')
        (root/"tests.stdout.log").write_text("")
        (root/"tests.stderr.log").write_text(" PASS [ 0.01s] module-engine-core case\n")
        (root/"docs.stdout.log").write_text("Doc-tests module_engine_core\ntest result: ok. 0 passed; 0 failed; 0 ignored;\n")
        row = dict(scope="health", packages={"module-engine-core": dict(passed=1, failed=0, ignored=0, capability_skips={})})
        return row, {"module-engine-core/case": dict(ignored=False)}

    def test_real_counts_are_admitted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            self.assertEqual(audit_execution(root, row, planned)["regular_passed"], 1)

    def test_fabricated_ignored_count_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            row["packages"]["module-engine-core"]["ignored"] = 1
            with self.assertRaisesRegex(ValueError, "reported result counts"):
                audit_execution(root, row, planned)

    def test_raw_failure_cannot_disappear_in_junit(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            (root/"tests.stderr.log").write_text(" FAIL [ 0.01s] module-engine-core case\n")
            with self.assertRaisesRegex(ValueError, "raw Nextest"):
                audit_execution(root, row, planned)


if __name__ == "__main__":
    unittest.main()
