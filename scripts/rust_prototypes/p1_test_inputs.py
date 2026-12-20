"""Private archive/source controls. Never write a real Cargo cache."""
import hashlib
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from p1_inputs import verify_registry_archive
from p1_snapshot import Refused


class RegistryTests(unittest.TestCase):
    def fixture(self,root):
        source=root/'registry'/'src'/'index'/'p1-dep-1.0.0';source.mkdir(parents=True)
        archive=root/'registry'/'cache'/'index'/'p1-dep-1.0.0.crate';archive.parent.mkdir(parents=True)
        with tarfile.open(archive,'w:gz') as package:
            for name,data in [('Cargo.toml',b'[package]\nname="p1-dep"\n'),('src/lib.rs',b'pub fn value()->u8{7}\n')]:
                info=tarfile.TarInfo('p1-dep-1.0.0/'+name);info.size=len(data)
                package.addfile(info,io.BytesIO(data))
                destination=source/name;destination.parent.mkdir(exist_ok=True);destination.write_bytes(data)
        (source/'.cargo-ok').write_bytes(b'cache stamp, not proof')
        locked={('p1-dep','1.0.0','registry+fixture'):hashlib.sha256(archive.read_bytes()).hexdigest()}
        return source,archive,locked
    def test_positive_locked_archive_and_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            source,archive,locked=self.fixture(Path(tmp))
            self.assertEqual(verify_registry_archive(source,'registry+fixture#p1-dep@1.0.0',locked)[2],2)
    def test_stamp_does_not_accept_changed_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            source,archive,locked=self.fixture(Path(tmp))
            (source/'src/lib.rs').write_bytes(b'pub fn value()->u8{8}\n')
            with self.assertRaisesRegex(Refused,'source differs'):
                verify_registry_archive(source,'registry+fixture#p1-dep@1.0.0',locked)
    def test_archive_substitution_and_unknown_input_refuse(self):
        with tempfile.TemporaryDirectory() as tmp:
            source,archive,locked=self.fixture(Path(tmp))
            original=archive.read_bytes();archive.write_bytes(original+b'corrupt')
            with self.assertRaisesRegex(Refused,'Cargo.lock'):
                verify_registry_archive(source,'registry+fixture#p1-dep@1.0.0',locked)
            archive.write_bytes(original)
            with self.assertRaisesRegex(Refused,'absent from lock'):
                verify_registry_archive(source,'registry+fixture#p1-dep@1.0.0',{})
    def test_unexpected_unpacked_file_refuses(self):
        with tempfile.TemporaryDirectory() as tmp:
            source,archive,locked=self.fixture(Path(tmp));(source/'unexpected.rs').write_bytes(b'7')
            with self.assertRaisesRegex(Refused,'membership'):
                verify_registry_archive(source,'registry+fixture#p1-dep@1.0.0',locked)


if __name__=='__main__':unittest.main()
