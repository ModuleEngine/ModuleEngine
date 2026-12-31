"""Exercises the reference release gate on tiny disposable data, without launching a game."""
import hashlib
import importlib.util
import json
from pathlib import Path
import stat
import tempfile
import unittest
import zipfile

spec = importlib.util.spec_from_file_location("game_delivery", Path(__file__).with_name("check_game_delivery.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
native_spec = importlib.util.spec_from_file_location(
    "native_pack", Path(__file__).resolve().parents[1] / "examples/native-game/package.py")
native = importlib.util.module_from_spec(native_spec)
native_spec.loader.exec_module(native)


def encode(obj):
    return json.dumps(obj, ensure_ascii=True).encode()


def seal(files, folder, features):
    hashes = {k[len(folder):]: hashlib.sha256(v).hexdigest() for k, v in files.items()
              if k.startswith(folder) and k != folder + "player.json"}
    files[folder + "player.json"] = encode({
        "schema_version": 2, "project": "project.json", "native_features": features,
        "native_platform": "windows-x86_64", "files": hashes,
    })


def project(name, scenes):
    empty = {"shader_sources": {}}
    return {"name": name, "schema_version": 4, **empty, "engine_profile": {"blueprint": empty},
            "game": {"scenes": scenes}}


def counter():
    scene = {"empty": {"objects": [{"components": {"sample.counter.motion": {"amplitude": 1}}}]}}
    files = {"content/" + path: b"notice" for path in gate.NOTICES}
    files.update({"sample-counter-game.exe": b"application",
                  "content/project.json": encode(project("ModuleEngine / External Counter", scene)),
                  "content/application.json": encode({"project_id": "sample.counter.A"})})
    seal(files, "content/", ["ui"])
    return files


def garden():
    files = {path: b"notice" for path in gate.NOTICES}
    doc = project("Crate Garden", {"level01": {"name": "First Seed"}})
    assets = {name: b"{}" if name.endswith(".gltf") else b"sample" for name in gate.GARDEN_ASSETS}
    doc["asset_manifest"] = {"assets": {str(i): {"path": name, "sha256": hashlib.sha256(data).hexdigest()}
                                       for i, (name, data) in enumerate(assets.items())}}
    files.update(assets)
    files.update({"Player.exe": b"test game", "project.json": encode(doc),
                  ".spirv/v1-" + "a" * 64 + ".spv": b"\x03\x02\x23\x07" + bytes(16),
                  ".textures/" + "a" * 64 + ".bc": b"MEBC0001"})
    key = "v1-" + "a" * 64
    files["spirv.json"] = encode({"schema": 1, "bindings": [
        {"id": {"kind": "fixed", "program": "test", "entry": "main", "profile": "ps_6_0"}, "artifact": key,
         "sha256": gate.digest(files[".spirv/" + key + ".spv"])}]})
    seal(files, "", ["audio", "g1", "persistence", "ui", "vulkan"])
    return files


class DeliveryTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def zip(self, files):
        path = self.root / "release.zip"
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
            for name, data in files.items():
                z.writestr(name, data)
        return path

    def test_each_game_in_a_comparison_archive_is_checked(self):
        files = {root + "/" + name: data for root in ["A", "B"] for name, data in counter().items()}
        self.assertEqual(len(gate.check(self.zip(files), "counter")), 2)
        files["B/content/application.json"] = b"{}"
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            gate.check(self.zip(files), "counter")

    def test_sealed_stale_empty_script_maps_are_not_native_output(self):
        for nested in [False, True]:
            files = counter()
            doc = json.loads(files["content/project.json"])
            owner = doc["engine_profile"]["blueprint"] if nested else doc
            owner["custom_sources"] = {}
            files["content/project.json"] = encode(doc)
            seal(files, "content/", ["ui"])
            with self.assertRaisesRegex(ValueError, "native-only"):
                gate.check(self.zip(files), "counter")

    def test_embedded_code_is_rejected_even_if_sealed(self):
        for field in ["custom_sources", "shader_sources"]:
            for nested in [False, True]:
                with self.subTest(field=field, nested=nested):
                    files = counter()
                    doc = json.loads(files["content/project.json"])
                    owner = doc["engine_profile"]["blueprint"] if nested else doc
                    owner[field] = {"custom": "text outside the known marker list"}
                    files["content/project.json"] = encode(doc)
                    seal(files, "content/", ["ui"])
                    with self.assertRaisesRegex(ValueError, field):
                        gate.check(self.zip(files), "counter")

    def test_decoded_values_duplicate_keys_and_old_archive(self):
        for raw in [br'{"payload":"ME_\u0041UTHOR_HLSL_ONLY"}', b'{"custom_sources":1,"custom_sources":{}}',
                    b'{"legacy_archive":{"old":true}}']:
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                gate.checked_json(raw)

    def test_directory_and_known_binary_markers(self):
        for name, data in counter().items():
            dest = self.root / name
            dest.parent.mkdir(exist_ok=True)
            dest.write_bytes(data)
        self.assertEqual(gate.check(self.root, "counter")[0]["files"], 8)
        for marker in ["ModuleEngine / Two arenas", "ME_AUTHOR_HLSL_ONLY", "fn update(ctx: &mut ScriptContext)"]:
            for encoding in ["utf-8", "utf-16-le"]:
                (self.root / "sample-counter-game.exe").write_bytes(b"app" + marker.encode(encoding))
                with self.assertRaisesRegex(ValueError, "authoring marker"):
                    gate.check(self.root, "counter")

    def test_first_seed_requires_game_resources_and_excludes_extra_files(self):
        files = garden()
        self.assertEqual(gate.check(self.zip(files), "first-seed")[0]["files"], len(files))
        for extra in ["old.zip", "scripts/unused.rs", "Editor.exe", "assets/extra.hlsl"]:
            changed = {**files, extra: b"more"}
            seal(changed, "", ["audio", "g1", "persistence", "ui", "vulkan"])
            with self.assertRaisesRegex(ValueError, "Unexpected package contents"):
                gate.check(self.zip(changed), "first-seed")
        files["assets/audio/push.wav"] = b"changed"
        seal(files, "", ["audio", "g1", "persistence", "ui", "vulkan"])
        with self.assertRaisesRegex(ValueError, "First Seed asset"):
            gate.check(self.zip(files), "first-seed")

    def test_manifest_content_and_embedded_hlsl_are_checked_even_after_resealing(self):
        raw = garden()
        path = next(name for name in raw if name.endswith(".spv"))
        index = json.loads(raw["spirv.json"])
        index["bindings"] *= 2
        for changes, reason in [
            ({path: raw[path][:-1] + b"x"}, "corrupt SPIR-V"),
            ({"spirv.json": encode(index)}, "Duplicate shader variant"),
            ({"Player.exe": b"exe[[vk::binding(0,0)]]"}, "authoring marker"),
        ]:
            files = {**raw, **changes}
            seal(files, "", ["audio", "g1", "persistence", "ui", "vulkan"])
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                gate.check(self.zip(files), "first-seed")

    def test_shader_ids_follow_the_same_schema_and_optional_field_identity_as_the_loader(self):
        raw = garden()
        index = json.loads(raw["spirv.json"])
        [entry] = index["bindings"]
        key = dict(kind="pass", module="gpu.forward", variant="compatibility", entry="main",
                   profile="ps_6_0", geometry=True, lighting="ggx", surface=False,
                   deferred_surface=False, clustered=False, shadows=False, environment=False)
        integer = {**entry, "id": {**key, "surface": 0}}
        missing = {**entry, "id": {"kind": "fixed"}}
        extra = {**entry, "id": {**entry["id"], "unknown": 1}}
        absent = {**entry, "id": key}
        explicit = {**entry, "id": dict(key, vertex_program=None, source_id=None)}
        for schema, entries, message in [(True, [entry], "manifest"), (1, [integer], "variant ID"),
                                          (1, [missing], "variant ID"), (1, [extra], "variant ID"),
                                          (1, [absent, explicit], "Duplicate shader variant")]:
            files = {**raw, "spirv.json": encode({"schema": schema, "bindings": entries})}
            seal(files, "", ["audio", "g1", "persistence", "ui", "vulkan"])
            with self.subTest(entries=entries), self.assertRaisesRegex(ValueError, message):
                gate.check(self.zip(files), "first-seed")
        self.assertNotEqual(gate.variant_key(key), gate.variant_key(dict(key, vertex_program="stock")))

    def test_project_note_with_embedded_shader_is_rejected_after_resealing(self):
        for source in (
            "float4 main(float2 uv : TEXCOORD0) : SV_Target { return float4(uv, 0, 1); }",
            "[ NuMtHrEaDs(1, 1, 1)] void run() {}",
        ):
            raw = garden()
            doc = json.loads(raw["project.json"])
            doc["properties"] = {"inactive": {"global": {"owner": {"notes": {"body": source}}}}}
            raw["project.json"] = encode(doc).replace(b"SV_Target", br"SV_\u0054arget")
            seal(raw, "", ["audio", "g1", "persistence", "ui", "vulkan"])
            with self.subTest(source=source), self.assertRaisesRegex(ValueError, "shader source"):
                gate.check(self.zip(raw), "first-seed")

    def test_native_garden_reseals_one_executable_and_leaves_the_input_untouched(self):
        original = garden()
        before = original.copy()
        files = native.compose(original, "NativeGarden.exe", b"new game")
        self.assertEqual(original, before)
        self.assertEqual(set(files) - set(original), {"NativeGarden.exe"})
        self.assertEqual(set(original) - set(files), {"Player.exe"})
        for key in set(files) & set(original) - {"README.txt", "player.json"}:
            self.assertEqual(files[key], original[key])
        archive = self.root / "result.zip"
        receipt = native.publish(files, "NativeGarden.exe", archive)
        self.assertEqual(receipt["archive_sha256"], gate.digest(archive.read_bytes()))
        self.assertEqual(gate.read_files(archive), files)
        self.assertEqual(gate.check(archive, "native-garden")[0]["executable_sha256"], gate.digest(b"new game"))
        with zipfile.ZipFile(archive) as z:
            self.assertEqual((z.getinfo("NativeGarden.exe").external_attr >> 16) & 0o777, 0o755)
        with self.assertRaises(FileExistsError):
            native.publish(files, "NativeGarden.exe", archive)
        self.assertEqual(receipt["archive_sha256"], gate.digest(archive.read_bytes()))

    def test_native_garden_rejects_relabeling_corruption_and_second_executable(self):
        source = garden()
        for app, content in (("NativeGarden", b"wrong target"), ("NativeGarden.exe", source["Player.exe"])):
            with self.assertRaises(ValueError):
                native.compose(source, app, content)
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            native.compose({**source, "Player.exe": b"changed"}, "NativeGarden.exe", b"new game")
        files = native.compose(source, "NativeGarden.exe", b"new game")
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            gate.check_one("native-garden", {**files, "NativeGarden.exe": b"different"})
        files["Player.exe"] = source["Player.exe"]
        seal(files, "", ["audio", "g1", "persistence", "ui", "vulkan"])
        with self.assertRaisesRegex(ValueError, "Unexpected package contents"):
            gate.check_one("native-garden", files)

    def test_no_extraction_links_or_aliases(self):
        files = counter()
        for extra in ["../outside", "/outside", "content\\extra", "content/README.TXT",
                      "content/./item", "content/item:other"]:
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                gate.check(self.zip({**files, extra: b"outside"}), "counter")
        path = self.zip(files)
        with zipfile.ZipFile(path, "a") as archive:
            link = zipfile.ZipInfo("other")
            link.create_system = 3
            link.external_attr = (stat.S_IFLNK | 0o777) << 16
            archive.writestr(link, "somewhere")
        with self.assertRaisesRegex(ValueError, "ZIP member or link"):
            gate.check(path, "counter")
        self.assertEqual(list(self.root.iterdir()), [path])


if __name__ == "__main__":
    unittest.main()
