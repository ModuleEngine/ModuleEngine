"""Exercise source integrity with real isolated Git commits."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from check_full_pins import audit


class FullPinsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "--quiet")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "user.name", "Fixture")
        self.git("config", "core.autocrlf", "false")
        (self.root / "scripts").mkdir()
        self.write("source.txt", b"exact\r\nbytes\n")
        self.manifest = {"files": {"source.txt": hashlib.sha256(b"exact\r\nbytes\n").hexdigest()},
                         "backend_files": {}}
        self.external = {}
        self.write("toolchain-manifest.json", {"dxc": {"files": {}}})
        self.write("scripts/linux-toolchain.json", {"dxc": {"files": {}}})

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, stderr=subprocess.STDOUT)

    def write(self, path, value):
        data = value if isinstance(value, bytes) else json.dumps(value).encode()
        (self.root / path).write_bytes(data)

    def check(self):
        self.write(".module-engine-package.json", self.manifest)
        self.write("scripts/full-external-files.json", self.external)
        self.git("add", ".")
        self.git("commit", "--quiet", "--allow-empty", "-m", "fixture")
        return audit(self.root)

    def test_raw_git_bytes_and_dirty_checkout(self):
        self.assertTrue(self.check()["passed"])
        self.write("source.txt", b"dirty checkout")
        self.assertTrue(audit(self.root)["passed"])

    def test_tracked_crate_sources_must_be_in_the_editable_inventory(self):
        paths = ["crates/demo/Cargo.toml", "crates/demo/examples/first.rs"]
        for path in paths:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            self.write(path, b"")
            self.manifest["backend_files"][path] = hashlib.sha256(b"").hexdigest()
        self.assertEqual(self.check()["errors"],
                         ["Full source inventory omits tracked crate file: " + path for path in paths])
        for path in paths:
            self.manifest["files"][path] = self.manifest["backend_files"].pop(path)
        self.assertTrue(self.check()["passed"])


    def test_incorrect_hash(self):
        self.manifest["files"]["source.txt"] = "0" * 64
        self.assertIn("SHA-256 mismatch", "\n".join(self.check()["errors"]))

    def test_missing_file_in_both_sections(self):
        for section in ("files", "backend_files"):
            self.manifest[section]["absent.txt"] = "0" * 64
        self.assertEqual(len(self.check()["errors"]), 2)

    def test_explicit_external_receipt(self):
        path = "tools/dxc/download.json"
        self.manifest["backend_files"][path] = "a" * 64
        self.external[path] = {"source": "download-receipt", "sha256": "a" * 64}
        self.assertTrue(self.check()["passed"])
        self.external[path]["sha256"] = "b" * 64
        self.assertFalse(self.check()["passed"])

    def test_no_wildcard_external_skip(self):
        self.manifest["backend_files"]["tools/dxc/unknown.dll"] = "a" * 64
        self.assertFalse(self.check()["passed"])

    def test_external_becomes_tracked(self):
        path = "tools/dxc/download.json"
        (self.root / "tools/dxc").mkdir(parents=True)
        self.write(path, b"receipt")
        digest = hashlib.sha256(b"receipt").hexdigest()
        self.manifest["backend_files"][path] = digest
        self.external[path] = {"source": "download-receipt", "sha256": digest}
        self.assertIn("must be an untracked", "\n".join(self.check()["errors"]))

    def test_symlink_mode_rejected(self):
        self.check()
        blob = self.git("rev-parse", "HEAD:source.txt").decode().strip()
        self.git("update-index", "--cacheinfo", f"120000,{blob},source.txt")
        self.git("commit", "--quiet", "-m", "symlink fixture")
        with self.assertRaisesRegex(ValueError, "not a regular Git file"):
            audit(self.root)

    def test_external_tool_uses_canonical_pin(self):
        path = "tools/dxc/dxc.exe"
        self.manifest["backend_files"][path] = "a" * 64
        self.external[path] = {"source": "windows-dxc", "sha256": "a" * 64}
        self.write("toolchain-manifest.json", {"dxc": {"files": {"dxc.exe": "a" * 64}}})
        self.assertTrue(self.check()["passed"])
        self.write("toolchain-manifest.json", {"dxc": {"files": {"dxc.exe": "b" * 64}}})
        self.assertFalse(self.check()["passed"])


if __name__ == "__main__":
    unittest.main()
