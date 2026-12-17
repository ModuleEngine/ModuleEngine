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
        with tempfile.TemporaryDirectory() as tmp:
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
    def test_recent_peer_stays_in_same_package_and_session_cannot_gain_rights(self):
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            project=Path(tmp)/'source.json';project.write_text('{"kept":null}')
            peer=route.prepare_recent_peer(project)
            self.assertEqual(project.read_bytes(),peer.read_bytes())
            for profile in ('full','team'):
                self.assertEqual(route.scenario_target(profile,'hidden-tool-recent',project,Path(tmp)/'other.json'),peer)
            self.assertEqual(route.scenario_target('full','recent-other',project,Path(tmp)/'team.json'),peer)
            self.assertEqual(route.profile_expectation('team','open-other'),{'before':'Team','after':'Team'})
            self.assertEqual(route.profile_expectation('team','recent-other'),{'before':'Team','after':'Team'})
            self.assertEqual(route.profile_expectation('full','recent-other'),{'before':'Full','after':'Full'})
    def test_wrong_actual_profile_or_card_does_not_pass(self):
        row={'report':{'passed':True,'before':{'profile':'Team','can_author_engine':False},'after':{'profile':'Full','can_author_engine':True}}}
        route.validate_profile_evidence(row,'team','open-other')
        self.assertFalse(row['report']['passed'])
        witness={'origin':'actual overview_detail UI rendering after callback completion','visible':True,'sizing_pass':False,'discarded_pass':False,'label':'ARPG player intentions','id':'game.input','can_author_engine':True}
        records=[{'record':{'id':'game.input','metadata':{'label':'ARPG player intentions'}}}]
        route.validate_rendered_capability(witness,'ARPG player intentions',records)
        for field,value in [('visible',False),('sizing_pass',True),('discarded_pass',True),('label','Vulkan renderer'),('id','render.vulkan')]:
            bad=dict(witness);bad[field]=value
            with self.assertRaises(RuntimeError):route.validate_rendered_capability(bad,'ARPG player intentions',records)
if __name__=="__main__":unittest.main()
