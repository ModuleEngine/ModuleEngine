"""Lightweight admission protocol models, not real-build measurements."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from p1_run import prepare_and_admit
from p1_snapshot import Gate, Refused


class FakeRunner:
    def __init__(self,image):
        self.image=image
        self.requests=[]
    def request(self,request):
        self.requests.append(request['mode'])
        if request['mode']=='execute_prepared':
            return {'ok':True,'observation':{'value':7.0}}
        return {'ok':True,'observation':{'prepared':True,'executable':str(self.image)}}


@unittest.skipUnless(os.name=='nt','Windows held-file leases')
class ProtocolTests(unittest.TestCase):
    def setup_fixture(self,root):
        image=root/'worker.exe';image.write_bytes(b'controlled-image')
        manifest=root/'script.json';manifest.write_text(json.dumps({'executable':'worker.exe','source':'source7'}))
        source=root/'source.rs';source.write_bytes(b'source7')
        roots={'fixture':root}
        receipt=Gate(roots,{},True).expected
        return image,manifest,source,roots,receipt
    def run_fixture(self,image,manifest,roots,receipt,callback=None):
        runner=FakeRunner(image)
        result=prepare_and_admit(runner,{'mode':'prepare_snapshot'},roots,{},receipt,
            snapshot_manifest=manifest,snapshot_image=image,
            snapshot_sha=hashlib.sha256(image.read_bytes()).hexdigest(),mutate_after_prepare=callback)
        return runner,result
    def test_held_actual_image_and_manifest_block_aba(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            blocked=[]
            def mutate():
                for path in (image,manifest):
                    with self.assertRaises(OSError):path.write_bytes(b'bad')
                    with self.assertRaises(OSError):path.rename(path.with_suffix('.replaced'))
                    blocked.append(path.name)
            runner,result=self.run_fixture(image,manifest,roots,receipt,mutate)
            self.assertEqual(len(blocked),2)
            self.assertEqual(runner.requests,['prepare_snapshot','execute_prepared'])
            self.assertEqual(result[1]['gate_passes'],3)
    def test_mutated_input_refuses_before_execution(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            runner=FakeRunner(image)
            def mutate():
                stamp=source.stat();source.write_bytes(b'source8')
                os.utime(source,ns=(stamp.st_atime_ns,stamp.st_mtime_ns))
            with self.assertRaisesRegex(Refused,'stale_inputs'):
                prepare_and_admit(runner,{'mode':'prepare_snapshot'},roots,{},receipt,
                    snapshot_manifest=manifest,snapshot_image=image,
                    snapshot_sha=hashlib.sha256(image.read_bytes()).hexdigest(),mutate_after_prepare=mutate)
            self.assertEqual(runner.requests,['prepare_snapshot'])
    def test_substitution_before_lease_does_not_load(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            manifest.write_text('{"executable":"different.exe"}')
            runner=FakeRunner(image)
            with self.assertRaisesRegex(Refused,'stale_inputs'):
                prepare_and_admit(runner,{'mode':'prepare_snapshot'},roots,{},receipt,
                    snapshot_manifest=manifest,snapshot_image=image,
                    snapshot_sha=hashlib.sha256(image.read_bytes()).hexdigest())
            self.assertEqual(runner.requests,[])

    def test_request_source_substitution_refuses_before_prepare(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            runner=FakeRunner(image)
            with self.assertRaisesRegex(Refused,'request source'):
                prepare_and_admit(runner,{'mode':'prepare_strict','source':'different-memory-source'},
                    roots,{},receipt,source_receipt_key='fixture/source.rs')
            self.assertEqual(runner.requests,[])

    def test_windows_extended_path_refers_to_the_same_held_image(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            runner=FakeRunner(Path('\\\\?\\'+str(image.resolve())))
            result,counters=prepare_and_admit(runner,{'mode':'prepare_snapshot'},roots,{},receipt,
                snapshot_manifest=manifest,snapshot_image=image,
                snapshot_sha=hashlib.sha256(image.read_bytes()).hexdigest())
            self.assertEqual(result['observation']['value'],7.0)

    def test_crlf_payload_is_not_implicitly_normalized(self):
        with tempfile.TemporaryDirectory() as tmp:
            image,manifest,source,roots,receipt=self.setup_fixture(Path(tmp))
            source.write_bytes(b'fn speed()->f64{7.0}\r\n')
            receipt=Gate(roots,{},True).expected
            runner=FakeRunner(image)
            result,counters=prepare_and_admit(runner,{'mode':'prepare_strict','source':source.read_bytes().decode('utf-8')},
                roots,{},receipt,source_receipt_key='fixture/source.rs')
            self.assertEqual(result['observation']['value'],7.0)
            runner=FakeRunner(image)
            with self.assertRaisesRegex(Refused,'request source'):
                prepare_and_admit(runner,{'mode':'prepare_strict','source':source.read_text()},
                    roots,{},receipt,source_receipt_key='fixture/source.rs')
            self.assertEqual(runner.requests,[])


if __name__=='__main__':unittest.main()
