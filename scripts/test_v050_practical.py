"""Negative controls for retained-payload evidence, without native windows."""
import copy
import importlib.util
import os
from pathlib import Path
import unittest
os.environ.setdefault("LOCALAPPDATA",str(Path.cwd()/"work"))
spec=importlib.util.spec_from_file_location("v050_practical",Path(__file__).parent/"queue/v050_practical.py")
route=importlib.util.module_from_spec(spec)
spec.loader.exec_module(route)
class RetainedPayload(unittest.TestCase):
    def test_failed_case_is_retained_without_stopping_next_independent_case(self):
        import tempfile
        from unittest.mock import patch
        with tempfile.TemporaryDirectory(dir=Path.cwd()/"work") as tmp:
            with patch.object(route,"_captured",side_effect=RuntimeError("fixture panic")):
                result=route.captured(None,None,Path(tmp)/"failed",{})
                self.assertFalse(result["report"]["passed"])
                self.assertTrue((Path(tmp)/"failed/failure.json").is_file())
    def test_stock_null_manifest_is_only_materialized_for_fixture(self):
        doc={"asset_manifest":None,"unknown":{"kept":None}}
        self.assertEqual(route.fixture_manifest(doc),{"schema_version":1,"assets":{}})
        self.assertEqual(doc["unknown"],{"kept":None})
        manifest={"schema_version":1,"assets":{"existing":{"path":"a"}}}
        self.assertIs(route.fixture_manifest({"asset_manifest":manifest}),manifest)

    def test_recent_fixture_requires_disk_memory_consistency(self):
        route.validate_recent({"paths":["current","target"]},["current","target"])
        with self.assertRaisesRegex(RuntimeError,"Persisted Recent"):
            route.validate_recent({"paths":["current"]},["target","current"])

    def test_same_ids_and_count_do_not_hide_reverted_value(self):
        before=[{"id":"a","value":{"roughness":0.92}},{"id":"b","value":{"roughness":0.81}}]
        report=dict(scenario="open-cancel",drafts_before=before,drafts_after=copy.deepcopy(before))
        route.validate_material(report)
        report["drafts_after"][0]["value"]["roughness"]=0.35
        with self.assertRaisesRegex(RuntimeError,"values changed"):
            route.validate_material(report)
    def test_apply_preserves_other_payload(self):
        before=[{"id":"a","value":{"roughness":0.92}},{"id":"b","value":{"roughness":0.81}}]
        route.validate_material(dict(scenario="apply-success",drafts_before=before,drafts_after=before[1:],applied_id="a"))
if __name__=="__main__":unittest.main()
