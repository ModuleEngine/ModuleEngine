"""Lightweight build-route guards. These tests never invoke Git/Cargo or an EXE."""
import contextlib
import copy
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts/queue"))
import garden_save_build as build


@contextlib.contextmanager
def fixture():
    parent = os.environ.get("ME_GARDEN_SAVE_TEST_ROOT")
    if parent:
        parent = Path(parent).resolve()
        if parent.drive.upper() != "E:":
            raise ValueError("Local fixtures must be on E")
        parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=parent, prefix="save-build-test-") as folder:
        yield Path(folder)


class BuildGuards(unittest.TestCase):
    def test_exact_job_owned_locations(self):
        self.assertEqual(build.locations("E:/ModuleEngine-queue/work/42", "E:/ModuleEngine-queue/results/42/artifacts/native-garden-save-build"), "42")
        bad = [("C:/ModuleEngine-queue/work/42", "E:/ModuleEngine-queue/results/42/artifacts/native-garden-save-build"),
               ("E:/ModuleEngine-queue/work/42", "E:/ModuleEngine-queue/results/43/artifacts/native-garden-save-build"),
               ("E:/ModuleEngine-queue/work/name", "E:/ModuleEngine-queue/results/name/artifacts/native-garden-save-build"),
               ("E:/ModuleEngine-queue/work/42/../42", "E:/ModuleEngine-queue/results/42/artifacts/native-garden-save-build"),
               ("E:/ModuleEngine-queue/work/42", "E:/personal/NativeGarden.exe"),
               (r"\\?\E:\ModuleEngine-queue\work\42", "E:/ModuleEngine-queue/results/42/artifacts/native-garden-save-build")]
        for work, output in bad:
            with self.subTest(work=work, output=output), self.assertRaises(ValueError):
                build.locations(work, output)

    def source(self):
        before = {n: "a"*64 for n in (*build.SOURCE_FILES, *build.LOCKED, "other/source.rs")}
        patch = {"files": {n: {"before": before[n], "after": "b"*64} for n in build.SOURCE_FILES}, "helper_sha256": "c"*64}
        return before, patch

    def test_patch_preserves_other_files_and_all_locked_inputs(self):
        before, patch = self.source()
        after = build.patched_inventory(before, patch, "d"*64)
        self.assertEqual(set(after) - set(before), {build.GENERATED, build.MARKER})
        for name in build.LOCKED:
            self.assertEqual(after[name], before[name])
        self.assertEqual(after["other/source.rs"], before["other/source.rs"])

    def test_unexpected_patch_stale_before_and_existing_diagnostic_refused(self):
        for variant in ("extra", "stale", "generated", "marker"):
            before, patch = self.source()
            if variant == "extra": patch["files"]["Cargo.lock"] = {"before": "a"*64, "after": "b"*64}
            elif variant == "stale": patch["files"][build.SOURCE_FILES[0]]["before"] = "0"*64
            elif variant == "generated": before[build.GENERATED] = "c"*64
            else: before[build.MARKER] = "d"*64
            with self.subTest(variant=variant), self.assertRaises(ValueError):
                build.patched_inventory(before, patch, "d"*64)

    def test_build_command_is_locked_offline_release_separate_workspace(self):
        command = build.command(Path("isolated"))
        self.assertEqual(command[:2], ["cargo", "build"])
        for flag in ("--locked", "--offline", "--release"):
            self.assertIn(flag, command)
        self.assertEqual(command[-2:], ["--manifest-path", str(Path("isolated/examples/native-game/Cargo.toml"))])
        self.assertEqual(command[command.index("--target")+1], "x86_64-pc-windows-msvc")
        self.assertEqual(build.TIMEOUT, 1800)
        self.assertEqual(build.REQUIRED_FREE, 50 * 1024**3)

    def test_copy_gate_checks_pe_header_without_running(self):
        with fixture() as root:
            path = root / "NativeGarden.exe"
            data = bytearray(154)
            data[:2] = b"MZ"
            struct.pack_into("<I", data, 60, 128)
            data[128:132] = b"PE\0\0"
            struct.pack_into("<H", data, 132, 0x8664)
            struct.pack_into("<H", data, 152, 0x20B)
            path.write_bytes(data)
            self.assertEqual(build.validate_pe(path)["machine"], "AMD64")
            data[132:134] = b"\0\0"
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                build.validate_pe(path)
            path.write_bytes(b"not an executable")
            with self.assertRaises(ValueError):
                build.validate_pe(path)

    def test_receipt_never_overwrites_and_inventory_finds_unexpected_file(self):
        with fixture() as root:
            receipt = root / "receipt.json"
            build.write_new(receipt, {"initial": True})
            with self.assertRaises(FileExistsError):
                build.write_new(receipt, {"changed": True})
            before = build.snapshot_files(root)
            (root / "unexpected").write_bytes(b"x")
            self.assertNotEqual(build.snapshot_files(root), before)
            self.assertEqual(build.read(receipt), {"initial": True})


if __name__ == "__main__":
    unittest.main()
