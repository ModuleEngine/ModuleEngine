"""Fast P1 gate model tests; not a real-build performance result."""
import os
from pathlib import Path
import tempfile
import unittest
from p1_snapshot import Gate, Refused, ExecutableLease, OptionalFile

class SnapshotTests(unittest.TestCase):
    def test_unknown_closure_refuses(self):
        with self.assertRaisesRegex(Refused, 'unverifiable'):
            Gate({}, {})
    def test_missing_input_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(Refused, 'missing'):
                Gate({'input': Path(tmp)/'missing'}, {}, True)
    def test_same_metadata_dropped_notification_and_toctou_reject(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/'source.rs'
            path.write_bytes(b'1234')
            stamp = path.stat()
            gate = Gate({'source': Path(tmp)}, {'SDK':'1'}, True)
            gate.verify()
            path.write_bytes(b'5678')
            os.utime(path, ns=(stamp.st_atime_ns, stamp.st_mtime_ns))
            with self.assertRaisesRegex(Refused, 'stale_inputs'):
                gate.admit_result({'speed':7})
    def test_membership_environment_and_positive(self):
        with tempfile.TemporaryDirectory() as tmp:
            env={'SDK':'1'}
            gate=Gate({'source':Path(tmp)},env,True)
            self.assertEqual(gate.admit_result(7),7)
            env['SDK']='2'
            with self.assertRaisesRegex(Refused,'stale_inputs'):gate.verify()
            env['SDK']='1'
            (Path(tmp)/'new.rs').write_bytes(b'new')
            with self.assertRaisesRegex(Refused,'stale_inputs'):gate.verify()
    def test_cancellation_does_not_admit_result(self):
        with tempfile.TemporaryDirectory() as tmp:
            gate=Gate({'source':Path(tmp)},{},True)
            with self.assertRaisesRegex(Refused,'cancelled'):
                gate.admit_result({'speed':7},cancelled=True)

    def test_pinned_receipt_checks_twice_without_trusting_new_generation(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/'source';path.write_bytes(b'old')
            receipt=Gate({'source':path},{},True).expected
            gate=Gate.from_receipt({'source':path},{},receipt)
            gate.verify();self.assertEqual(gate.admit_result(7),7)
            self.assertEqual((gate.reads.files,gate.reads.bytes),(2,6))
            path.write_bytes(b'new')
            with self.assertRaisesRegex(Refused,'stale_inputs'):
                Gate.from_receipt({'source':path},{},receipt).verify()

    def test_optional_configuration_appearance_is_a_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/'config.toml'
            gate=Gate({'config':OptionalFile(path)},{},True)
            gate.verify()
            path.write_bytes(b'[build]\n')
            with self.assertRaisesRegex(Refused,'stale_inputs'):gate.verify()

    @unittest.skipUnless(os.name=='nt','Windows image lease')
    def test_real_windows_write_delete_denial(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/'artifact.bin';path.write_bytes(b'owned')
            with ExecutableLease(path):
                with self.assertRaises(OSError):path.write_bytes(b'bad')
                with self.assertRaises(OSError):path.unlink()
            self.assertEqual(path.read_bytes(),b'owned')

if __name__=='__main__':unittest.main()
