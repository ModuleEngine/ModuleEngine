"""Check reference game deliveries without executing or extracting them."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
import zipfile


NOTICES = {"LICENSE-APACHE", "LICENSE-MIT", "THIRD-PARTY-LICENSES.txt", "README.txt"}
APPLICATIONS = {"first-seed": "Player", "native-garden": "NativeGarden", "counter": "sample-counter-game"}
GARDEN_ASSETS = {
    *("assets/audio/" + cue + ".wav" for cue in "blocked goal move music push ui undo win".split()),
    *("assets/models/" + model + ".gltf" for model in "crate floor goal pawn wall".split()),
    "assets/models/palette.png",
}
# Specific authoring markers. The words "shader" and "source" alone identify nothing.
MARKERS = ("ModuleEngine / Two arenas", "fn update(ctx: &mut ScriptContext)",
           "// module-engine-inputs:", "// module-engine-state:", "ME_AUTHOR_HLSL_ONLY",
           ".external-counter-seal-", "write_packet(&response, &packet)?;",
           "float4 main(SceneVarying v, bool frontFace:SV_IsFrontFace)",
           "[[vk::binding(", "RWTexture2D<float4>", "struct SceneVarying {")
PATTERNS = tuple(marker.encode(codec) for marker in MARKERS for codec in ("utf-8", "utf-16-le"))
FIELD_NAMES = {"custom_sources", "shader_sources"}
# Bounds on the *test deliveries*, not engine limits. All data stays in memory.
FILE_LIMIT = 128 * 1024**2
TOTAL_LIMIT = 256 * 1024**2


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_files(path):
    """Accept regular files only. Never construct local paths from ZIP names."""
    files, names, directories = {}, set(), set()
    total = 0

    def add(name, size, directory, read):
        nonlocal total
        require(len(names) < 512 and name and len(name) <= 240 and "\\" not in name and ":" not in name
                and all(p not in ("", ".", "..") and p == p.rstrip(". ") for p in name.split("/")),
                "Invalid or excessive paths")
        require(name.casefold() not in names, "Duplicate path")
        names.add(name.casefold())
        if directory:
            require(size == 0, "Nonempty directory entry")
            directories.add(name)
            return
        total += size
        require(0 < size <= FILE_LIMIT and total <= TOTAL_LIMIT, "Empty or oversized payload")
        data = read()
        require(len(data) == size, "Changed or short file")
        files[name] = data

    def mode(item):
        info = item.lstat()
        require(not stat.S_ISLNK(info.st_mode)
                and not getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT,
                "Link or junction in delivery")
        return info

    def visit(folder):
        for item in folder.iterdir():
            info = mode(item)
            directory = stat.S_ISDIR(info.st_mode)
            require(directory or stat.S_ISREG(info.st_mode), "Special file")
            add(item.relative_to(path).as_posix(), 0 if directory else info.st_size, directory, item.read_bytes)
            if directory:
                visit(item)

    root = mode(path)
    if stat.S_ISDIR(root.st_mode):
        visit(path)
    else:
        require(stat.S_ISREG(root.st_mode) and root.st_size <= TOTAL_LIMIT, "Expected a game folder or ZIP")
        with zipfile.ZipFile(path) as archive:
            for entry in archive.infolist():
                directory = entry.is_dir()
                require(entry.orig_filename == entry.filename and not entry.flag_bits & 1
                        and stat.S_IFMT(entry.external_attr >> 16) in (0, stat.S_IFDIR if directory else stat.S_IFREG)
                        and not entry.external_attr & stat.FILE_ATTRIBUTE_REPARSE_POINT,
                        "Invalid ZIP member or link")
                add(entry.filename.removesuffix("/"), entry.file_size, directory, lambda: archive.read(entry))
    require(files and all(any(name.startswith(d + "/") for name in files) for d in directories),
            "Empty delivery or unlisted directory")
    return files


def checked_json(raw):
    def object_pairs(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "Duplicate JSON member")
        return obj

    def walk(value):
        if isinstance(value, dict):
            for key, item in value.items():
                if key in FIELD_NAMES:
                    require(item == {}, "Embedded authored source in " + key)
                require(key != "legacy_archive", "Unexpected authoring archive")
                walk(key)
                walk(item)
        elif isinstance(value, list):
            for item in value:
                walk(item)
        elif isinstance(value, str):
            require(not any(m in value for m in MARKERS), "Known authoring marker in decoded text")
            if all(c in value for c in "{}()"):
                require(not re.search(r":\s*sv_|\[\s*numthreads", value, re.IGNORECASE),
                        "Embedded shader source in decoded text")

    result = json.loads(raw, object_pairs_hook=object_pairs)
    require(isinstance(result, dict), "Expected a JSON object")
    walk(result)
    return result


def digest(data):
    return hashlib.sha256(data).hexdigest()


def variant_key(identity):
    """Use the manifest's typed identities, including serde's missing Option = None."""
    error = "Invalid shader variant ID"
    require(isinstance(identity, dict), error)
    keys = set(identity)
    common = {"kind", "entry", "profile"}
    if identity.get("kind") == "fixed":
        require(keys == common | {"program"} and all(isinstance(v, str) for v in identity.values()), error)
    else:
        flags = {"geometry", "surface", "deferred_surface", "clustered", "shadows", "environment"}
        optional = {"source_id", "vertex_program"}
        required = common | {"module", "variant", "lighting"} | flags
        require(identity.get("kind") == "pass" and required <= keys <= required | optional, error)
        require(all(type(identity[k]) is bool for k in flags)
                and all(isinstance(identity[k], str) for k in common | {"module"})
                and all(identity.get(k) is None or isinstance(identity[k], str) for k in optional)
                and identity["variant"] in ("compatibility", "indexed", "culled", "vertex")
                and identity["lighting"] in ("ggx", "lambert"), error)
        identity = {**dict.fromkeys(optional), **identity}
    return json.dumps(identity, sort_keys=True)


def check_shaders(files):
    require("spirv.json" in files, "Missing compiled shader manifest")
    catalog = checked_json(files["spirv.json"])
    require(set(catalog) == {"schema", "bindings"}
            and type(catalog["schema"]) is int and catalog["schema"] == 1
            and isinstance(catalog["bindings"], list) and catalog["bindings"], "Invalid compiled shader manifest")
    names, ids = set(), set()
    for item in catalog["bindings"]:
        require(isinstance(item, dict) and set(item) == {"id", "artifact", "sha256"}
                and isinstance(item["artifact"], str) and re.fullmatch(r"v1-[0-9a-f]{64}", item["artifact"]),
                "Invalid shader binding")
        key = variant_key(item["id"])
        require(key not in ids, "Duplicate shader variant")
        ids.add(key)
        name = ".spirv/" + item["artifact"] + ".spv"
        require(name in files and item["sha256"] == digest(files[name]), "Missing or corrupt SPIR-V")
        data = files[name]
        require(len(data) >= 20 and len(data) % 4 == 0 and data.startswith(b"\x03\x02\x23\x07"),
                "Expected SPIR-V")
        names.add(name)
    require(names == {p for p in files if p.startswith(".spirv/")}, "Unbound SPIR-V")
    return names | {"spirv.json"}


def check_one(profile, files):
    require(profile in APPLICATIONS, "Unknown reference profile")
    counter = profile == "counter"
    folder = "content/" if counter else ""
    # Check decoded project data even if a package carries another disallowed file.
    project = checked_json(files[folder + "project.json"])
    require(project["schema_version"] == 4 and all(
        "custom_sources" not in data and data["shader_sources"] == {}
        for data in (project, project["engine_profile"]["blueprint"])
    ), "Expected native-only content without embedded source maps at both levels")
    manifest = checked_json(files[folder + "player.json"])
    require(manifest["schema_version"] == 2 and manifest["project"] == "project.json",
            "Not a supported Player manifest")
    windows = manifest["native_platform"].startswith("windows-")
    executable = APPLICATIONS[profile] + (".exe" if windows else "")
    expected = NOTICES | {"project.json"}
    if counter:
        expected.add("application.json")
        checked_json(files["content/application.json"])
        require(project["name"] == "ModuleEngine / External Counter"
                and manifest["native_features"] == ["ui"]
                and "sample.counter.motion" in project["game"]["scenes"]["empty"]["objects"][0]["components"],
                "Missing counter content")
    else:
        expected.add(executable)
        expected.update(GARDEN_ASSETS)
        require(project["name"] == "Crate Garden" and project["game"]["scenes"]["level01"]["name"] == "First Seed"
                and sorted(manifest["native_features"]) == ["audio", "g1", "persistence", "ui", "vulkan"],
                "Missing First Seed content")
        assets = project["asset_manifest"]["assets"]
        require({a["path"]: a["sha256"] for a in assets.values()} ==
                {name: digest(files[name]) for name in GARDEN_ASSETS}, "Unexpected or changed First Seed asset")
        expected.update(check_shaders(files))
        for name, data in files.items():
            if re.fullmatch(r"\.textures/[0-9a-f]{64}\.bc", name):
                require(data.startswith(b"MEBC0001"), "Expected a baked texture")
                expected.add(name)
        require(any(n.endswith(".spv") for n in expected) and any(n.endswith(".bc") for n in expected),
                "Missing compiled assets")
    require(set(files) == {folder + name for name in expected | {"player.json"}} | {executable},
            "Unexpected package contents")
    require(manifest["files"] == {name: digest(files[folder + name]) for name in expected},
            "Package inventory or hash mismatch")
    for name, data in files.items():
        require(not any(marker in data for marker in PATTERNS), "Known authoring marker in delivery")
        if name.endswith(".gltf"):
            checked_json(data)
    return {"files": len(files), "executable_sha256": digest(files[executable]),
            "stock_forward_shader_text_detected": b"float4 main(SceneVarying v, bool frontFace:SV_IsFrontFace)" in files[executable],
            "project_sha256": digest(files[folder + "project.json"])}


def check(path, profile):
    require(profile in APPLICATIONS, "Unknown reference profile")
    files = read_files(path)
    manifest = "content/player.json" if profile == "counter" else "player.json"
    if manifest in files:
        return [check_one(profile, files)]
    # A comparison ZIP has one complete delivery in each top-level folder.
    require(all("/" in name for name in files), "File outside the packaged game")
    roots = sorted({name.split("/", 1)[0] for name in files})
    return [check_one(profile, {name[len(root) + 1:]: data for name, data in files.items()
                                if name.startswith(root + "/")}) for root in roots]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", choices=sorted(APPLICATIONS))
    parser.add_argument("package", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps({"profile": args.profile, "games": check(args.package, args.profile)}, indent=2))
    except (ValueError, OSError, zipfile.BadZipFile, NotImplementedError, RuntimeError) as exc:
        sys.exit(f"Reference delivery rejected: {exc}")
    except (KeyError, TypeError, AttributeError, IndexError):
        sys.exit("Reference delivery rejected: invalid reference structure")
