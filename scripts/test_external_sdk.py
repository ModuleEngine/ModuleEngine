"""Small source-only checks for independent SDK pins and immutable inventories."""
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("external_sdk", Path(__file__).with_name("external_sdk.py"))
sdk = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sdk)
runner_spec = importlib.util.spec_from_file_location(
    "external_sdk_queue", Path(__file__).parent / "queue" / "external_sdk.py"
)
runner = importlib.util.module_from_spec(runner_spec)
runner_spec.loader.exec_module(runner)


class FixedSdkTests(unittest.TestCase):
    def test_sample_rejects_authoring_templates_and_both_build_path_encodings(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            env = {"CARGO_ENCODED_RUSTFLAGS": "-C\x1fdebuginfo=0"}
            prefixes = runner.remap_build_paths(env, root)
            self.assertEqual(env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")[:2], ["-C", "debuginfo=0"])
            self.assertIn(str(root), prefixes)
            exe = root / "image.bin"
            exe.write_bytes(b"precompiled worker protocol")
            runner.check_release_image(exe, prefixes)
            for marker in runner.AUTHORING_MARKERS:
                exe.write_bytes(b"prefix" + marker + b"suffix")
                with self.assertRaisesRegex(ValueError, "authoring generator"):
                    runner.check_release_image(exe, prefixes)
            for marker in runner.PACKER_MARKERS:
                exe.write_bytes(b"prefix" + marker + b"suffix")
                with self.assertRaisesRegex(ValueError, "content preparation"):
                    runner.check_release_image(exe, prefixes)
            for path in prefixes:
                for encoding in ("utf-8", "utf-16-le"):
                    exe.write_bytes(b"prefix" + path.encode(encoding) + b"suffix")
                    with self.assertRaisesRegex(ValueError, "local build path"):
                        runner.check_release_image(exe, prefixes)

    def test_game_inventory_rejects_the_producer_and_unlisted_metadata(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name).resolve()
            (root / "content").mkdir()
            game = "sample-counter-game"
            files = (game, "content/application.json", "content/project.json", "content/player.json",
                     "content/README.txt", "content/LICENSE-MIT", "content/LICENSE-APACHE",
                     "content/THIRD-PARTY-LICENSES.txt")
            for file in files:
                (root / file).write_bytes(b"fixture")
            self.assertEqual(set(runner.delivery_inventory(root, game)), set(files))
            # sdk.inventory intentionally omits the SDK manifest at its root.
            # A game delivery must reject it along with the development tool.
            for file in ("sample-counter-pack", "sdk-package.json", "content/authored.rs"):
                extra = root / file
                extra.write_bytes(b"unexpected")
                with self.assertRaisesRegex(ValueError, "sealed content"):
                    runner.delivery_inventory(root, game)
                extra.unlink()
            (root / "content/project.json").unlink()
            with self.assertRaisesRegex(ValueError, "sealed content"):
                runner.delivery_inventory(root, game)

    def test_delivery_notices_are_sealed_and_match_the_installed_sdk(self):
        with tempfile.TemporaryDirectory() as name:
            product = Path(name) / "product"
            content = product / "content"
            content.mkdir(parents=True)
            installed = Path(name) / "sdk"
            installed.mkdir()
            for file in sdk.NOTICES:
                for location in (content, installed):
                    (location / file).write_bytes(file.encode())
            sdk.write(installed / "sdk-package.json", {"files": sdk.inventory(installed)})
            (content / "README.txt").write_text("\n".join(sdk.NOTICES), encoding="utf8")
            sealed = sdk.inventory(content)
            sdk.write(content / "player.json", {"files": sealed})
            runner.check_delivery_documents(product, installed)
            for file in (*sdk.NOTICES, "README.txt"):
                with self.subTest(unlisted=file):
                    sdk.write(content / "player.json", {"files": {k: v for k, v in sealed.items() if k != file}})
                    with self.assertRaisesRegex(ValueError, "notice|README"):
                        runner.check_delivery_documents(product, installed)
            # A self-consistent package can still contain notices from the wrong SDK.
            notice = content / "THIRD-PARTY-LICENSES.txt"
            notice.write_bytes(b"different")
            sealed[notice.name] = sdk.digest(notice)
            sdk.write(content / "player.json", {"files": sealed})
            with self.assertRaisesRegex(ValueError, "delivery notice"):
                runner.check_delivery_documents(product, installed)

    def test_native_diagnostics_do_not_corrupt_replay_or_rejection(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            log = root / "replay.log"
            program = "import sys; print('{}'); print('GPU retirement', file=sys.stderr)"
            runner.run([sys.executable, "-I", "-c", program], root, os.environ, log)
            self.assertEqual(json.loads(log.read_text(encoding="utf8")), {})
            self.assertIn("GPU retirement", (root / "replay.stderr.log").read_text())
            error = "import sys; sys.exit('sample.counter.A: incompatible schema')"
            runner.run([sys.executable, "-I", "-c", error], root, os.environ,
                       root / "rejected.log", expected_code=1, diagnostic="incompatible schema")

    def package(self, root):
        root.mkdir()
        (root / "Cargo.lock").write_text("fixed dependencies\n")
        sdk.write(root / "sdk-package.json", {"schema_version": 1, "origin_profile": "full", "files": sdk.inventory(root)})

    def test_source_addition_mutation_and_missing_file_reject(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name) / "sdk"
            self.package(root)
            original = (root / "Cargo.lock").read_bytes()
            pin = sdk.verify(root)
            (root / "Cargo.lock").write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)
            (root / "Cargo.lock").write_bytes(original)
            (root / "foreign.rs").write_bytes(b"foreign")
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)
            (root / "foreign.rs").unlink()
            (root / "Cargo.lock").unlink()
            with self.assertRaisesRegex(ValueError, "inventory"):
                sdk.verify(root, pin)

    def test_consumer_accepts_an_equivalent_parent_but_rejects_another_sdk(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            template = root / "template"
            template.mkdir()
            (template / "Cargo.toml").write_text("[workspace]\n")
            sdk.write(template / "template-package.json", {
                "schema_version": 1, "origin_profile": "full", "files": sdk.inventory(template),
            })
            self.package(root / "sdk")
            other = root / "other"
            other.mkdir()
            self.package(other / "sdk")
            project = other / ".." / "game"
            with self.assertRaisesRegex(ValueError, "sibling"):
                sdk.create(other / "sdk", project, "fixture", template)
            self.assertFalse((root / "game").exists())
            pin = sdk.create(root / "sdk", project, "fixture", template)
            self.assertEqual(sdk.verify_consumer(root / "game"), pin)

    def test_project_update_is_explicit_and_independent(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            template = root / "template"
            template.mkdir()
            (template / "Cargo.toml").write_text("[workspace]\n")
            sdk.write(template / "template-package.json", {"schema_version": 1, "origin_profile": "full", "files": sdk.inventory(template)})
            for side in ("A", "B"):
                parent = root / side
                parent.mkdir()
                self.package(parent / "sdk")
                sdk.create(parent / "sdk", parent / "game", side, template)
            before = sdk.verify_consumer(root / "B/game")
            pin = sdk.read(root / "A/game/sdk.lock.json")
            pin["sdk_sha256"] = "0" * 64
            sdk.write(root / "A/game/sdk.lock.json", pin)
            with self.assertRaisesRegex(ValueError, "pin differs"):
                sdk.verify_consumer(root / "A/game")
            self.assertEqual(before, sdk.verify_consumer(root / "B/game"))

    def test_team_cannot_export_full_native_sdk(self):
        with patch.object(sdk.subprocess, "check_output", side_effect=["a" * 40, b'{"profile":"team"}']):
            with self.assertRaisesRegex(ValueError, "Full source delivery"):
                sdk.full_source(Path("unused"))

    def test_template_reads_the_audited_revision_even_when_head_moves(self):
        original, changed = "a" * 40, "b" * 40
        path = "examples/external-counter/Cargo.toml"

        def git(args, **kwargs):
            if args[1] == "ls-tree":
                return path + "\n"
            if args[1] == "show":
                if args[2] == original + ":scripts/external_sdk.py":
                    return b"committed tool"
                return b"original" if args[2] == original + ":" + path else b"changed"
            if args[1] == "rev-parse":
                return changed
            self.fail(f"Unexpected Git request: {args}")

        with tempfile.TemporaryDirectory() as name:
            source = Path(name)
            out = source / "copy"
            with patch.object(sdk, "full_source", return_value=original):
                with patch.object(sdk.subprocess, "check_output", side_effect=git):
                    sdk.export_template(source, out)
            self.assertEqual((out / "Cargo.toml").read_bytes(), b"original")
            self.assertEqual((out / "sdk.py").read_bytes(), b"committed tool")
            self.assertEqual(sdk.read(out / "template-package.json")["files"]["sdk.py"], sdk.digest(out / "sdk.py"))
            self.assertEqual(sdk.read(out / "template-package.json")["source_commit"], original)

    def test_delivered_tools_need_no_full_checkout_and_check_every_build(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name).resolve()
            template = root / "template"
            template.mkdir()
            (template / "sdk.py").write_bytes(Path(sdk.__file__).read_bytes())
            source = Path(__file__).resolve().parents[1] / "examples/external-counter/build.py"
            (template / "build.py").write_bytes(source.read_bytes())
            sdk.write(template / "template-package.json", {
                "schema_version": 1, "origin_profile": "full", "files": sdk.inventory(template),
            })
            self.package(root / "sdk")
            pin = sdk.verify(root / "sdk")
            project = root / "game"
            env = os.environ.copy()
            self.assertEqual(runner.delivered_tool(template, root, env, root / "create.log",
                                                    "create", root / "sdk", project, "fixture", template), pin)
            self.assertEqual(runner.delivered_tool(project, root, env, root / "verify.log",
                                                    "verify", project), pin)
            self.assertEqual(sdk.verify_consumer(project), pin)
            self.assertFalse((project / "check_full_pins.py").exists())
            spec = importlib.util.spec_from_file_location("external_build", project / "build.py")
            builder = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(builder)
            with patch.object(builder.subprocess, "run") as cargo:
                builder.build(project, "first")
                self.assertNotIn("--locked", cargo.call_args.args[0])
                builder.build(project, "build")
                self.assertIn("--locked", cargo.call_args.args[0])
                builder.build(project, "test", "x86_64-pc-windows-msvc")
                self.assertIn("--locked", cargo.call_args.args[0])
                self.assertEqual(cargo.call_args.args[0][1], "test")
                self.assertEqual(cargo.call_args.kwargs["cwd"], project)
                cargo.reset_mock()
                (project / "Cargo.lock").write_bytes(b"reviewed project dependencies")
                with self.assertRaisesRegex(ValueError, "original lock"):
                    builder.build(project, "first")
                original = (root / "sdk/Cargo.lock").read_bytes()
                (root / "sdk/Cargo.lock").write_bytes(b"changed")
                for action in ("first", "build", "test"):
                    with self.assertRaisesRegex(ValueError, "inventory"):
                        builder.build(project, action)
                cargo.assert_not_called()
                (root / "sdk/Cargo.lock").write_bytes(original)

                def mutate(*args, **kwargs):
                    binding = sdk.read(project / "sdk.lock.json")
                    binding["project_id"] = "different"
                    sdk.write(project / "sdk.lock.json", binding)

                cargo.side_effect = mutate
                with self.assertRaisesRegex(ValueError, "binding changed"):
                    builder.build(project, "build")

    def test_template_inventory_covers_the_tool_and_all_unlisted_entries(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            self.package(root / "sdk")
            template = root / "template"
            template.mkdir()
            tool = template / "sdk.py"
            tool.write_bytes(b"original")
            sdk.write(template / "template-package.json", {
                "schema_version": 1, "origin_profile": "full", "files": sdk.inventory(template),
            })
            for target in (tool, template / "sdk-package.json"):
                tool.write_bytes(b"original")
                target.write_bytes(b"changed")
                with self.assertRaisesRegex(ValueError, "template source inventory differs"):
                    sdk.create(root / "sdk", root / "game", "fixture", template)
                self.assertFalse((root / "game").exists())

    def test_explicit_valid_sdk_repin_preserves_other_project(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            for side in ("A", "B"):
                parent = root / side
                parent.mkdir()
                self.package(parent / "sdk")
                game = parent / "game"
                game.mkdir()
                sdk.write(game / "sdk.lock.json", {"schema_version": 1, "project_id": side, "sdk_sha256": sdk.verify(parent / "sdk")})
            before = sdk.verify_consumer(root / "B/game")
            manifest = sdk.read(root / "A/sdk/sdk-package.json")
            manifest["package_revision"] = "2"
            sdk.write(root / "A/sdk/sdk-package.json", manifest)
            with self.assertRaisesRegex(ValueError, "pin differs"):
                sdk.verify_consumer(root / "A/game")
            sdk.pin_project(root / "A/game", sdk.verify(root / "A/sdk"))
            self.assertEqual(sdk.verify_consumer(root / "A/game"), sdk.verify(root / "A/sdk"))
            self.assertEqual(before, sdk.verify_consumer(root / "B/game"))

    def test_malformed_project_pin_never_uses_unpinned_sdk_verification(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.package(root / "sdk")
            project = root / "game"
            project.mkdir()
            lock = project / "sdk.lock.json"
            digest = sdk.verify(root / "sdk")
            valid = {"schema_version": 1, "project_id": "demo", "sdk_sha256": digest}
            for change in ({"sdk_sha256": None}, {"sdk_sha256": False}, {"sdk_sha256": ""},
                           {"project_id": 1}, {"project_id": " "}, {"schema_version": True}):
                with self.subTest(change=change):
                    sdk.write(lock, {**valid, **change})
                    before = lock.read_bytes()
                    with self.assertRaisesRegex(ValueError, "consumer pin"):
                        sdk.verify_consumer(project)
                    with self.assertRaisesRegex(ValueError, "consumer pin"):
                        sdk.pin_project(project, digest)
                    self.assertEqual(lock.read_bytes(), before)

    def test_repin_keeps_old_bytes_on_write_and_publication_failure(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.package(root / "sdk")
            project = root / "game"
            project.mkdir()
            lock = project / "sdk.lock.json"
            old = {"schema_version": 1, "project_id": "demo", "sdk_sha256": "0" * 64,
                   "future": {"Exact.Key": None}}
            sdk.write(lock, old)
            before = lock.read_bytes()
            digest = sdk.verify(root / "sdk")
            for operation in ("os.fsync", "os.replace"):
                with self.subTest(operation=operation):
                    with patch(operation, side_effect=OSError("injected storage error")):
                        with self.assertRaisesRegex(OSError, "injected storage error"):
                            sdk.pin_project(project, digest)
                    self.assertEqual(lock.read_bytes(), before)
                    self.assertEqual(list(project.iterdir()), [lock])
            sdk.pin_project(project, digest)
            self.assertEqual(sdk.read(lock), {**old, "sdk_sha256": digest})
            self.assertEqual(sdk.verify_consumer(project), digest)

    def test_repin_preserves_an_intervening_project_edit(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            self.package(root / "sdk")
            project = root / "game"
            project.mkdir()
            lock = project / "sdk.lock.json"
            old = {"schema_version": 1, "project_id": "demo", "sdk_sha256": "0" * 64}
            sdk.write(lock, old)
            newer = {**old, "other": "kept"}
            digest = sdk.verify(root / "sdk")
            with patch("os.fsync", side_effect=lambda _: sdk.write(lock, newer)):
                with self.assertRaisesRegex(ValueError, "pin changed"):
                    sdk.pin_project(project, digest)
            self.assertEqual(sdk.read(lock), newer)
            self.assertEqual(list(project.iterdir()), [lock])

    def test_unsafe_inventory_paths_reject(self):
        for value in ("../outside", "C:/outside", "/absolute", "a//b", "a/./b", "a\\b", ""):
            with self.assertRaises(ValueError, msg=value):
                sdk.relative(value)


if __name__ == "__main__":
    unittest.main()
