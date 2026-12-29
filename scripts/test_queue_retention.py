"""Regression cases for automatic queue retention and verified Editor reuse."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parent / "queue"))
import retire_builds as builds
import verified_editor as editor
import audit_retention as audit


def save(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def cargo(target):
    (target / "release/.fingerprint").mkdir(parents=True)
    deps = target / "release/deps"
    deps.mkdir()
    (target / ".rustc_info.json").write_bytes(b"{}")
    (deps / "libdemo-abcdef0123456789.rlib").write_bytes(b"reproducible")
    (deps / "test.exe").write_bytes(b"test binary")
    return target


class Retention(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.queue = Path(temp.name).resolve()
        self.token = "b" * 32
        self.work = self.queue / "work/4"
        self.snap = self.queue / "snapshots" / self.token
        self.out = self.queue / "results/4"
        self.out.mkdir(parents=True)
        self.snap.mkdir(parents=True)
        self.target = cargo(self.work / "target")
        self.req = {"token": self.token, "id": 4, "commit": "a" * 40, "check": "docs-migration"}
        self.report = dict(self.req, exit_code=0, status="passed", group="gpu", check_finished_at="end",
                           source_digest_before="c", source_digest_after="c", snapshot=str(self.snap),
                           storage={"inventory_complete": True, "work": str(self.work),
                                    "build_directories": [str(self.target)]})
        save(self.out / "source.json", {"source_digest": "c", "head": self.req["commit"]})
        save(self.out / "request.json", self.req)
        (self.out / "log.txt").write_bytes(b"raw")

    def finish(self, reserve=0):
        save(self.out / "completed-check.json", self.report)
        return builds.finish(self.queue, 4, self.token, reserve)

    def test_archive_binaries_once_and_keep_evidence(self):
        (self.target / "release/app.exe").write_bytes(b"test binary")
        summary = self.finish()
        self.assertFalse(self.target.exists())
        self.assertEqual(summary["state"], "retired")
        retained = builds.read(Path(summary["manifest"]))["retained"]
        self.assertFalse(any(name.endswith(".rlib") for name in retained))
        with ZipFile(self.out / "retained-builds.zip") as z:
            self.assertEqual(len(z.namelist()), 2)
            self.assertEqual(z.read(retained[str(self.target / "release/app.exe")]), b"test binary")
        self.assertEqual((self.out / "log.txt").read_bytes(), b"raw")

    def final_report(self):
        summary = self.finish()
        save(self.out / "report.json", dict(self.report, finished_at="end",
             storage=dict(self.report["storage"], cleanup=summary)))
        return summary

    def test_closeout_validates_archived_members_and_original_evidence(self):
        summary = self.final_report()
        self.assertEqual(audit.audit(self.out)["verified_members"], 2)
        self.assertIsInstance(summary["free_delta"], int)
        (self.out / "log.txt").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "proof changed"):
            audit.audit(self.out)

    def test_closeout_detects_missing_or_changed_archive(self):
        self.final_report()
        (self.out / "retained-builds.zip").write_bytes(b"broken")
        with self.assertRaisesRegex(ValueError, "archive changed"):
            audit.audit(self.out)

    def test_closeout_refuses_missing_preserved_executable_member(self):
        self.final_report()
        archive = self.out / "retained-builds.zip"
        with ZipFile(archive, "w"):
            pass
        manifest = self.out / "retained-builds.json"
        receipt = builds.read(manifest)
        receipt["archive_sha256"] = builds.sha(archive)
        save(manifest, receipt)
        report = builds.read(self.out / "report.json")
        report["storage"]["cleanup"].update(archive_sha256=builds.sha(archive),
                                              manifest_sha256=builds.sha(manifest))
        save(self.out / "report.json", report)
        with self.assertRaisesRegex(ValueError, "Missing or unexpected"):
            audit.audit(self.out)

    def test_closeout_detects_invalid_member_even_with_updated_outer_hashes(self):
        self.final_report()
        manifest = self.out / "retained-builds.json"
        receipt = builds.read(manifest)
        archive = self.out / "retained-builds.zip"
        members = set(receipt["retained"].values())
        with ZipFile(archive, "w") as z:
            for member in members:
                z.writestr(member, b"invalid data")
        receipt["archive_sha256"] = builds.sha(archive)
        save(manifest, receipt)
        report = builds.read(self.out / "report.json")
        report["storage"]["cleanup"].update(archive_sha256=builds.sha(archive),
                                              manifest_sha256=builds.sha(manifest))
        save(self.out / "report.json", report)
        with self.assertRaisesRegex(ValueError, "member changed"):
            audit.audit(self.out)

    def test_failed_changed_or_deferred(self):
        for field, value in (("status", "timeout"), ("source_digest_after", "d"), ("token", "d")):
            with patch.dict(self.report, {field: value}), self.assertRaises(ValueError):
                self.finish()
        for req in (dict(self.req, keep_build=True), dict(self.req, check="editor-prepare")):
            save(self.out / "request.json", req)
            with patch.dict(self.report, check=req["check"]), self.assertRaises(ValueError):
                self.finish()
        self.assertTrue(self.target.exists())

    def test_shared_package_unknown_or_foreign(self):
        other = cargo(self.queue / "work/5/target")
        shared = cargo(self.queue / "work/paired/target")
        package = cargo(self.work / "Full/.work/player-native-target")
        output = cargo(self.out / "target")
        (self.work / "marker-only").mkdir()
        (self.work / "marker-only/.rustc_info.json").write_bytes(b"{}")
        (self.target / "notes.txt").write_bytes(b"keep")
        roots = [other, shared, package, output, self.work / "marker-only", self.target]
        self.report["storage"]["build_directories"] = list(map(str, roots))
        summary = self.finish()
        self.assertEqual(summary["state"], "no-private-targets")
        reasons = {v["reason"] for v in summary["preserved"]}
        self.assertTrue({"foreign-result-or-named-root", "package-input-or-evidence",
                         "unrecognized-cargo-layout"}.issubset(reasons))
        self.assertTrue(all(p.exists() for p in roots))

    def worker_target(self):
        parent = self.snap / "target"
        worker = cargo(parent / "custom-workers")
        key = "a" * 64
        sdk = cargo(worker / "sdk-v3" / key[:16])
        (sdk / "module-engine-sdk-cache.txt").write_bytes(
            f"ModuleEngine SDK dependency cache v1\n{key}\n".encode())
        save(sdk / "module-engine-sdk-outputs.json",
             {"schema": 1, "sdk_key": key, "target": "\\\\?\\" + str(sdk)})
        self.report["storage"]["build_directories"] = list(map(str, (parent, worker, sdk)))
        return parent, sdk

    def test_custom_only_private_target_is_retired_with_sdk_receipt(self):
        parent, sdk = self.worker_target()
        with patch.object(subprocess, "check_output", return_value=b""):
            summary = self.finish()
        self.assertEqual(summary["roots"], [str(parent)])
        self.assertFalse(parent.exists())
        retained = builds.read(Path(summary["manifest"]))["retained"]
        self.assertIn(str(sdk / "module-engine-sdk-outputs.json"), retained)
        self.assertIn(str(sdk / "release/deps/test.exe"), retained)

    def dependency_only_target(self):
        # After the Editor builds the SDK, Cargo can leave compiler metadata
        # at the worker root and place all dependencies in the keyed child.
        parent = cargo(self.snap / "target")
        worker = parent / "custom-workers"
        worker.mkdir()
        save(worker / ".rustc_info.json", {"rustc_fingerprint": 42, "outputs": {}, "successes": {}})
        key = "f" * 64
        sdk = cargo(worker / "sdk-v3" / key[:16])
        prefix = "\\\\?\\"
        pins = {prefix + str(p): builds.sha(p) for p in sdk.rglob("*") if p.is_file()}
        save(sdk / "module-engine-sdk-outputs.json",
             {"schema": 1, "sdk_key": key, "target": prefix + str(sdk), "files": pins})
        (sdk / "module-engine-sdk-cache.txt").write_bytes(
            f"ModuleEngine SDK dependency cache v1\n{key}\n".encode())
        (sdk / "module-engine-sdk.lock").touch()
        (sdk / "release/.cargo-lock").touch()
        self.report["storage"]["build_directories"] = list(map(str, (parent, worker, sdk)))
        return parent, sdk

    def test_verified_dependency_only_worker_keeps_proof_and_binary(self):
        parent, sdk = self.dependency_only_target()
        with patch.object(subprocess, "check_output", return_value=b""):
            summary = self.finish()
        self.assertEqual(summary["state"], "retired")
        self.assertEqual(summary["roots"], [str(parent)])
        self.assertFalse(parent.exists())
        receipt = builds.read(Path(summary["manifest"]))
        with ZipFile(self.out / "retained-builds.zip") as z:
            self.assertEqual(z.read(receipt["retained"][str(sdk / "release/deps/test.exe")]), b"test binary")
        self.assertIn(str(sdk / "module-engine-sdk-outputs.json"), receipt["retained"])

    def test_dependency_only_worker_requires_unchanged_outputs_in_the_owned_tree(self):
        parent, sdk = self.dependency_only_target()
        for path in [parent / "custom-workers/notes.txt", sdk / "release/deps/unlisted.exe",
                     sdk / "release/.cargo-lock", sdk / "release/deps/test.exe"]:
            with self.subTest(path=path.name):
                original = path.read_bytes() if path.exists() else None
                path.write_bytes(b"changed")
                self.assertEqual(self.finish()["state"], "no-private-targets")
                self.assertTrue(parent.exists())
                if original is None:
                    path.unlink()
                else:
                    path.write_bytes(original)
        receipt = sdk / "module-engine-sdk-outputs.json"
        data = builds.read(receipt)
        for pins in [{}, {str(self.work / "foreign"): "a" * 64}]:
            save(receipt, dict(data, files=pins))
            self.assertEqual(self.finish()["state"], "no-private-targets")
        self.assertTrue(parent.exists())

    def test_invalid_worker_namespace_is_preserved_as_a_unit(self):
        parent, sdk = self.worker_target()
        marker = sdk / "module-engine-sdk-cache.txt"
        correct = marker.read_bytes()
        marker.write_bytes(correct.replace(b"a" * 64, b"a" * 16 + b"b" * 48))
        self.assertEqual(self.finish()["state"], "no-private-targets")
        marker.write_bytes(correct)
        receipt = sdk / "module-engine-sdk-outputs.json"
        data = builds.read(receipt)
        save(receipt, dict(data, target=str(self.work / "another")))
        self.assertEqual(self.finish()["state"], "no-private-targets")
        save(receipt, data)
        (sdk / "notes.txt").write_bytes(b"unrecognized")
        self.assertEqual(self.finish()["state"], "no-private-targets")
        self.assertTrue(parent.exists())

    def test_tracked_file_below_snapshot_target(self):
        path = cargo(self.snap / "target")
        with patch.object(subprocess, "check_output", return_value=b"target/release/app.exe\0"):
            with self.assertRaisesRegex(ValueError, "Tracked output"):
                builds.select([path], self.snap, self.work)
        self.assertTrue(path.exists())

    def test_symlink_is_not_traversed(self):
        try:
            (self.target / "release/jump").symlink_to(self.out, target_is_directory=True)
        except OSError:
            if os.name != "nt":
                raise
            subprocess.run(["pwsh", "-NoProfile", "-NonInteractive", "-Command",
                            "New-Item -ItemType Junction -Path $env:TEST_LINK -Target $env:TEST_ACTUAL | Out-Null"],
                           env=dict(os.environ, TEST_LINK=str(self.target / "release/jump"),
                                    TEST_ACTUAL=str(self.out)), check=True)
        with self.assertRaises(ValueError):
            self.finish()
        self.assertTrue(self.target.exists())

    def test_keep_on_archive_failure(self):
        with self.assertRaisesRegex(ValueError, "Insufficient space"):
            self.finish(2**62)
        self.assertTrue(self.target.exists())

    def test_changed_file_after_archive(self):
        archive = builds.retained_archive

        def modified(*args):
            result = archive(*args)
            (self.target / "release/extra").write_bytes(b"new")
            return result
        with patch.object(builds, "retained_archive", modified), self.assertRaises(ValueError):
            self.finish()
        self.assertTrue(self.target.exists())

    def test_editor_identity_includes_native_overrides_but_not_private_work_paths(self):
        baseline = editor.build_settings({"TEMP": "first"})
        self.assertEqual(baseline, editor.build_settings({"TEMP": "next", "PUEUE_TASK_ID": "5"}))
        for key in ("CL", "_CL_", "LINK", "LIB", "INCLUDE", "LIBPATH", "CC", "CXX",
                    "RUSTFLAGS", "CARGO_PROFILE_RELEASE_LTO", "custom_build_variable"):
            with self.subTest(override=key):
                self.assertNotEqual(editor.build_settings({key: "one"}), editor.build_settings({key: "two"}))

    def test_reuse_requires_matching_successful_report_and_both_hashes(self):
        out = self.out / "artifacts/migration"
        out.mkdir(parents=True)
        exe = out / "Editor.exe"
        exe.write_bytes(b"editor")
        key = {"source": "c", "commit": self.req["commit"], "build": editor.BUILD}
        proof = out / "editor-build.json"
        save(proof, {"identity": key, "sha256": editor.sha(exe)})
        final = dict(self.report, finished_at="end", editor_build_sha256=editor.sha(proof))
        save(self.out / "report.json", final)
        self.assertEqual(editor.previous(self.out.parent, 5, key), (exe, editor.sha(exe), 4))
        for changed in (dict(key, source=None), dict(key, build=[]), dict(key, commit="b" * 40)):
            self.assertIsNone(editor.previous(self.out.parent, 5, changed))
        for field, value in (("status", "failed"), ("editor_build_sha256", "d"), ("id", 3)):
            save(self.out / "report.json", {**final, field: value})
            self.assertIsNone(editor.previous(self.out.parent, 5, key))
        save(self.out / "report.json", final)
        exe.write_bytes(b"changed")
        self.assertIsNone(editor.previous(self.out.parent, 5, key))
