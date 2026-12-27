import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from ci_workspace_pilot import SCOPES
from ci_workspace_pilot_report import summarize, job_costs, SOURCES, ARCHIVED_SOURCES, audit_execution, main


class ReportAdmissionTests(unittest.TestCase):
    def setUp(self):
        mocked = patch("ci_workspace_pilot_report.audit_execution", side_effect=self.audit)
        self.mock_audit = mocked.start()
        self.addCleanup(mocked.stop)

    @staticmethod
    def audit(directory, row, planned):
        return {"cases": {name: dict(state="ignored" if value["ignored"] else "executed", reason=None) for name, value in planned.items()}}

    def write_fixture(self, root, sources=SOURCES):
        for system in ("Windows", "Linux"):
            for scope in SCOPES:
                directory = root / system / scope
                directory.mkdir(parents=True)
                inventory = {"editor/test": {"ignored": False}, "core/test": {"ignored": True}}
                if scope == "editor":
                    inventory.pop("core/test")
                elif scope == "rest":
                    inventory.pop("editor/test")
                row = dict(harness_head="a"*40, source_head=sources[scope][0], source_tree=sources[scope][1], scope=scope,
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

    def test_archived_sources_require_explicit_selection(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root, ARCHIVED_SOURCES)
            with self.assertRaisesRegex(ValueError, "unexpected historical source"):
                summarize(root)
            output = root / "summary.json"
            with patch("sys.argv", ["pilot-report", str(root), "--archived", "--output", str(output)]):
                self.assertEqual(main(), 0)
            result = json.loads(output.read_text())
            self.assertEqual(result["source_history"], "archived")
            self.assertFalse(result["acceptance"])
            self.assertEqual(result["comparisons"]["Linux"]["source_tree"], ARCHIVED_SOURCES["full"][1])

    def test_mixed_histories_and_crossed_pairs_are_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            self.assertEqual(summarize(root)["source_history"], "current")
            with self.assertRaisesRegex(ValueError, "unexpected historical source"):
                summarize(root, archived=True)
            path = root / "Linux/health/result.json"
            row = json.loads(path.read_text())
            old_head, old_tree = ARCHIVED_SOURCES["health"]
            new_head, new_tree = SOURCES["health"]
            for head, tree in ((old_head, old_tree), (old_head, new_tree), (new_head, old_tree)):
                row.update(source_head=head, source_tree=tree)
                path.write_text(json.dumps(row))
                for archived in (False, True):
                    with self.subTest(head=head, tree=tree, archived=archived):
                        with self.assertRaisesRegex(ValueError, "unexpected historical source"):
                            summarize(root, archived=archived)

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

    def test_additional_capability_skip_on_either_side_blocks_comparison(self):
        for changed_scope in ("full", "editor"):
            with self.subTest(changed_scope=changed_scope), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                self.write_fixture(root)
                def changed(directory, row, planned):
                    result = self.audit(directory, row, planned)
                    if row["scope"] == changed_scope:
                        result["cases"]["editor/test"] = dict(state="capability_skip", reason="Vulkan: absent")
                    return result
                self.mock_audit.side_effect = changed
                with self.assertRaisesRegex(ValueError, "differs"):
                    summarize(root)

    def test_different_capability_reason_blocks_comparison(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            def changed(directory, row, planned):
                result = self.audit(directory, row, planned)
                if "editor/test" in result["cases"]:
                    result["cases"]["editor/test"] = dict(state="capability_skip", reason="DXC: absent" if row["scope"] == "full" else "Vulkan: absent")
                return result
            self.mock_audit.side_effect = changed
            with self.assertRaisesRegex(ValueError, "differs"):
                summarize(root)

    def test_identical_capability_reasons_and_ids_are_admitted(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            def changed(directory, row, planned):
                result = self.audit(directory, row, planned)
                if "editor/test" in result["cases"]:
                    result["cases"]["editor/test"] = dict(state="capability_skip", reason="Vulkan: absent")
                return result
            self.mock_audit.side_effect = changed
            self.assertFalse(summarize(root)["acceptance"])

    def test_cli_failure_has_nonzero_code_and_blocked_summary(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_fixture(root)
            self.mock_audit.side_effect = ValueError("regular or doc-test failures")
            output = root/"summary.json"
            with patch("sys.argv", ["pilot-report", str(root), "--output", str(output)]):
                self.assertEqual(main(), 1)
            self.assertEqual(json.loads(output.read_text())["comparison_status"], "blocked")


class ExecutionAuditTests(unittest.TestCase):
    def fixture(self, root):
        (root/"workspace.xml").write_text('<testsuites><testsuite name="module-engine-core"><testcase name="case" /></testsuite></testsuites>')
        (root/"tests.stdout.log").write_text("")
        (root/"tests.stderr.log").write_text(" PASS [ 0.01s] module-engine-core case\n")
        (root/"docs.stdout.log").write_text("Doc-tests module_engine_core\ntest result: ok. 0 passed; 0 failed; 0 ignored;\n")
        row = dict(scope="health", stages=[dict(label=label, exit=0) for label in ("rustc", "nextest-version", "build-list", "tests", "docs")], packages={"module-engine-core": dict(passed=1, failed=0, ignored=0, capability_skips={})})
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

    def test_agreed_raw_and_junit_failure_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            (root/"workspace.xml").write_text('<testsuites><testsuite name="module-engine-core"><testcase name="case"><failure /></testcase></testsuite></testsuites>')
            (root/"tests.stderr.log").write_text(" FAIL [ 0.01s] module-engine-core case\n")
            row["packages"]["module-engine-core"].update(passed=0, failed=1)
            with self.assertRaisesRegex(ValueError, "failures cannot"):
                audit_execution(root, row, planned)

    def test_agreed_doc_failure_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            (root/"docs.stdout.log").write_text("Doc-tests module_engine_core\ntest result: FAILED. 0 passed; 1 failed; 0 ignored;\n")
            row["packages"]["module-engine-core"]["failed"] = 1
            with self.assertRaisesRegex(ValueError, "failures cannot"):
                audit_execution(root, row, planned)

    def test_failed_step_overrides_claimed_success(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            row, planned = self.fixture(root)
            row["stages"][-1]["exit"] = 101
            with self.assertRaisesRegex(ValueError, "unsuccessful measurement"):
                audit_execution(root, row, planned)


if __name__ == "__main__":
    unittest.main()
