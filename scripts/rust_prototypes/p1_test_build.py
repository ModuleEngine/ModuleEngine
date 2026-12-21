"""P1 launcher gate model; fake Cargo output, never a build result."""
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import p1_build

class BuildGateTests(unittest.TestCase):
    def case(self,outside=False):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp);work=root/'work';output=root/'output';output.mkdir()
            def fake(*args,**kwargs):
                if args[0][0]=='git':
                    return SimpleNamespace(returncode=0,stdout='model-source\n',stderr='')
                (work/'target').mkdir(parents=True,exist_ok=True)
                product=(root/'outside.exe') if outside else (work/'target'/'release'/'moduleengine-rust-prototype-p1.exe')
                product.parent.mkdir(parents=True,exist_ok=True);product.write_bytes(b'model-artifact')
                row={'reason':'compiler-artifact','target':{'name':'moduleengine-rust-prototype-p1'},'executable':str(product)}
                return SimpleNamespace(returncode=0,stdout=(json.dumps(row)+'\n').encode(),stderr=b'')
            with patch.object(p1_build,'job_paths',return_value=(work,output)),patch.object(p1_build.subprocess,'run',side_effect=fake):
                if outside:
                    with self.assertRaisesRegex(RuntimeError,'outside private target'):p1_build.main(output)
                    self.assertFalse((output/'outside.exe').exists())
                else:
                    p1_build.main(output)
                    report=json.loads((output/'build.json').read_text())
                    self.assertFalse(report['benchmark_executed'])
                    self.assertEqual((output/'moduleengine-rust-prototype-p1.exe').read_bytes(),b'model-artifact')
    def test_positive_fake_cargo(self):self.case()
    def test_outside_product_refused(self):self.case(True)

if __name__=='__main__':unittest.main()
