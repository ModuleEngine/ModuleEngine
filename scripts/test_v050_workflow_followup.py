"""Read-only fixture-index controls; no native process or desktop access."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
os.environ.setdefault('LOCALAPPDATA',str(Path.cwd()))
spec=importlib.util.spec_from_file_location('followup',Path(__file__).parent/'queue/v050_workflow_followup.py')
v=importlib.util.module_from_spec(spec);spec.loader.exec_module(v)
class FixtureIndex(unittest.TestCase):
 def test_preserves_ids_unknown_fields_and_rejects_other_deltas(self):
  with tempfile.TemporaryDirectory() as t:
   p=Path(t)/'project.json';(p.parent/'a.bin').write_bytes(b'a')
   asset={'path':'a.bin','sha256':v.v.digest(p.parent/'a.bin'),'dependencies':[]}
   saved={'asset_manifest':{'schema_version':1,'assets':{'old':asset}},'unknown':{'kept':None}}
   current=copy.deepcopy(saved)
   v.v.write(p,saved)
   # A real index must have changed; unchanged native observations are rejected.
   row={'profile':'team','repeat':'initial','project_sha256_before':v.v.digest(p),'project_sha256_after':v.v.digest(p),'observations':{'observations':[{'state':{'saved':saved,'document':current,'history':[],'history_cursor':0}}]}}
   with self.assertRaisesRegex(RuntimeError,'Only observed'):v.clean_fixture(p,[row],'team')
   current['asset_manifest']['assets']['new']=copy.deepcopy(asset)
   result=v.clean_fixture(p,[row],'team')
   self.assertEqual(v.v.read(p)['unknown'],saved['unknown'])
   self.assertEqual(result['asset_manifest']['assets']['old'],asset)
   v.v.write(p,saved);row['project_sha256_before']=row['project_sha256_after']=v.v.digest(p)
   current['unknown']={'lost':1}
   with self.assertRaisesRegex(RuntimeError,'Only observed'):v.clean_fixture(p,[row],'team')
 def test_rejects_resource_hash_and_path_escape(self):
  with tempfile.TemporaryDirectory() as t:
   p=Path(t)/'p.json';saved={'asset_manifest':None};v.v.write(p,saved)
   asset={'path':'../outside','sha256':'0'*64,'dependencies':[]}
   current={'asset_manifest':{'schema_version':1,'assets':{'new':asset}}}
   row={'profile':'full','repeat':'initial','project_sha256_before':v.v.digest(p),'project_sha256_after':v.v.digest(p),'observations':{'observations':[{'state':{'saved':saved,'document':current,'history':[],'history_cursor':0}}]}}
   with self.assertRaisesRegex(RuntimeError,'Unsafe indexed'):v.clean_fixture(p,[row],'full')
if __name__=='__main__':unittest.main()
