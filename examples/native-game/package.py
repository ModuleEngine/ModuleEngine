"""Build the local Native Garden game and publish a new, single-executable First Seed ZIP."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "examples/native-game/Cargo.toml"
spec = importlib.util.spec_from_file_location("delivery", ROOT / "scripts/check_game_delivery.py")
delivery = importlib.util.module_from_spec(spec)
spec.loader.exec_module(delivery)
require = delivery.require


def build():
    # Consume Cargo's actual build result. Never select an executable by timestamp
    # or execute anything supplied by the source delivery.
    result = subprocess.run(["cargo", "build", "--offline", "--locked", "--release",
                             "--manifest-path", MANIFEST, "--target-dir", ROOT / "target",
                             "--bin", "NativeGarden", "--message-format=json-render-diagnostics"],
                            cwd=ROOT, check=True, stdout=subprocess.PIPE)
    messages = (json.loads(line) for line in result.stdout.splitlines())
    exe, = (Path(m["executable"]) for m in messages if m["reason"] == "compiler-artifact"
            and m.get("executable") and m["target"]["name"] == "NativeGarden"
            and m["target"]["kind"] == ["bin"] and not m["profile"]["test"]
            and Path(m["manifest_path"]).resolve(strict=True) == MANIFEST)
    require(stat.S_ISREG(exe.lstat().st_mode) and 0 < exe.stat().st_size <= delivery.FILE_LIMIT,
            "Expected a bounded regular Native Garden executable")
    return exe


def compose(source, name, application):
    delivery.check_one("first-seed", source)
    marker = delivery.checked_json(source["player.json"])
    suffix = ".exe" if marker["native_platform"].startswith("windows-") else ""
    require(name == "NativeGarden" + suffix, "Native Garden target does not match the input")
    files = dict(source)
    old = files.pop("Player" + suffix)
    require(application and application != old, "Expected the separately built game")
    files[name] = application
    files["README.txt"] = (
        f"Native Garden | Crate Garden | {marker['native_platform']}\n"
        f"Check the package with ./{name} --check-content\n"
        f"Run ./{name} --state-root <absolute-private-directory>\n"
        "Choose a directory outside this package. Reuse it to continue your game.\n"
        "A compatible Vulkan driver is required. The Editor and build tools are not required.\n"
        "ModuleEngine is MIT OR Apache-2.0. See LICENSE-MIT, LICENSE-APACHE and THIRD-PARTY-LICENSES.txt.\n"
    ).encode()
    marker["files"] = {k: delivery.digest(data) for k, data in files.items() if k != "player.json"}
    files["player.json"] = (json.dumps(marker, sort_keys=True, indent=2) + "\n").encode()
    delivery.check_one("native-garden", files)
    return files


def publish(files, name, output):
    # Same filesystem, fully checked archive, no replacement of an earlier release.
    with tempfile.TemporaryDirectory(dir=output.parent, prefix=".garden-") as tmp:
        archive = Path(tmp) / "verified.zip"
        with zipfile.ZipFile(archive, "x") as package:
            for path, data in sorted(files.items()):
                member = zipfile.ZipInfo(path)
                member.create_system = 3
                member.external_attr = (stat.S_IFREG | (0o755 if path == name else 0o644)) << 16
                package.writestr(member, data, compress_type=zipfile.ZIP_DEFLATED)
        require(delivery.read_files(archive) == files, "Archive round trip changed game bytes")
        receipt, = delivery.check(archive, "native-garden")
        receipt["archive_sha256"] = delivery.digest(archive.read_bytes())
        os.link(archive, output)
        return receipt


def package(source, output):
    require(source.is_dir() and output.suffix.lower() == ".zip", "Expected a First Seed folder and new ZIP")
    require(not output.resolve().is_relative_to(source.resolve(strict=True))
            and output.parent.is_dir() and not os.path.lexists(output), "Choose a new ZIP outside the game")
    original = delivery.read_files(source)
    delivery.check_one("first-seed", original)
    exe = build()
    files = compose(original, exe.name, exe.read_bytes())
    with tempfile.TemporaryDirectory(prefix="native-garden-") as tmp:
        root = Path(tmp).resolve()
        for name, data in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as out:
                out.write(data)
        # The executable is our own locked Cargo result. Check the assembled
        # files and game-specific policy before publishing a byte.
        staged = root / exe.name
        staged.chmod(0o755)
        subprocess.run([staged, "--check-content"], cwd=ROOT, check=True, timeout=120, stdout=subprocess.PIPE)
        require(delivery.read_files(root) == files, "Game validation changed the delivery")
    require(delivery.read_files(source) == original, "First Seed changed during packaging")
    return publish(files, exe.name, output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    print(json.dumps(package(args.source, args.output), sort_keys=True))
